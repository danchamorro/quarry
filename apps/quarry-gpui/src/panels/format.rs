//! Format popover: how the open file is read, and saved profiles of those settings.
//!
//! Choosing a profile only fills in the controls. The file is read again after **Reopen**.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use quarry_core::format_profile::{FormatProfile, FormatProfileError, FormatProfileStore};
use quarry_core::{EncodingSuggestion, HeaderMode, MAX_FROZEN_HEADER_ROWS};
use quarry_workbench::{DelimiterMode, delimiter_from_text, delimiter_text};

use super::*;
use crate::menus::{encoding_from_label, encoding_index, encoding_label};

const HEADERS: [(HeaderMode, &str); 3] = [
    (HeaderMode::Auto, "Auto"),
    (HeaderMode::FirstRow, "First row is header"),
    (HeaderMode::NoHeader, "No header"),
];
const ENCODINGS: [&str; 6] = [
    "Auto",
    "UTF-8",
    "UTF-16 LE",
    "UTF-16 BE",
    "Windows-1252",
    "ISO-8859-1",
];
/// Position of **Other…** after the named delimiters.
const OTHER_DELIMITER: usize = DelimiterMode::ALL.len();
/// First entry of the profile list. It turns every setting back to Auto.
const AUTOMATIC: &str = "Automatic";

const OTHER_DELIMITER_HELP: &str =
    "Enter one character, or \\x and two hex digits. Quotes and line breaks are not allowed.";

/// What the lower part of the popover is asking.
#[derive(Clone, PartialEq, Eq)]
enum ProfileForm {
    Save,
    Delete(SharedString),
}

pub(super) struct FormatControls {
    store: Option<FormatProfileStore>,
    /// Usable profiles in list order, after [`AUTOMATIC`].
    profiles: Vec<(SharedString, FormatProfile)>,
    /// Existing names, also of files that cannot be used, so saving can offer to replace them.
    names: Vec<String>,
    /// The profile picked last. It names the settings while they still match, and is the
    /// suggested name when they are saved again.
    chosen: Option<SharedString>,
    form: Option<ProfileForm>,
    problem: Option<SharedString>,
    profile: Entity<ChoiceState>,
    name: Entity<InputState>,
    delimiter: Entity<ChoiceState>,
    other_delimiter: Entity<InputState>,
    header: Entity<ChoiceState>,
    header_offset: Entity<ChoiceState>,
    encoding: Entity<ChoiceState>,
    applied: FormatProfile,
    pub(super) detected: String,
    pub(super) suggestion: Option<EncodingSuggestion>,
    _subscriptions: Vec<Subscription>,
}

