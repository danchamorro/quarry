//! Open Section modal dialog with exact checked `u64` byte inputs (From / To / Size),
//! explicit consistent binary units (`Bytes`–`TiB`), coarse 1%-step navigation, and
//! unchecked-by-default `"No quoted fields (quote = None)"` trust option (ADR 0014 / `T11`).

use std::path::PathBuf;
use std::rc::Rc;

use crate::operations::{DialogAnchor, open_menu_dialog};
use gpui_kit::component::{
    ActiveTheme, Disableable, IndexPath, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
};
use gpui_kit::{prelude::*, *};
use quarry_core::{
    ByteUnit, ByteWindow, Encoding, HeaderMode, OpenOptions, SectionOpenOptions,
    format_exact_bytes_in_unit, parse_exact_byte_input,
};
use quarry_workbench::format_bytes;

type OpenSectionSubmitFn = Box<
    dyn Fn(PathBuf, ByteWindow, SectionOpenOptions, &mut Window, &mut App) -> Result<(), String>,
>;

#[derive(Clone)]
struct UnitChoice {
    unit: ByteUnit,
}

impl SelectItem for UnitChoice {
    type Value = ByteUnit;

    fn title(&self) -> SharedString {
        self.unit.label().into()
    }

    fn value(&self) -> &ByteUnit {
        &self.unit
    }
}

type UnitSelectState = SelectState<SearchableVec<UnitChoice>>;

#[derive(Clone)]
struct EncodingChoice {
    encoding: Option<Encoding>,
    label: &'static str,
}

impl SelectItem for EncodingChoice {
    type Value = Option<Encoding>;

    fn title(&self) -> SharedString {
        self.label.into()
    }

    fn value(&self) -> &Option<Encoding> {
        &self.encoding
    }
}

/// Active tab context pre-populated into the `Open Section…` modal.
#[derive(Clone, Debug)]
pub struct InitialSectionTarget {
    pub path: PathBuf,
    pub delimiter: Option<u8>,
    pub header_mode: HeaderMode,
    pub header_offset_rows: usize,
    pub encoding: Option<Encoding>,
}

type EncodingSelectState = SelectState<SearchableVec<EncodingChoice>>;

#[derive(Clone)]
struct DelimiterChoice {
    delimiter: Option<u8>,
    label: SharedString,
}

impl SelectItem for DelimiterChoice {
    type Value = Option<u8>;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Option<u8> {
        &self.delimiter
    }
}

type DelimiterSelectState = SelectState<SearchableVec<DelimiterChoice>>;

#[derive(Clone)]
struct HeaderModeChoice {
    mode: HeaderMode,
    label: &'static str,
}

impl SelectItem for HeaderModeChoice {
    type Value = HeaderMode;

    fn title(&self) -> SharedString {
        self.label.into()
    }

    fn value(&self) -> &HeaderMode {
        &self.mode
    }
}

type HeaderModeSelectState = SelectState<SearchableVec<HeaderModeChoice>>;

const ENCODING_CHOICES: [(Option<Encoding>, &str); 6] = [
    (None, "Auto"),
    (Some(Encoding::Utf8), "UTF-8"),
    (Some(Encoding::Utf16Le), "UTF-16 LE"),
    (Some(Encoding::Utf16Be), "UTF-16 BE"),
    (Some(Encoding::Windows1252), "Windows-1252"),
    (Some(Encoding::Latin1), "ISO-8859-1"),
];

const DELIMITER_CHOICES: [(Option<u8>, &str); 5] = [
    (None, "Auto"),
    (Some(b','), "Comma (,)"),
    (Some(b'\t'), "Tab (\\t)"),
    (Some(b'|'), "Pipe (|)"),
    (Some(b';'), "Semicolon (;)"),
];

const HEADER_MODE_CHOICES: [(HeaderMode, &str); 3] = [
    (HeaderMode::Auto, "Auto"),
    (HeaderMode::FirstRow, "First row"),
    (HeaderMode::NoHeader, "No header"),
];

