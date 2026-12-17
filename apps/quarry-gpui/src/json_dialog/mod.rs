//! One dialog for the first-row preview, field mapping, format controls and
//! checked export. All file reads and the whole-document checks run off-thread.
mod controls;
mod example;
mod preset;
mod preview;
mod render;
mod suggest;
use example::ExampleReview;
use preset::PresetReview;
use suggest::TypeReview;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme, Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    select::{SearchableVec, Select, SelectEvent},
};
use gpui_kit::{prelude::*, *};
use quarry_core::json_export::{
    Control, Empty, Format, KeyStyle, Kind, Mapping, Missing, Problems, Report, Sample, Shape,
};
use quarry_workbench::json_export::{
    Action as Operation, Done, Input as Snapshot, PresetSource, Request, Scope,
};
use quarry_workbench::{format_bytes, group_digits};

use crate::operations::{Choice, ChoiceState, DialogAnchor, DialogTarget, make_select};
use controls::{Editors, FieldRow};

const SAMPLES: [u64; 5] = [1, 3, 10, 25, 100];
const PAGE_SIZE: usize = 10;

fn row_label(n: u64) -> String {
    format!(
        "{} {}",
        group_digits(n),
        if n == 1 { "row" } else { "rows" }
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Output,
    Fields,
    Values,
    Example,
}

enum Review {
    Types(TypeReview),
    Example(Box<ExampleReview>),
    Preset(Box<PresetReview>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Preview,
    Types,
    Schema,
    Command,
    Issues,
}

struct JsonDialog {
    target: DialogTarget,
    input: Arc<Snapshot>,
    scope: usize,
    mapping: Mapping,
    mapping_valid: bool,
    // Changing scope and coming back restores edits to that scope.
    previous: Vec<Option<Mapping>>,
    page: Page,
    pane: Pane,
    // Small windows devote the available height to one side at a time.
    show_preview: bool,
    snippet: Option<Result<String, String>>,
    snippet_generation: u64,
    isolated: Option<usize>,
    issues: Option<Problems>,
    review: Option<Review>,
    field_page: usize,
    field_matches: Vec<usize>,
    editors: Editors,
    fields: Vec<FieldRow>,
    rows: u64,
    preview: Option<Result<Sample, String>>,
    preview_control: Control,
    checked: Option<Report>,
    notice: Option<Result<String, String>>,
    preset: Option<PresetSource>,
    clipboard: Option<(u64, Option<crate::ClipboardFingerprint>)>,
    picking: bool,
    anchor: DialogAnchor,
    _observer: Subscription,
}

impl Drop for JsonDialog {
    fn drop(&mut self) {
        self.preview_control.cancel();
    }
}

pub fn open(
    target: DialogTarget,
    input: Arc<Snapshot>,
    scope: usize,
    closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let anchor = DialogAnchor::new(cx);
    let body = cx.new(|cx| {
        let observer = cx.observe_in(
            &target.controller,
            window,
            |this: &mut JsonDialog, _, window, cx| this.poll(window, cx),
        );
        let mapping = input.default_mapping(scope);
        let editors = Editors::new(&input, scope, &mapping, SAMPLES[1], window, cx);
        let mut this = JsonDialog {
            previous: vec![None; input.scopes.len()],
            input,
            target,
            scope,
            mapping,
            mapping_valid: false,
            page: Page::Output,
            pane: Pane::Preview,
            show_preview: false,
            snippet: None,
            snippet_generation: 0,
            isolated: None,
            issues: None,
            review: None,
            field_page: 0,
            field_matches: Vec::new(),
            editors,
            fields: vec![],
            rows: SAMPLES[1],
            preview: None,
            preview_control: Control::default(),
            checked: None,
            notice: None,
            preset: None,
            clipboard: None,
            picking: false,
            anchor,
            _observer: observer,
        };
        this.schedule_preview(false, cx);
        this
    });
    let closed = std::rc::Rc::new(closed);
    // The in-window File menu restores its action target on dismissal,
    // after open_dialog focuses its content. Claim focus after that restore.
    #[cfg(target_os = "linux")]
    let initial_focus = body.read(cx).anchor.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        let view = body.clone();
        let cancel = body.clone();
        let closed = closed.clone();
        let width = (window.viewport_size().width - px(40.)).min(px(1080.));
        dialog
            .title("Export to JSON")
            .w(width)
            .overlay_closable(false)
            .keyboard(true)
            .close_button(!body.read(cx).locked(cx))
            .content(move |content, _, _| content.child(view.clone()))
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, _, cx| {
                let dialog = cancel.read(cx);
                if dialog.locked(cx) {
                    dialog.target.controller.read(cx).json().cancel();
                    false
                } else {
                    true
                }
            })
            .on_close(move |_, window, cx| closed(window, cx))
    });
    #[cfg(target_os = "linux")]
    window.defer(cx, move |window, cx| initial_focus.focus(window, cx));
}