impl FormatControls {
    pub(super) fn new(
        store: Option<FormatProfileStore>,
        window: &mut Window,
        cx: &mut Context<Panels>,
    ) -> Self {
        let delimiters = DelimiterMode::ALL
            .map(|mode| mode.label().to_owned())
            .into_iter()
            .chain(["Other…".to_owned()]);
        let offsets = (0..=MAX_FROZEN_HEADER_ROWS).map(|n| match n {
            0 => "0 (none)".to_owned(),
            1 => "1 preamble row".to_owned(),
            _ => format!("{n} preamble rows"),
        });
        let profile = select_state([AUTOMATIC.to_owned()], false, window, cx);
        let delimiter = select_state(delimiters, false, window, cx);
        let header = select_state(
            HEADERS.map(|(_, label)| label.to_owned()),
            false,
            window,
            cx,
        );
        let header_offset = select_state(offsets, false, window, cx);
        let encoding = select_state(ENCODINGS.map(str::to_owned), false, window, cx);
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Profile name"));
        let other_delimiter = cx.new(|cx| InputState::new(window, cx).placeholder("One character"));

        let mut subscriptions = vec![
            cx.subscribe_in(
                &profile,
                window,
                |this, _, _: &SelectEvent<SearchableVec<Choice>>, window, cx| {
                    this.choose_profile(window, cx);
                },
            ),
            cx.subscribe_in(
                &other_delimiter,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.match_profile(window, cx);
                    }
                },
            ),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => cx.notify(),
                    // Replacing a saved profile needs the button that says so.
                    InputEvent::PressEnter { .. } if this.replaced_profile(cx).is_none() => {
                        this.save_profile(window, cx);
                    }
                    _ => {}
                }
            }),
        ];
        subscriptions.push(cx.subscribe_in(
            &delimiter,
            window,
            |this, _, _: &SelectEvent<SearchableVec<Choice>>, window, cx| {
                this.match_profile(window, cx);
                if this.format.needs_character(cx) {
                    // The closing menu returns focus to its button first.
                    cx.defer_in(window, |this, window, cx| {
                        this.format
                            .other_delimiter
                            .update(cx, |state, cx| state.focus(window, cx));
                    });
                }
            },
        ));
        for control in [&header, &header_offset, &encoding] {
            subscriptions.push(cx.subscribe_in(
                control,
                window,
                |this, _, _: &SelectEvent<SearchableVec<Choice>>, window, cx| {
                    this.match_profile(window, cx);
                },
            ));
        }
        Self {
            store,
            profiles: vec![(AUTOMATIC.into(), FormatProfile::default())],
            names: vec![],
            chosen: None,
            form: None,
            problem: None,
            profile,
            name,
            delimiter,
            other_delimiter,
            header,
            header_offset,
            encoding,
            applied: FormatProfile::default(),
            detected: String::new(),
            suggestion: None,
            _subscriptions: subscriptions,
        }
    }

    /// **Other…** is chosen and its field is still empty.
    fn needs_character(&self, cx: &App) -> bool {
        self.delimiter.read(cx).selected_value() == Some(&OTHER_DELIMITER)
            && self.other_delimiter.read(cx).value().is_empty()
    }

    /// The settings the controls show, or why they cannot be used.
    fn selected(&self, cx: &App) -> Result<FormatProfile, String> {
        let index =
            |control: &Entity<ChoiceState>| control.read(cx).selected_value().copied().unwrap_or(0);
        let delimiter = match DelimiterMode::ALL.get(index(&self.delimiter)) {
            Some(mode) => mode.delimiter(),
            None => Some(
                delimiter_from_text(&self.other_delimiter.read(cx).value())
                    .ok_or(OTHER_DELIMITER_HELP)?,
            ),
        };
        let format = FormatProfile {
            delimiter,
            header_mode: HEADERS[index(&self.header)].0,
            header_offset_rows: index(&self.header_offset),
            encoding: encoding_from_label(index(&self.encoding)),
        };
        if format.header_mode == HeaderMode::FirstRow
            && format.header_offset_rows >= MAX_FROZEN_HEADER_ROWS
        {
            return Err(
                "Up to 15 preamble rows are allowed with a header row (16 total frozen rows)."
                    .into(),
            );
        }
        Ok(format)
    }

    fn show(&self, format: &FormatProfile, window: &mut Window, cx: &mut Context<Panels>) {
        let mode = DelimiterMode::from_delimiter(format.delimiter);
        let delimiter = DelimiterMode::ALL
            .iter()
            .position(|named| *named == mode)
            .unwrap_or(OTHER_DELIMITER);
        let header = HEADERS
            .iter()
            .position(|(mode, _)| *mode == format.header_mode)
            .unwrap_or(0);
        for (control, value) in [
            (&self.delimiter, delimiter),
            (&self.header, header),
            (&self.header_offset, format.header_offset_rows),
            (&self.encoding, encoding_index(format.encoding)),
        ] {
            control.update(cx, |state, cx| state.set_selected_value(&value, window, cx));
        }
        let other = match mode {
            DelimiterMode::Other(byte) => delimiter_text(byte),
            _ => String::new(),
        };
        self.other_delimiter
            .update(cx, |state, cx| state.set_value(other, window, cx));
    }
}