fn encoding_choice_index(encoding: Option<Encoding>) -> usize {
    ENCODING_CHOICES
        .iter()
        .position(|(candidate, _)| *candidate == encoding)
        .unwrap_or(0)
}

/// The named choices, plus the active tab's own delimiter when it is none of them.
fn delimiter_choices(inherited: Option<u8>) -> Vec<DelimiterChoice> {
    let mut choices: Vec<_> = DELIMITER_CHOICES
        .into_iter()
        .map(|(delimiter, label)| DelimiterChoice {
            delimiter,
            label: label.into(),
        })
        .collect();
    if let Some(byte) = inherited
        && choices.iter().all(|choice| choice.delimiter != inherited)
    {
        choices.push(DelimiterChoice {
            delimiter: inherited,
            label: format!("Other ({})", quarry_workbench::delimiter_text(byte)).into(),
        });
    }
    choices
}

fn header_mode_choice_index(mode: HeaderMode) -> usize {
    HEADER_MODE_CHOICES
        .iter()
        .position(|(candidate, _)| *candidate == mode)
        .unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LastEditedField {
    From,
    To,
    Size,
}

struct OpenSectionDialogState {
    on_open_section: OpenSectionSubmitFn,
    close_anchor: DialogAnchor,
    path: Option<PathBuf>,
    file_size: u64,
    unit: ByteUnit,
    unit_select: Entity<UnitSelectState>,
    encoding: Option<Encoding>,
    encoding_inherited: bool,
    encoding_select: Entity<EncodingSelectState>,
    delimiter: Option<u8>,
    delimiter_inherited: bool,
    delimiter_select: Entity<DelimiterSelectState>,
    header_mode: HeaderMode,
    header_mode_inherited: bool,
    /// Preamble rows of the active tab. They have no control here, so another file clears them.
    header_offset_rows: usize,
    header_select: Entity<HeaderModeSelectState>,
    from_input: Entity<InputState>,
    to_input: Entity<InputState>,
    size_input: Entity<InputState>,
    from_bytes: u64,
    to_bytes: u64,
    size_bytes: u64,
    quote_free_confirmed: bool,
    suppress_sync: bool,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl OpenSectionDialogState {
    fn set_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path_changed = self.path.as_ref() != Some(&path);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        self.path = Some(path);
        self.file_size = size;
        self.quote_free_confirmed = false;
        if path_changed {
            self.header_offset_rows = 0;
            if self.encoding_inherited {
                self.encoding = None;
                self.encoding_inherited = false;
                self.encoding_select.update(cx, |sel, cx| {
                    sel.set_selected_index(Some(IndexPath::new(0)), window, cx);
                });
            }
            if self.delimiter_inherited {
                self.delimiter = None;
                self.delimiter_inherited = false;
                self.delimiter_select.update(cx, |sel, cx| {
                    sel.set_selected_index(Some(IndexPath::new(0)), window, cx);
                });
            }
            if self.header_mode_inherited {
                self.header_mode = HeaderMode::Auto;
                self.header_mode_inherited = false;
                self.header_select.update(cx, |sel, cx| {
                    sel.set_selected_index(Some(IndexPath::new(0)), window, cx);
                });
            }
        }
        let default_unit = ByteUnit::default_for_size(size);
        let default_size = size.min(10 * 1024 * 1024);
        self.from_bytes = 0;
        self.size_bytes = default_size;
        self.to_bytes = default_size;
        self.unit = default_unit;
        if let Some(idx) = ByteUnit::ALL.iter().position(|u| *u == default_unit) {
            self.unit_select.update(cx, |sel, cx| {
                sel.set_selected_index(Some(IndexPath::new(idx)), window, cx);
            });
        }
        self.sync_inputs_from_bytes(window, cx);
        self.validate_window();
        cx.notify();
    }

    fn sync_inputs_from_bytes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let factor = self.unit.factor();
        // If any endpoint isn't evenly divisible by the selected unit, switch display to Bytes so
        // exact integer values are never silently truncated.
        if factor > 1
            && (!self.from_bytes.is_multiple_of(factor)
                || !self.to_bytes.is_multiple_of(factor)
                || !self.size_bytes.is_multiple_of(factor))
        {
            self.unit = ByteUnit::Bytes;
            self.unit_select.update(cx, |sel, cx| {
                sel.set_selected_index(Some(IndexPath::new(0)), window, cx);
            });
        }
        let (from_val, _) = format_exact_bytes_in_unit(self.from_bytes, self.unit);
        let (to_val, _) = format_exact_bytes_in_unit(self.to_bytes, self.unit);
        let (size_val, _) = format_exact_bytes_in_unit(self.size_bytes, self.unit);

        self.suppress_sync = true;
        self.from_input.update(cx, |input, cx| {
            input.set_value(from_val.to_string(), window, cx);
        });
        self.to_input.update(cx, |input, cx| {
            input.set_value(to_val.to_string(), window, cx);
        });
        self.size_input.update(cx, |input, cx| {
            input.set_value(size_val.to_string(), window, cx);
        });
        self.suppress_sync = false;
    }

    fn handle_field_change(
        &mut self,
        edited: LastEditedField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.suppress_sync {
            return;
        }
        let unit = self.unit;
        let from_str = self.from_input.read(cx).value().to_string();
        let to_str = self.to_input.read(cx).value().to_string();
        let size_str = self.size_input.read(cx).value().to_string();

        match edited {
            LastEditedField::From => match parse_exact_byte_input(&from_str, unit) {
                Ok(from) => {
                    self.from_bytes = from;
                    match from.checked_add(self.size_bytes) {
                        Some(to) => {
                            self.to_bytes = to.min(self.file_size.max(from));
                            self.size_bytes = self.to_bytes.saturating_sub(self.from_bytes);
                            let factor = unit.factor();
                            if factor > 1
                                && (!self.from_bytes.is_multiple_of(factor)
                                    || !self.to_bytes.is_multiple_of(factor)
                                    || !self.size_bytes.is_multiple_of(factor))
                            {
                                // Switch the unit selector and all three fields to Bytes together
                                // so displayed values always match the active unit label.
                                self.sync_inputs_from_bytes(window, cx);
                            } else {
                                let (to_val, _) = format_exact_bytes_in_unit(self.to_bytes, unit);
                                let (size_val, _) =
                                    format_exact_bytes_in_unit(self.size_bytes, unit);
                                self.suppress_sync = true;
                                self.to_input.update(cx, |input, cx| {
                                    input.set_value(to_val.to_string(), window, cx);
                                });
                                self.size_input.update(cx, |input, cx| {
                                    input.set_value(size_val.to_string(), window, cx);
                                });
                                self.suppress_sync = false;
                            }
                            self.validate_all_inputs(cx);
                        }
                        None => {
                            self.error = Some("From + Size overflows 64-bit byte range.".into());
                        }
                    }
                }
                Err(err) => {
                    self.error = Some(format!("From: {err}"));
                }
            },
            LastEditedField::Size => match parse_exact_byte_input(&size_str, unit) {
                Ok(size) => {
                    // Only derive `To` when `From` itself parses cleanly; otherwise keep `From`'s
                    // error visible so invalid text in `From` cannot be masked.
                    match parse_exact_byte_input(&from_str, unit) {
                        Ok(from) => {
                            self.from_bytes = from;
                            self.size_bytes = size;
                            match from.checked_add(size) {
                                Some(to) => {
                                    self.to_bytes = to;
                                    let (to_val, _) =
                                        format_exact_bytes_in_unit(self.to_bytes, unit);
                                    self.suppress_sync = true;
                                    self.to_input.update(cx, |input, cx| {
                                        input.set_value(to_val.to_string(), window, cx);
                                    });
                                    self.suppress_sync = false;
                                    self.validate_all_inputs(cx);
                                }
                                None => {
                                    self.error =
                                        Some("From + Size overflows 64-bit byte range.".into());
                                }
                            }
                        }
                        Err(err) => {
                            self.error = Some(format!("From: {err}"));
                        }
                    }
                }
                Err(err) => {
                    self.error = Some(format!("Size: {err}"));
                }
            },
            LastEditedField::To => match parse_exact_byte_input(&to_str, unit) {
                Ok(to) => {
                    // Re-parse `From` as well so invalid text in `From` cannot be masked by a valid `To`.
                    match parse_exact_byte_input(&from_str, unit) {
                        Ok(from) => {
                            self.from_bytes = from;
                            self.to_bytes = to;
                            match to.checked_sub(from) {
                                Some(size) => {
                                    self.size_bytes = size;
                                    let (size_val, _) =
                                        format_exact_bytes_in_unit(self.size_bytes, unit);
                                    self.suppress_sync = true;
                                    self.size_input.update(cx, |input, cx| {
                                        input.set_value(size_val.to_string(), window, cx);
                                    });
                                    self.suppress_sync = false;
                                    self.validate_all_inputs(cx);
                                }
                                None => {
                                    self.error = Some("To offset must be >= From offset.".into());
                                }
                            }
                        }
                        Err(err) => {
                            self.error = Some(format!("From: {err}"));
                        }
                    }
                }
                Err(err) => {
                    self.error = Some(format!("To: {err}"));
                }
            },
        }
        cx.notify();
    }

    fn apply_coarse_start_fraction(
        &mut self,
        fraction: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_size == 0 {
            return;
        }
        let next_from = ByteWindow::slider_fraction_to_offset(fraction, self.file_size);
        let kept_len = self.size_bytes.max(1);
        self.from_bytes = next_from.min(self.file_size.saturating_sub(1));
        self.to_bytes = self.from_bytes.saturating_add(kept_len).min(self.file_size);
        self.size_bytes = self.to_bytes.saturating_sub(self.from_bytes);
        self.sync_inputs_from_bytes(window, cx);
        self.validate_all_inputs(cx);
        cx.notify();
    }

    fn nudge_start_percent(&mut self, delta_pct: i32, window: &mut Window, cx: &mut Context<Self>) {
        let current = ByteWindow::offset_to_slider_fraction(self.from_bytes, self.file_size);
        let next = (current + (delta_pct as f64 / 100.0)).clamp(0.0, 0.99);
        self.apply_coarse_start_fraction(next, window, cx);
    }

    /// Re-parses all three visible input fields in `self.unit` and validates the resulting window
    /// so stale cached bytes can never mask invalid input text in another field.
    fn validate_all_inputs(&mut self, cx: &App) -> Option<ByteWindow> {
        let unit = self.unit;
        let from_str = self.from_input.read(cx).value().to_string();
        let to_str = self.to_input.read(cx).value().to_string();
        let size_str = self.size_input.read(cx).value().to_string();
        let from = match parse_exact_byte_input(&from_str, unit) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(format!("From: {err}"));
                return None;
            }
        };
        let to = match parse_exact_byte_input(&to_str, unit) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(format!("To: {err}"));
                return None;
            }
        };
        let size = match parse_exact_byte_input(&size_str, unit) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(format!("Size: {err}"));
                return None;
            }
        };
        if from.checked_add(size) != Some(to) {
            self.error = Some("From + Size must equal To.".into());
            return None;
        }
        self.from_bytes = from;
        self.to_bytes = to;
        self.size_bytes = size;
        self.validate_window()
    }

    fn validate_window(&mut self) -> Option<ByteWindow> {
        if self.path.is_none() {
            self.error = Some("Choose a file to open a section from.".into());
            return None;
        }
        if self.file_size == 0 {
            self.error = None;
            return Some(ByteWindow { base: 0, len: 0 });
        }
        let Some(window) = ByteWindow::from_range(self.from_bytes, self.to_bytes) else {
            self.error = Some("To offset must be greater than or equal to From offset.".into());
            return None;
        };
        if window.base >= self.file_size {
            self.error = Some(format!(
                "From offset ({}) must be less than file size ({}).",
                self.from_bytes, self.file_size
            ));
            return None;
        }
        if window.len == 0 {
            self.error = Some("Section size must be at least 1 byte.".into());
            return None;
        }
        if window.end().is_none() {
            self.error = Some("Byte range overflows 64-bit integer bounds.".into());
            return None;
        }
        self.error = None;
        Some(window.clamp_to_file(self.file_size))
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(byte_window) = self.validate_all_inputs(cx) else {
            cx.notify();
            return false;
        };
        let Some(path) = self.path.clone() else {
            cx.notify();
            return false;
        };
        let options = SectionOpenOptions {
            open: OpenOptions {
                delimiter: self.delimiter,
                header_mode: self.header_mode,
                header_offset_rows: self.header_offset_rows,
                ..OpenOptions::default()
            },
            encoding: self.encoding,
            parent_index: None,
            quote_free_confirmed: self.quote_free_confirmed,
            ..SectionOpenOptions::default()
        };
        let res = (self.on_open_section)(path, byte_window, options, window, cx);
        match res {
            Ok(()) => {
                self.close_anchor.cancel(window, cx);
                true
            }
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                false
            }
        }
    }
}

