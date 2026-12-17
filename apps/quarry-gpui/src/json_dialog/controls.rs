use super::*;
use quarry_core::json_export::valid_separator;

pub(super) struct Editors {
    pub scope: Entity<ChoiceState>,
    pub shape: Entity<ChoiceState>,
    pub map_key: Entity<ChoiceState>,
    pub indent: Entity<ChoiceState>,
    pub style: Entity<ChoiceState>,
    pub empty: Entity<ChoiceState>,
    pub missing: Entity<ChoiceState>,
    pub sample: Entity<ChoiceState>,
    pub separator: Entity<InputState>,
    pub marker: Entity<InputState>,
    pub search: Entity<InputState>,
    _subs: Vec<Subscription>,
}

pub(super) struct FieldRow {
    pub index: usize,
    pub key: Entity<InputState>,
    pub kind: Entity<ChoiceState>,
    pub separator: Entity<InputState>,
    _subs: Vec<Subscription>,
}

pub(super) fn field_label(input: &Snapshot, column: usize) -> String {
    let name = input
        .headers
        .get(column)
        .and_then(Option::as_deref)
        .unwrap_or("");
    let label = name.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "{}  {}",
        column + 1,
        label.chars().take(80).collect::<String>()
    )
}

pub(super) const KIND_LABELS: [&str; 8] = [
    "String", "Auto", "Integer", "Number", "Boolean", "JSON", "List", "Null",
];
const STYLE_LABELS: [&str; 3] = ["Keep original", "camelCase", "snake_case"];
const SHAPE_LABELS: [&str; 3] = ["Objects", "Arrays", "Keyed by ID"];