impl JsonDialog {
    fn locked(&self, cx: &App) -> bool {
        self.picking || self.target.controller.read(cx).json().busy()
    }

    fn count(&self) -> u64 {
        self.input.scopes[self.scope].source.row_count()
    }

    fn schedule_preview(&mut self, delay: bool, cx: &mut Context<Self>) {
        // Cache the structural check on edits, before the debounced row sample.
        // Recompiling a wide mapping on every render would stall scrolling.
        if self.review.is_none() {
            self.mapping_valid = self.mapping.validate(self.input.headers.len()).is_ok();
        }
        self.update_snippet(delay, cx);
        self.preview_control.cancel();
        self.preview_control = Control::default();
        self.preview = None;
        let control = self.preview_control.clone();
        let rows = self.rows;
        cx.spawn(async move |weak, cx| {
            if delay {
                cx.background_executor()
                    .timer(Duration::from_millis(110))
                    .await;
            }
            if control.is_cancelled() {
                return;
            }
            let Ok((input, scope, mapping, example)) = weak.update(cx, |s, _| {
                let mut mapping = match &s.review {
                    Some(Review::Preset(review)) => review.profile.mapping.clone(),
                    _ => s.mapping.clone(),
                };
                let example = match &s.review {
                    Some(Review::Types(review)) => {
                        review.apply(&mut mapping);
                        None
                    }
                    Some(Review::Example(review)) => Some(Arc::clone(&review.example)),
                    Some(Review::Preset(_)) | None => None,
                };
                (s.input.clone(), s.scope, mapping, example)
            }) else {
                return;
            };
            let stop = control.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mapping = if let Some(mut example) = example {
                        // A proposal may be partially matched. Filter only this
                        // preview, keeping the review and Apply validation intact.
                        if example.fields.iter().any(|f| f.column.is_none())
                            && example.fields.iter().any(|f| f.column.is_some())
                        {
                            Arc::make_mut(&mut example)
                                .fields
                                .retain(|f| f.column.is_some());
                        }
                        example.apply(&mapping, input.headers.len())?
                    } else {
                        mapping
                    };
                    input.preview(scope, &mapping, rows, &stop)
                })
                .await;
            let _ = weak.update(cx, |s, cx| {
                if control.is_cancelled() {
                    return;
                }
                if let Ok(sample) = &result
                    && rows >= s.count()
                    && s.review.is_none()
                {
                    s.checked = Some(Report {
                        rows: s.count(),
                        bytes: sample.text.len() as u64,
                    });
                }
                s.preview = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        self.pane = pane;
        self.update_snippet(false, cx);
        cx.notify();
    }

    // Keep schema compilation off the UI thread for files with thousands of columns.
    fn update_snippet(&mut self, delay: bool, cx: &mut Context<Self>) {
        self.snippet = None;
        self.snippet_generation = self.snippet_generation.wrapping_add(1);
        let generation = self.snippet_generation;
        let pane = self.pane;
        if !matches!(pane, Pane::Command | Pane::Types | Pane::Schema) {
            return;
        }
        cx.spawn(async move |weak, cx| {
            if delay {
                cx.background_executor()
                    .timer(Duration::from_millis(110))
                    .await;
            }
            let Ok(Some((input, scope, mapping, preset))) = weak.update(cx, |s, _| {
                (s.snippet_generation == generation).then(|| {
                    (
                        s.input.clone(),
                        s.scope,
                        s.mapping.clone(),
                        s.preset.clone(),
                    )
                })
            }) else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    if pane == Pane::Types {
                        mapping.typescript(input.headers.len())
                    } else if pane == Pane::Schema {
                        mapping.json_schema(input.headers.len())
                    } else {
                        input.command(scope, &mapping, preset.as_ref())
                    }
                })
                .await;
            let _ = weak.update(cx, |s, cx| {
                if s.snippet_generation == generation {
                    s.snippet = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.checked = None;
        self.issues = None;
        if self.pane == Pane::Issues {
            self.pane = Pane::Preview;
        }
        self.notice = None;
        self.preset = None;
        self.schedule_preview(true, cx);
    }

    fn switch_scope(&mut self, scope: usize, window: &mut Window, cx: &mut Context<Self>) {
        if scope == self.scope {
            return;
        }
        // Keep the same field rules when only the row selection changes.
        // A different set or order of columns gets its own remembered mapping.
        if self.input.scopes[self.scope].columns == self.input.scopes[scope].columns {
            self.scope = scope;
            self.checked = None;
            self.notice = None;
            self.rebuild(window, cx);
            self.schedule_preview(false, cx);
            return;
        }
        let mapping = self
            .input
            .scopes
            .iter()
            .enumerate()
            .find_map(|(i, s)| {
                (s.columns == self.input.scopes[scope].columns)
                    .then(|| self.previous[i].take())
                    .flatten()
            })
            .unwrap_or_else(|| self.input.default_mapping(scope));
        self.previous[self.scope] = Some(std::mem::replace(&mut self.mapping, mapping));
        self.scope = scope;
        self.rebuild(window, cx);
        self.changed(cx);
    }

    fn rebuild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.anchor.focus(window, cx);
        self.editors = Editors::new(
            &self.input,
            self.scope,
            &self.mapping,
            self.rows,
            window,
            cx,
        );
        self.field_page = 0;
        self.isolated = None;
        self.issues = None;
        self.pane = Pane::Preview;
        self.fields.clear();
        self.field_matches.clear();
        if self.page == Page::Fields {
            self.refresh_fields(window, cx);
        }
    }

    fn can_export(&self) -> bool {
        self.mapping_valid && self.issues.is_none()
    }

    fn start(&mut self, action: Operation, cx: &mut Context<Self>) {
        if self.locked(cx)
            || (matches!(action, Operation::Copy | Operation::Write(..)) && !self.can_export())
        {
            return;
        }
        self.notice = None;
        if matches!(action, Operation::Copy) {
            self.clipboard = Some((
                crate::bump_clipboard_generation(cx),
                crate::clipboard_fingerprint(cx),
            ));
        }
        let request = Request {
            input: self.input.clone(),
            scope: self.scope,
            mapping: self.mapping.clone(),
            action,
        };
        let result = self.target.controller.update(cx, |c, cx| {
            c.json_start(self.target.window_id, self.target.doc_id, request, cx)
        });
        if let Err(err) = result {
            self.notice = Some(Err(err));
            self.clipboard = None;
        }
        cx.notify();
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self
            .target
            .controller
            .update(cx, |c, _| c.json_result(self.target.window_id));
        if let Some(result) = result {
            self.notice = Some(match result {
                Err(e) => Err(e),
                Ok(Done::Matched(example)) => {
                    let review = ExampleReview::new(example, self, window, cx);
                    self.pane = Pane::Preview;
                    self.anchor.focus(window, cx);
                    self.review = Some(Review::Example(Box::new(review)));
                    self.schedule_preview(false, cx);
                    Ok("Review matches before applying. Only the chosen CSV fields will be included.".into())
                }
                Ok(Done::Suggested(suggestions)) => {
                    let rows = row_label(suggestions.rows);
                    if suggestions.fields.is_empty() {
                        Ok(format!(
                            "No consistent types to suggest from {rows}. Text fields are unchanged."
                        ))
                    } else {
                        self.pane = Pane::Preview;
                        self.anchor.focus(window, cx);
                        self.review = Some(Review::Types(TypeReview::new(suggestions)));
                        self.schedule_preview(false, cx);
                        Ok(format!(
                            "Previewing suggestions from {rows}. Apply your choices or go back."
                        ))
                    }
                }
                Ok(Done::Invalid(issues)) => {
                    self.checked = None;
                    self.show_preview = true;
                    self.select_pane(Pane::Issues, cx);
                    let message = format!(
                        "{} invalid {} across {} {}. Edit a field and check again.",
                        group_digits(issues.cells),
                        if issues.cells == 1 { "cell" } else { "cells" },
                        group_digits(issues.columns as u64),
                        if issues.columns == 1 {
                            "column"
                        } else {
                            "columns"
                        }
                    );
                    self.issues = Some(issues);
                    Err(message)
                }
                Ok(Done::Checked(report)) => {
                    self.issues = None;
                    if self.pane == Pane::Issues {
                        self.pane = Pane::Preview;
                    }
                    self.checked = Some(report);
                    Ok(format!(
                        "{} validated · {} bytes",
                        row_label(report.rows),
                        group_digits(report.bytes)
                    ))
                }
                Ok(Done::Written(path, report)) => {
                    self.checked = Some(report);
                    Ok(format!(
                        "Exported {} · {} bytes to {}",
                        row_label(report.rows),
                        group_digits(report.bytes),
                        path.display()
                    ))
                }
                Ok(Done::Copied(text)) => {
                    if self.clipboard.take()
                        == Some((
                            crate::current_clipboard_generation(cx),
                            crate::clipboard_fingerprint(cx),
                        ))
                    {
                        let len = text.len() as u64;
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        self.checked = Some(Report {
                            rows: self.count(),
                            bytes: len,
                        });
                        Ok(format!(
                            "Copied {} · {} bytes",
                            row_label(self.count()),
                            group_digits(len)
                        ))
                    } else {
                        Err("Clipboard changed during conversion. Copy again to replace it.".into())
                    }
                }
                Ok(Done::Loaded(path, profile)) if profile.changes.is_empty() => {
                    let name = filename(&path);
                    self.accept_preset(path, profile, window, cx);
                    Ok(format!("Loaded {name}"))
                }
                Ok(Done::Loaded(path, profile)) => {
                    self.show_preview = false;
                    self.pane = Pane::Preview;
                    self.anchor.focus(window, cx);
                    self.review = Some(Review::Preset(Box::new(PresetReview::new(path, profile))));
                    self.schedule_preview(false, cx);
                    Ok("Headers changed. Review this preview before using the preset.".into())
                }
                Ok(Done::Saved(path)) => {
                    self.preset = Some(PresetSource {
                        path: path.clone(),
                        match_headers: false,
                    });
                    self.update_snippet(false, cx);
                    Ok(format!("Saved preset {}", filename(&path)))
                }
            });
            self.clipboard = None;
        }
        cx.notify();
    }

    fn pick_new(&mut self, preset: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked(cx) || (!preset && !self.can_export()) {
            return;
        }
        let suggested = self.input.suggested_path(self.mapping.format, preset);
        let directory = suggested.parent().unwrap_or(Path::new("."));
        let picker = cx.prompt_for_new_path(directory, Some(&filename(&suggested)));
        self.picking = true;
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let selection = picker.await;
            let _ = weak.update_in(cx, |s, window, cx| {
                s.picking = false;
                s.anchor.focus(window, cx);
                match selection {
                    Ok(Ok(Some(path))) => {
                        let action = if preset {
                            Operation::SavePreset(path)
                        } else {
                            Operation::Write(path, s.checked.map(|r| r.bytes))
                        };
                        s.start(action, cx);
                    }
                    Ok(Err(err)) => s.notice = Some(Err(err.to_string())),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load(&mut self, example: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked(cx) {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if example {
                    "Match JSON example"
                } else {
                    "Load JSON preset"
                }
                .into(),
            ),
        });
        self.picking = true;
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let selection = picker.await;
            let _ = weak.update_in(cx, |s, window, cx| {
                s.picking = false;
                s.anchor.focus(window, cx);
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            let action = if example {
                                Operation::Match(
                                    quarry_workbench::json_export::ExampleSource::File(path),
                                )
                            } else {
                                Operation::LoadPreset(path)
                            };
                            s.start(action, cx);
                        }
                    }
                    Ok(Err(err)) => s.notice = Some(Err(err.to_string())),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_text(&mut self, text: String, message: &str, cx: &mut Context<Self>) {
        crate::bump_clipboard_generation(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notice = Some(Ok(message.into()));
        cx.notify();
    }
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