impl Panels {
    /// Reads the saved profiles and shows the format the file is open with.
    pub(super) fn open_format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.format.form = None;
        self.reload_profiles(window, cx);
        self.format.show(&self.format.applied, window, cx);
        self.match_profile(window, cx);
    }

    /// Opens the controls on a suggested encoding. Equals are left for the person to choose.
    pub fn preview_encoding_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_tool(Tool::Format, window, cx);
        if let Some(EncodingSuggestion { encodings, .. }) = &self.format.suggestion
            && let &[only] = encodings.as_slice()
        {
            self.choose_encoding(only, window, cx);
        }
        cx.notify();
    }

    fn choose_encoding(&mut self, encoding: Encoding, window: &mut Window, cx: &mut Context<Self>) {
        self.format.encoding.update(cx, |state, cx| {
            state.set_selected_value(&encoding_index(Some(encoding)), window, cx);
        });
        self.match_profile(window, cx);
        cx.notify();
    }

    pub(super) fn sync_format(
        &mut self,
        info: &DocumentSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = match info.header_offset_rows {
            0 => String::new(),
            1 => " · 1 preamble row".to_owned(),
            n => format!(" · {n} preamble rows"),
        };
        self.format.detected = format!(
            "Detected: {} · {} · {}{offset}",
            match DelimiterMode::from_delimiter(Some(info.delimiter)) {
                DelimiterMode::Other(byte) => format!("Delimiter {}", delimiter_text(byte)),
                named => named.label().to_owned(),
            },
            if info.has_header {
                "Header row"
            } else {
                "No header"
            },
            encoding_label(info.encoding),
        );
        self.format.suggestion = info.encoding_suggestion.clone();
        let applied = FormatProfile {
            delimiter: info.applied_delimiter,
            header_mode: info.applied_header_mode,
            header_offset_rows: info.applied_header_offset_rows.min(MAX_FROZEN_HEADER_ROWS),
            encoding: info.applied_encoding,
        };
        if self.format.applied != applied {
            self.format.applied = applied;
            if self.active != Some(Tool::Format) {
                self.format.show(&applied, window, cx);
            }
        }
    }

    fn reload_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let format = &mut self.format;
        format.problem = None;
        format.names.clear();
        format.profiles.truncate(1);
        match format.store.as_ref().map(FormatProfileStore::list) {
            Some(Ok(list)) => {
                let mut broken = Vec::new();
                for entry in list.entries {
                    match entry.profile {
                        Ok(profile) => format.profiles.push((entry.name.clone().into(), profile)),
                        Err(error) => broken.push(error.to_string()),
                    }
                    format.names.push(entry.name);
                }
                format.problem = match broken.as_slice() {
                    [] if list.truncated => Some("Only the first 200 profiles are listed.".into()),
                    [] => None,
                    [only] => Some(only.clone().into()),
                    [first, rest @ ..] => {
                        Some(format!("{first} {} more cannot be used.", rest.len()).into())
                    }
                };
            }
            Some(Err(error)) => format.problem = Some(error.to_string().into()),
            None => {}
        }
        let titles = format.profiles.iter().map(|(name, _)| name.to_string());
        let items = choices(titles.collect::<Vec<_>>());
        format
            .profile
            .update(cx, |state, cx| state.set_items(items, window, cx));
    }

    fn choose_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.format.profile.read(cx).selected_value().copied();
        let Some((name, profile)) = index.and_then(|i| self.format.profiles.get(i)).cloned() else {
            return;
        };
        self.format.chosen = Some(name);
        self.format.form = None;
        self.format.show(&profile, window, cx);
        self.match_profile(window, cx);
    }

    /// Names the profile the controls match, or shows them as custom settings.
    fn match_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.format.selected(cx).ok();
        let matches = |(_, profile): &(SharedString, FormatProfile)| Some(*profile) == selected;
        let profiles = &self.format.profiles;
        let index = profiles
            .iter()
            .position(|entry| Some(&entry.0) == self.format.chosen.as_ref() && matches(entry))
            .or_else(|| profiles.iter().position(matches));
        self.format.profile.update(cx, |state, cx| {
            state.set_selected_index(index.map(IndexPath::new), window, cx);
        });
        if matches!(self.format.form, Some(ProfileForm::Delete(_))) {
            self.format.form = None;
        }
        cx.notify();
    }

    /// The saved profile that is selected, leaving out [`AUTOMATIC`].
    fn selected_profile(&self, cx: &App) -> Option<SharedString> {
        let index = self.format.profile.read(cx).selected_value().copied()?;
        (index > 0)
            .then(|| self.format.profiles.get(index))
            .flatten()
            .map(|(name, _)| name.clone())
    }

    fn begin_save_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let suggested = self
            .format
            .chosen
            .clone()
            .filter(|name| {
                self.format
                    .names
                    .iter()
                    .any(|saved| saved.as_str() == &**name)
            })
            .unwrap_or_default();
        self.format.form = Some(ProfileForm::Save);
        self.format.problem = None;
        self.format.name.update(cx, |state, cx| {
            state.set_value(suggested, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// The saved name that saving now would replace.
    fn replaced_profile(&self, cx: &App) -> Option<&String> {
        let name = self.format.name.read(cx).value();
        let name = name.trim();
        let names = &self.format.names;
        names
            .iter()
            .find(|saved| saved.as_str() == name)
            .or_else(|| names.iter().find(|saved| saved.eq_ignore_ascii_case(name)))
    }

    fn save_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(store), Ok(profile)) = (self.format.store.clone(), self.format.selected(cx))
        else {
            return;
        };
        // The store decides which file the typed name means, as it does for the CLI.
        let name = self.format.name.read(cx).value().trim().to_owned();
        match store.save(&name, &profile, self.replaced_profile(cx).is_some()) {
            Ok(name) => {
                self.format.form = None;
                self.reload_profiles(window, cx);
                self.format.chosen = Some(name.into());
                self.match_profile(window, cx);
                self.format
                    .profile
                    .update(cx, |state, cx| state.focus(window, cx));
            }
            Err(error) => {
                // Another window or the CLI may have saved this name since the list was read.
                let changed = matches!(error, FormatProfileError::AlreadyExists(_));
                if changed {
                    self.reload_profiles(window, cx);
                }
                self.format.problem = Some(error.to_string().into());
            }
        }
        cx.notify();
    }

    fn delete_profile(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.format.store.as_ref().map(|store| store.delete(name));
        self.format.form = None;
        self.format.chosen = None;
        self.reload_profiles(window, cx);
        if let Some(Err(error)) = result {
            self.format.problem = Some(error.to_string().into());
        }
        self.match_profile(window, cx);
        self.format
            .profile
            .update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn format_content(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.format.selected(cx);
        let other_delimiter =
            self.format.delimiter.read(cx).selected_value() == Some(&OTHER_DELIMITER);
        let note = |text: SharedString, cx: &Context<Self>| {
            div()
                .text_size(px(12.))
                .text_color(cx.theme().muted_foreground)
                .child(text)
        };
        div()
            .flex()
            .flex_col()
            .w(px(336.))
            .gap_3()
            .text_size(px(13.))
            .child(self.heading("Format", cx))
            .child(note(self.format.detected.clone().into(), cx))
            .when(self.format.store.is_some(), |this| {
                this.child(self.profile_row(cx))
            })
            .child(control_row(
                "Delimiter",
                Select::new(&self.format.delimiter)
                    .id("format-delimiter")
                    .small()
                    .h(px(30.))
                    .w_full()
                    .accessibility_label("Delimiter"),
            ))
            .when(other_delimiter, |this| {
                this.child(control_row(
                    "Character",
                    Input::new(&self.format.other_delimiter)
                        .id("format-other-delimiter")
                        .small()
                        .aria_label("Delimiter character"),
                ))
            })
            .child(control_row(
                "Header",
                Select::new(&self.format.header)
                    .id("format-header")
                    .small()
                    .h(px(30.))
                    .w_full()
                    .accessibility_label("Header row"),
            ))
            .child(control_row(
                "Header offset",
                Select::new(&self.format.header_offset)
                    .id("format-header-offset")
                    .small()
                    .h(px(30.))
                    .w_full()
                    .menu_max_h(px(240.))
                    .accessibility_label("Frozen preamble rows before header"),
            ))
            .child(control_row(
                "Encoding",
                Select::new(&self.format.encoding)
                    .id("format-encoding")
                    .small()
                    .h(px(30.))
                    .w_full()
                    .accessibility_label("Text encoding"),
            ))
            .when_some(self.format.suggestion.clone(), |this, suggestion| {
                this.child(self.encoding_preview(suggestion, cx))
            })
            .when_some(selected.as_ref().err().cloned(), |this, error| {
                // An empty field is a hint, not a mistake yet.
                let mistake = !self.format.needs_character(cx);
                this.child(
                    note(error.into(), cx).when(mistake, |this| this.text_color(cx.theme().danger)),
                )
            })
            .when_some(self.format.problem.clone(), |this, problem| {
                this.child(
                    note(problem, cx)
                        .id("format-profile-problem")
                        .role(Role::Status)
                        .test_support()
                        .text_color(cx.theme().danger),
                )
            })
            .when(self.dirty, |this| {
                this.child(note(
                    "Save or discard your changes before changing the format.".into(),
                    cx,
                ))
            })
            .when(self.live_watching, |this| {
                this.child(note(
                    "Stop Live Watch before changing format or encoding.".into(),
                    cx,
                ))
            })
            .child(match self.format.form.clone() {
                Some(ProfileForm::Save) => self.save_profile_row(selected.is_ok(), cx),
                Some(ProfileForm::Delete(name)) => self.delete_profile_row(name, cx),
                None => self.format_footer(selected.ok(), cx),
            })
            .into_any_element()
    }

    /// One real cell as it reads now and as it would read, with the encodings to choose.
    fn encoding_preview(
        &self,
        suggestion: EncodingSuggestion,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let sample = |text: String| div().min_w_0().truncate().child(text);
        let equals = suggestion.encodings.len() > 1;
        div()
            .id("encoding-preview")
            .role(Role::Group)
            .aria_label(format!(
                "Suggested from sample. {} now, {} in {}.",
                suggestion.before,
                suggestion.after,
                suggestion.names()
            ))
            .test_support()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child("Suggested from sample")
            .child(control_row("Now", sample(suggestion.before)))
            .child(control_row("Suggested", sample(suggestion.after)))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .children(suggestion.encodings.into_iter().map(|encoding| {
                        Button::new(encoding.label())
                            .label(encoding.label())
                            .small()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_encoding(encoding, window, cx);
                            }))
                    })),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(if equals {
                        "Both read the sample the same way. Check the text, choose one, then click Reopen."
                    } else {
                        "Check the text before you click Reopen. Only the first rows were compared."
                    }),
            )
    }

    fn profile_row(&self, cx: &mut Context<Self>) -> Div {
        let deletable = self.selected_profile(cx);
        control_row(
            "Profile",
            div()
                .flex()
                .gap_1()
                .child(
                    div().flex_1().min_w_0().child(
                        Select::new(&self.format.profile)
                            .id("format-profile")
                            .small()
                            .h(px(30.))
                            .w_full()
                            .menu_max_h(px(240.))
                            .placeholder("Custom settings")
                            .accessibility_label("Format profile"),
                    ),
                )
                .when_some(deletable, |this, name| {
                    this.child(
                        Button::new("format-profile-delete")
                            .label("Delete…")
                            .ghost()
                            .small()
                            .h(px(30.))
                            .accessibility_label(format!("Delete profile {name}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.format.form = Some(ProfileForm::Delete(name.clone()));
                                cx.notify();
                            })),
                    )
                }),
        )
    }

    fn format_footer(&self, selected: Option<FormatProfile>, cx: &mut Context<Self>) -> Div {
        let can_save = selected.is_some_and(|format| format != FormatProfile::default())
            && self.selected_profile(cx).is_none();
        let can_reopen = selected.is_some_and(|format| format != self.format.applied)
            && !self.busy
            && !self.dirty
            && !self.live_watching;
        footer(cx)
            .when(self.format.store.is_some(), |this| {
                this.child(
                    Button::new("format-profile-save-as")
                        .label("Save as Profile…")
                        .ghost()
                        .small()
                        .disabled(!can_save)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.begin_save_profile(window, cx);
                        })),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("format-cancel")
                    .label("Cancel")
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .child(
                Button::new("format-reopen")
                    .label("Reopen")
                    .primary()
                    .small()
                    .disabled(!can_reopen)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(format) = selected {
                            cx.emit(PanelEvent::Reopen(format.open_options(), format.encoding));
                            this.close(window, cx);
                        }
                    })),
            )
    }

    fn save_profile_row(&self, valid: bool, cx: &mut Context<Self>) -> Div {
        let replaces = self.replaced_profile(cx).is_some();
        let empty = self.format.name.read(cx).value().trim().is_empty();
        footer(cx)
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.format.name)
                        .id("format-profile-name")
                        .small()
                        .aria_label("Profile name"),
                ),
            )
            .child(self.back_button("Cancel", cx))
            .child(
                Button::new("format-profile-save")
                    .label(if replaces { "Replace" } else { "Save" })
                    .primary()
                    .small()
                    .disabled(empty || !valid)
                    .on_click(cx.listener(|this, _, window, cx| this.save_profile(window, cx))),
            )
    }

    fn delete_profile_row(&self, name: SharedString, cx: &mut Context<Self>) -> Div {
        footer(cx)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(format!("Delete the profile “{name}”?")),
            )
            .child(self.back_button("Keep", cx))
            .child(
                Button::new("format-profile-delete-confirm")
                    .label("Delete")
                    .danger()
                    .small()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.delete_profile(&name, window, cx);
                    })),
            )
    }

    fn back_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new("format-profile-back")
            .label(label)
            .small()
            .on_click(cx.listener(|this, _, window, cx| {
                this.format.form = None;
                this.format
                    .profile
                    .update(cx, |state, cx| state.focus(window, cx));
                cx.notify();
            }))
    }
}

fn control_row(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().w(px(96.)).flex_shrink_0().child(label))
        .child(
            div()
                .w(px(216.))
                .h(px(30.))
                .flex()
                .items_center()
                .flex_shrink_0()
                .min_w_0()
                .child(div().w_full().min_w_0().child(control)),
        )
}

fn footer(cx: &Context<Panels>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .pt_2()
        .border_t_1()
        .border_color(cx.theme().border)
}