pub(super) fn select(
    labels: &[&str],
    current: usize,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ChoiceState> {
    make_select(
        labels.iter().map(|s| s.to_string()),
        current,
        false,
        window,
        cx,
    )
}

pub(super) fn index<T: PartialEq>(options: &[T], value: T) -> usize {
    options.iter().position(|v| v == &value).unwrap_or(0)
}

pub(super) fn on_select(
    state: &Entity<ChoiceState>,
    window: &mut Window,
    cx: &mut Context<JsonDialog>,
    change: impl Fn(&mut JsonDialog, usize, &mut Window, &mut Context<JsonDialog>) + 'static,
) -> Subscription {
    cx.subscribe_in(
        state,
        window,
        move |s, sel, _: &SelectEvent<SearchableVec<Choice>>, window, cx| {
            if !s.locked(cx)
                && let Some(&value) = sel.read(cx).selected_value()
            {
                change(s, value, window, cx);
            }
        },
    )
}

fn on_input(
    state: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<JsonDialog>,
    change: impl Fn(&mut JsonDialog, String, &mut Window, &mut Context<JsonDialog>) + 'static,
) -> Subscription {
    cx.subscribe_in(
        state,
        window,
        move |s, input, event: &InputEvent, window, cx| {
            if !s.locked(cx) && matches!(event, InputEvent::Change) {
                change(s, input.read(cx).value().to_string(), window, cx);
            }
        },
    )
}

impl Editors {
    pub fn new(
        input: &Snapshot,
        current: usize,
        mapping: &Mapping,
        rows: u64,
        window: &mut Window,
        cx: &mut Context<JsonDialog>,
    ) -> Self {
        let scope = make_select(
            input.scopes.iter().map(|s| s.label.to_owned()),
            current,
            false,
            window,
            cx,
        );
        let shape = select(&SHAPE_LABELS, index(Shape::ALL, mapping.shape), window, cx);
        let columns = &input.scopes[current].columns;
        let key_index = mapping
            .key_column
            .and_then(|col| columns.iter().position(|c| *c == col))
            .unwrap_or(0);
        let map_key = make_select(
            columns.iter().map(|i| field_label(input, *i)),
            key_index,
            true,
            window,
            cx,
        );
        let indent = make_select(
            (0..=8).map(|i| match i {
                0 => "Compact".into(),
                1 => "1 space".into(),
                n => format!("{n} spaces"),
            }),
            mapping.indent as usize,
            false,
            window,
            cx,
        );
        let style = select(
            &STYLE_LABELS,
            index(KeyStyle::ALL, mapping.key_style),
            window,
            cx,
        );
        let arrays = mapping.shape == Shape::Arrays;
        let empty = select(
            if arrays {
                &["Empty string", "Null"]
            } else {
                &["Empty string", "Null", "Omit key"]
            },
            index(Empty::ALL, mapping.empty),
            window,
            cx,
        );
        let missing = select(
            if arrays {
                &["Null"]
            } else {
                &["Null", "Omit key"]
            },
            index(Missing::ALL, mapping.missing),
            window,
            cx,
        );
        let sample = make_select(
            SAMPLES.iter().map(|n| {
                if *n == 1 {
                    "1 row".into()
                } else {
                    format!("{n} rows")
                }
            }),
            index(&SAMPLES, rows),
            false,
            window,
            cx,
        );
        let separator = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(mapping.nest.clone().unwrap_or_else(|| ".".into()))
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find column"));
        let marker = cx.new(|cx| InputState::new(window, cx).placeholder("Example: NULL"));
        let subs = vec![
            on_select(&scope, window, cx, |s, i, w, cx| s.switch_scope(i, w, cx)),
            on_select(&shape, window, cx, |s, i, w, cx| {
                let was_array = s.mapping.shape == Shape::Arrays;
                s.mapping.shape = Shape::ALL[i];
                if s.mapping.shape == Shape::Map {
                    let key = s
                        .editors
                        .map_key
                        .read(cx)
                        .selected_value()
                        .copied()
                        .unwrap_or(0);
                    s.mapping.key_column = s.input.scopes[s.scope].columns.get(key).copied();
                    if s.mapping.format == Format::Ndjson {
                        s.mapping.format = Format::Json;
                        s.mapping.indent = s
                            .editors
                            .indent
                            .read(cx)
                            .selected_value()
                            .copied()
                            .unwrap_or(0) as u8;
                    }
                }
                if s.mapping.shape == Shape::Arrays {
                    // Keep valid settings for switching back to objects.
                    if s.mapping
                        .nest
                        .as_deref()
                        .is_some_and(|v| !valid_separator(v))
                    {
                        s.mapping.nest = None;
                    }
                    if s.mapping.empty == Empty::Omit {
                        s.mapping.empty = Empty::Null;
                        s.editors
                            .empty
                            .update(cx, |sel, cx| sel.set_selected_value(&1, w, cx));
                    }
                    if s.mapping.missing == Missing::Omit {
                        s.mapping.missing = Missing::Null;
                        s.editors
                            .missing
                            .update(cx, |sel, cx| sel.set_selected_value(&0, w, cx));
                    }
                }
                if was_array != (s.mapping.shape == Shape::Arrays) {
                    s.rebuild(w, cx);
                }
                s.changed(cx);
            }),
            on_select(&map_key, window, cx, |s, i, _, cx| {
                s.mapping.key_column = s.input.scopes[s.scope].columns.get(i).copied();
                s.changed(cx);
            }),
            on_select(&indent, window, cx, |s, i, _, cx| {
                s.mapping.indent = i as u8;
                s.changed(cx);
            }),
            on_select(&style, window, cx, |s, i, _, cx| {
                s.mapping.key_style = KeyStyle::ALL[i];
                s.changed(cx);
            }),
            on_select(&empty, window, cx, |s, i, _, cx| {
                s.mapping.empty = Empty::ALL[i];
                s.changed(cx);
            }),
            on_select(&missing, window, cx, |s, i, _, cx| {
                s.mapping.missing = Missing::ALL[i];
                s.changed(cx);
            }),
            on_select(&sample, window, cx, |s, i, _, cx| {
                s.rows = SAMPLES[i];
                s.schedule_preview(false, cx);
            }),
            on_input(&separator, window, cx, |s, v, _, cx| {
                if s.mapping.nest.is_some() {
                    s.mapping.nest = Some(v);
                    s.changed(cx);
                }
            }),
            cx.subscribe_in(&marker, window, |s, _, event: &InputEvent, window, cx| {
                if !s.locked(cx) && matches!(event, InputEvent::PressEnter { .. }) {
                    s.add_marker(window, cx);
                }
            }),
            on_input(&search, window, cx, |s, _, window, cx| {
                s.isolated = None;
                s.field_page = 0;
                s.refresh_fields(window, cx);
            }),
        ];
        Self {
            scope,
            shape,
            map_key,
            indent,
            style,
            empty,
            missing,
            sample,
            separator,
            marker,
            search,
            _subs: subs,
        }
    }
}

impl FieldRow {
    fn new(
        index: usize,
        field: &quarry_core::json_export::Field,
        window: &mut Window,
        cx: &mut Context<JsonDialog>,
    ) -> Self {
        let key = cx.new(|cx| InputState::new(window, cx).default_value(field.key.clone()));
        let kind = select(&KIND_LABELS, self::index(Kind::ALL, field.kind), window, cx);
        let separator =
            cx.new(|cx| InputState::new(window, cx).default_value(field.separator.clone()));
        let list_editor = separator.clone();
        let subs = vec![
            cx.subscribe_in(
                &key,
                window,
                move |s, input, event: &InputEvent, window, cx| {
                    if s.locked(cx) {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            s.mapping.fields[index].key = input.read(cx).value().to_string();
                            // Bulk actions must follow the search immediately. Keep
                            // the editor mounted so the user can finish typing.
                            let query = s.editors.search.read(cx).value().to_lowercase();
                            match (
                                s.field_matches.binary_search(&index),
                                s.field_matches_query(index, &query),
                            ) {
                                (Ok(pos), false) => {
                                    s.field_matches.remove(pos);
                                }
                                (Err(pos), true) => s.field_matches.insert(pos, index),
                                _ => {}
                            }
                            s.changed(cx);
                        }
                        InputEvent::Blur | InputEvent::PressEnter { .. }
                            if s.field_matches.binary_search(&index).is_err() =>
                        {
                            s.refresh_fields(window, cx);
                        }
                        _ => {}
                    }
                },
            ),
            on_select(&kind, window, cx, move |s, i, w, cx| {
                let field = &mut s.mapping.fields[index];
                field.kind = Kind::ALL[i];
                if !valid_separator(&field.separator) {
                    field.separator = "|".into();
                    list_editor.update(cx, |v, cx| v.set_value("|", w, cx));
                }
                s.changed(cx);
            }),
            on_input(&separator, window, cx, move |s, v, _, cx| {
                s.mapping.fields[index].separator = v;
                s.changed(cx);
            }),
        ];
        Self {
            index,
            key,
            kind,
            separator,
            _subs: subs,
        }
    }
}