pub fn open_section_dialog(
    initial_target: Option<InitialSectionTarget>,
    on_open_section: impl Fn(
        PathBuf,
        ByteWindow,
        SectionOpenOptions,
        &mut Window,
        &mut App,
    ) -> Result<(), String>
    + 'static,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let initial_path = initial_target.as_ref().map(|t| t.path.clone());
    let initial_encoding = initial_target.as_ref().and_then(|t| t.encoding);
    let initial_delimiter = initial_target.as_ref().and_then(|t| t.delimiter);
    let initial_header_mode = initial_target
        .as_ref()
        .map(|t| t.header_mode)
        .unwrap_or(HeaderMode::Auto);
    let initial_header_offset_rows = initial_target.as_ref().map_or(0, |t| t.header_offset_rows);
    let initial_size = initial_path
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    let initial_unit = ByteUnit::default_for_size(initial_size);
    let initial_len = initial_size.min(10 * 1024 * 1024);
    let (init_from, init_to, init_size, display_unit) = {
        let f = initial_unit.factor();
        if f > 1 && !initial_len.is_multiple_of(f) {
            (0u64, initial_len, initial_len, ByteUnit::Bytes)
        } else {
            (
                0u64,
                initial_len / f.max(1),
                initial_len / f.max(1),
                initial_unit,
            )
        }
    };
    let unit_idx = ByteUnit::ALL
        .iter()
        .position(|u| *u == display_unit)
        .unwrap_or(0);
    let unit_items: Vec<UnitChoice> = ByteUnit::ALL
        .into_iter()
        .map(|unit| UnitChoice { unit })
        .collect();
    let unit_select = cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(unit_items),
            Some(IndexPath::new(unit_idx)),
            window,
            cx,
        )
    });
    let encoding_idx = encoding_choice_index(initial_encoding);
    let encoding_items: Vec<EncodingChoice> = ENCODING_CHOICES
        .into_iter()
        .map(|(encoding, label)| EncodingChoice { encoding, label })
        .collect();
    let encoding_select = cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(encoding_items),
            Some(IndexPath::new(encoding_idx)),
            window,
            cx,
        )
    });
    let delimiter_items = delimiter_choices(initial_delimiter);
    let delimiter_idx = delimiter_items
        .iter()
        .position(|choice| choice.delimiter == initial_delimiter)
        .unwrap_or(0);
    let delimiter_select = cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(delimiter_items),
            Some(IndexPath::new(delimiter_idx)),
            window,
            cx,
        )
    });
    let header_idx = header_mode_choice_index(initial_header_mode);
    let header_items: Vec<HeaderModeChoice> = HEADER_MODE_CHOICES
        .into_iter()
        .map(|(mode, label)| HeaderModeChoice { mode, label })
        .collect();
    let header_select = cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(header_items),
            Some(IndexPath::new(header_idx)),
            window,
            cx,
        )
    });
    let from_input = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder("0");
        s.set_value(init_from.to_string(), window, cx);
        s
    });
    let to_input = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder("End offset");
        s.set_value(init_to.to_string(), window, cx);
        s
    });
    let size_input = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder("Section size");
        s.set_value(init_size.to_string(), window, cx);
        s
    });

    let close_anchor = DialogAnchor::new(cx);
    let state_anchor = close_anchor.clone();
    let state = cx.new(|cx| {
        let subs = vec![
            cx.subscribe_in(
                &unit_select,
                window,
                |this: &mut OpenSectionDialogState,
                 sel,
                 _: &SelectEvent<SearchableVec<UnitChoice>>,
                 window,
                 cx| {
                    if let Some(&unit) = sel.read(cx).selected_value() {
                        this.unit = unit;
                        this.sync_inputs_from_bytes(window, cx);
                        this.validate_window();
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &encoding_select,
                window,
                |this: &mut OpenSectionDialogState,
                 sel,
                 _: &SelectEvent<SearchableVec<EncodingChoice>>,
                 _window,
                 cx| {
                    if let Some(&encoding) = sel.read(cx).selected_value() {
                        this.encoding = encoding;
                        this.encoding_inherited = false;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &delimiter_select,
                window,
                |this: &mut OpenSectionDialogState,
                 sel,
                 _: &SelectEvent<SearchableVec<DelimiterChoice>>,
                 _window,
                 cx| {
                    if let Some(&delimiter) = sel.read(cx).selected_value() {
                        this.delimiter = delimiter;
                        this.delimiter_inherited = false;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &header_select,
                window,
                |this: &mut OpenSectionDialogState,
                 sel,
                 _: &SelectEvent<SearchableVec<HeaderModeChoice>>,
                 _window,
                 cx| {
                    if let Some(&mode) = sel.read(cx).selected_value() {
                        this.header_mode = mode;
                        this.header_mode_inherited = false;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &from_input,
                window,
                |this: &mut OpenSectionDialogState, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.handle_field_change(LastEditedField::From, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &to_input,
                window,
                |this: &mut OpenSectionDialogState, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.handle_field_change(LastEditedField::To, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &size_input,
                window,
                |this: &mut OpenSectionDialogState, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.handle_field_change(LastEditedField::Size, window, cx);
                    }
                },
            ),
        ];
        OpenSectionDialogState {
            on_open_section: Box::new(on_open_section),
            close_anchor: state_anchor,
            path: initial_path,
            file_size: initial_size,
            unit: display_unit,
            unit_select: unit_select.clone(),
            encoding: initial_encoding,
            encoding_inherited: initial_encoding.is_some(),
            encoding_select: encoding_select.clone(),
            delimiter: initial_delimiter,
            delimiter_inherited: initial_delimiter.is_some(),
            delimiter_select: delimiter_select.clone(),
            header_mode: initial_header_mode,
            header_mode_inherited: initial_header_mode != HeaderMode::Auto,
            header_offset_rows: initial_header_offset_rows,
            header_select: header_select.clone(),
            from_input: from_input.clone(),
            to_input: to_input.clone(),
            size_input: size_input.clone(),
            from_bytes: 0,
            to_bytes: initial_len,
            size_bytes: initial_len,
            quote_free_confirmed: false,
            suppress_sync: false,
            error: None,
            _subs: subs,
        }
    });

    let on_closed = Rc::new(on_closed);
    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed_cb = on_closed.clone();
        let state_body = state.clone();
        let state_ok = state.clone();
        let anchor_el = close_anchor.clone();
        let anchor_cancel = close_anchor.clone();
        let can_open = {
            let st = state.read(cx);
            st.path.is_some() && st.error.is_none()
        };

        dialog
            .title("Open Section…")
            .w(px(560.))
            .overlay_closable(false)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let st = state_body.read(cx);
                let path_display = st
                    .path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "No file selected".into());
                let size_summary = if st.path.is_some() {
                    let preamble = match st.header_offset_rows {
                        0 => String::new(),
                        1 => " · 1 preamble row from the open tab".to_owned(),
                        n => format!(" · {n} preamble rows from the open tab"),
                    };
                    format!(
                        "File size: {} ({} bytes){preamble}",
                        format_bytes(st.file_size),
                        st.file_size
                    )
                } else {
                    "Choose a delimited file to inspect a bounded byte range.".into()
                };
                let start_pct =
                    (ByteWindow::offset_to_slider_fraction(st.from_bytes, st.file_size) * 100.0)
                        .round() as u32;
                let range_summary = format!(
                    "Requested range: [{}, {}) · {} ({} bytes)",
                    st.from_bytes,
                    st.to_bytes,
                    format_bytes(st.size_bytes),
                    st.size_bytes
                );
                let unit_label = st.unit.label();
                let quote_free = st.quote_free_confirmed;
                let error_text = st.error.clone();
                let unit_select = st.unit_select.clone();
                let encoding_select = st.encoding_select.clone();
                let delimiter_select = st.delimiter_select.clone();
                let header_select = st.header_select.clone();
                let from_input = st.from_input.clone();
                let to_input = st.to_input.clone();
                let size_input = st.size_input.clone();
                let has_file = st.path.is_some();

                let st_browse = state_body.clone();
                let st_dec = state_body.clone();
                let st_inc = state_body.clone();
                let st_p0 = state_body.clone();
                let st_p25 = state_body.clone();
                let st_p50 = state_body.clone();
                let st_p75 = state_body.clone();
                let st_qf = state_body.clone();

                content.child(
                    div()
                        .id("open-section-dialog")
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .truncate()
                                        .child(path_display),
                                )
                                .child(
                                    Button::new("section-browse-file")
                                        .label("Browse…")
                                        .small()
                                        .on_click(move |_, window, cx| {
                                            let st_pick = st_browse.clone();
                                            let paths = cx.prompt_for_paths(PathPromptOptions {
                                                files: true,
                                                directories: false,
                                                multiple: false,
                                                prompt: Some("Choose file for Open Section".into()),
                                            });
                                            window
                                                .spawn(cx, async move |cx| {
                                                    if let Ok(Ok(Some(list))) = paths.await
                                                        && let Some(path) = list.into_iter().next()
                                                    {
                                                        let _ = cx.update(|window, cx| {
                                                            st_pick.update(cx, |s, cx| {
                                                                s.set_path(path, window, cx);
                                                            });
                                                        });
                                                    }
                                                })
                                                .detach();
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child(size_summary),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(64.))
                                        .text_size(px(12.))
                                        .child("Unit"),
                                )
                                .child(
                                    div().w(px(130.)).child(
                                        Select::new(&unit_select)
                                            .id("section-unit-select")
                                            .small()
                                            .accessibility_label("Byte unit"),
                                    ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Exact 64-bit integer arithmetic (safe above 2^53 & 20 TiB)"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().text_size(px(12.)).child("Encoding"))
                                        .child(
                                            Select::new(&encoding_select)
                                                .id("section-encoding-select")
                                                .small()
                                                .accessibility_label("Character encoding"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().text_size(px(12.)).child("Delimiter"))
                                        .child(
                                            Select::new(&delimiter_select)
                                                .id("section-delimiter-select")
                                                .small()
                                                .accessibility_label("Field delimiter"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().text_size(px(12.)).child("Header"))
                                        .child(
                                            Select::new(&header_select)
                                                .id("section-header-select")
                                                .small()
                                                .accessibility_label("Header row mode"),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .child(format!("From ({unit_label})")),
                                        )
                                        .child(
                                            Input::new(&from_input)
                                                .aria_label("Section start offset")
                                                .small()
                                                .disabled(!has_file),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .child(format!("To ({unit_label})")),
                                        )
                                        .child(
                                            Input::new(&to_input)
                                                .aria_label("Section end offset")
                                                .small()
                                                .disabled(!has_file),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .child(format!("Size ({unit_label})")),
                                        )
                                        .child(
                                            Input::new(&size_input)
                                                .aria_label("Section size")
                                                .small()
                                                .disabled(!has_file),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("Coarse position: {start_pct}%")),
                                )
                                .child(div().flex_1())
                                .child(
                                    Button::new("section-pos-dec")
                                        .label("-1%")
                                        .accessibility_label("Decrease section start by 1 percent")
                                        .ghost()
                                        .xsmall()
                                        .disabled(!has_file)
                                        .on_click(move |_, window, cx| {
                                            st_dec.update(cx, |s, cx| {
                                                s.nudge_start_percent(-1, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("section-pos-inc")
                                        .label("+1%")
                                        .accessibility_label("Increase section start by 1 percent")
                                        .ghost()
                                        .xsmall()
                                        .disabled(!has_file)
                                        .on_click(move |_, window, cx| {
                                            st_inc.update(cx, |s, cx| {
                                                s.nudge_start_percent(1, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("section-pos-0")
                                        .label("0%")
                                        .ghost()
                                        .xsmall()
                                        .disabled(!has_file)
                                        .on_click(move |_, window, cx| {
                                            st_p0.update(cx, |s, cx| {
                                                s.apply_coarse_start_fraction(0.0, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("section-pos-25")
                                        .label("25%")
                                        .ghost()
                                        .xsmall()
                                        .disabled(!has_file)
                                        .on_click(move |_, window, cx| {
                                            st_p25.update(cx, |s, cx| {
                                                s.apply_coarse_start_fraction(0.25, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("section-pos-50")
                                        .label("50%")
                                        .ghost()
                                        .xsmall()
                                        .disabled(!has_file)
                                        .on_click(move |_, window, cx| {
                                            st_p50.update(cx, |s, cx| {
                                                s.apply_coarse_start_fraction(0.50, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("section-pos-75")
                                        .label("75%")
                                        .ghost()
                                        .xsmall()
                                        .disabled(!has_file)
                                        .on_click(move |_, window, cx| {
                                            st_p75.update(cx, |s, cx| {
                                                s.apply_coarse_start_fraction(0.75, window, cx);
                                            });
                                        }),
                                ),
                        )
                        .child(
                            Checkbox::new("section-quote-free")
                                .label("No quoted fields (quote = None)")
                                .checked(quote_free)
                                .disabled(!has_file)
                                .on_click(move |checked, _, cx| {
                                    st_qf.update(cx, |s, cx| {
                                        s.quote_free_confirmed = *checked;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(cx.theme().muted_foreground)
                                .child(if quote_free {
                                    "Boundaries snap outward on encoding-aligned line endings as Verified (global row unknown until Verify Boundary runs)."
                                } else {
                                    "Leaves quote parsing enabled. Uses validated checkpoints if available, or opens immediately with bounded 1 MiB Speculative alignment."
                                }),
                        )
                        .child(
                            div()
                                .id("section-range-preview")
                                .role(Role::Status)
                                .text_size(px(12.))
                                .child(range_summary),
                        )
                        .when_some(error_text, |el, err| {
                            el.child(
                                div()
                                    .id("section-dialog-error")
                                    .role(Role::Alert)
                                    .text_size(px(12.))
                                    .text_color(cx.theme().danger)
                                    .child(err),
                            )
                        }),
                )
            })
            .footer(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(anchor_el.element())
                    .child(
                        Button::new("section-cancel")
                            .label("Cancel")
                            .on_click(move |_, window, cx| {
                                anchor_cancel.cancel(window, cx);
                            }),
                    )
                    .child(
                        Button::new("section-open-confirm")
                            .label("Open Section")
                            .primary()
                            .disabled(!can_open)
                            .on_click(move |_, window, cx| {
                                state_ok.update(cx, |s, cx| {
                                    s.submit(window, cx);
                                });
                            }),
                    ),
            )
            .on_close(move |_, window, cx| {
                on_closed_cb(window, cx);
            })
    });
}