impl JsonDialog {
    fn field_matches_query(&self, index: usize, query: &str) -> bool {
        let field = &self.mapping.fields[index];
        if let Some(column) = self.isolated {
            return column == field.column;
        }
        query.is_empty()
            || field.key.to_lowercase().contains(query)
            || field_label(&self.input, field.column)
                .to_lowercase()
                .contains(query)
    }

    pub(super) fn refresh_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Replacing a page discards its editors. Keep focus in the dialog,
        // without interrupting typing in the persistent search field.
        if self.fields.iter().any(|field| {
            field.key.focus_handle(cx).contains_focused(window, cx)
                || field.kind.focus_handle(cx).contains_focused(window, cx)
                || field
                    .separator
                    .focus_handle(cx)
                    .contains_focused(window, cx)
        }) {
            self.anchor.focus(window, cx);
        }
        // Never create a widget tree per column for a wide document.
        let query = self.editors.search.read(cx).value().to_lowercase();
        self.field_matches = (0..self.mapping.fields.len())
            .filter(|&i| self.field_matches_query(i, &query))
            .collect();
        self.field_page = self
            .field_page
            .min(self.field_matches.len().saturating_sub(1) / PAGE_SIZE);
        self.fields = self
            .field_matches
            .iter()
            .copied()
            .skip(self.field_page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .map(|i| FieldRow::new(i, &self.mapping.fields[i], window, cx))
            .collect();
        cx.notify();
    }

    pub(super) fn reveal(
        &mut self,
        column: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked(cx) {
            return;
        }
        if self.review.is_some() {
            return;
        }
        self.anchor.focus(window, cx);
        self.show_preview = false;
        self.isolated = column;
        self.field_page = 0;
        self.page = Page::Fields;
        self.refresh_fields(window, cx);
    }

    pub(super) fn move_field(
        &mut self,
        index: usize,
        up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked(cx)
            || self.isolated.is_some()
            || !self.editors.search.read(cx).value().is_empty()
        {
            return;
        }
        let destination = if up {
            index.saturating_sub(1)
        } else {
            index + 1
        };
        if index == destination || destination >= self.mapping.fields.len() {
            return;
        }
        self.mapping.fields.swap(index, destination);
        // Changing pages unmounts the focused row's reorder button.
        if self.field_page != destination / PAGE_SIZE {
            self.anchor.focus(window, cx);
        }
        self.field_page = destination / PAGE_SIZE;
        self.refresh_fields(window, cx);
        self.changed(cx);
    }

    pub(super) fn set_format(
        &mut self,
        format: Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mapping.format == format {
            return;
        }
        self.mapping.format = format;
        if format == Format::Ndjson {
            self.mapping.indent = 0;
            if self.mapping.shape == Shape::Map {
                self.mapping.shape = Shape::Objects;
                self.editors
                    .shape
                    .update(cx, |sel, cx| sel.set_selected_value(&0, window, cx));
            }
        } else {
            self.mapping.indent = self
                .editors
                .indent
                .read(cx)
                .selected_value()
                .copied()
                .unwrap_or(2) as u8;
        }
        self.changed(cx);
    }

    pub(super) fn auto(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        for field in self.mapping.fields.iter_mut().filter(|f| f.included) {
            if enabled && field.kind == Kind::Text {
                field.kind = Kind::Auto;
            } else if !enabled && field.kind == Kind::Auto {
                field.kind = Kind::Text;
            }
        }
        if self.page == Page::Fields {
            self.refresh_fields(window, cx);
        }
        self.changed(cx);
    }

    pub(super) fn add_marker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.editors.marker.read(cx).value().to_string();
        if value.is_empty() || value.len() > 4096 || self.mapping.null_values.len() >= 64 {
            self.notice = Some(Err(
                "Enter a nonempty marker up to 4096 bytes. Use at most 64 markers.".into(),
            ));
            cx.notify();
            return;
        }
        if !self.mapping.null_values.contains(&value) {
            self.mapping.null_values.push(value);
        }
        self.editors
            .marker
            .update(cx, |v, cx| v.set_value("", window, cx));
        self.changed(cx);
    }
}
