use std::path::{Component, Path, PathBuf};

use gpui_kit::component::{
    ActiveTheme, Disableable, IndexPath, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputState},
    select::{Select, SelectState},
};
use gpui_kit::{prelude::*, *};
use quarry_core::SplitFileHeaders;
use quarry_workbench::split_file::SplitBy;

use crate::operations::{DialogAnchor, DialogTarget};
use crate::workbench::DocumentSnapshot;

const HEADER_CHOICES: [(&str, SplitFileHeaders); 3] = [
    ("Every file", SplitFileHeaders::EveryFile),
    ("First file only", SplitFileHeaders::FirstFileOnly),
    ("No headers", SplitFileHeaders::NoHeaders),
];

struct SplitDialog {
    target: DialogTarget,
    parent: PathBuf,
    suggested: std::ffi::OsString,
    folder_name: Entity<InputState>,
    rows: Entity<InputState>,
    headers: Entity<SelectState<Vec<&'static str>>>,
    has_header_band: bool,
    footer: Entity<InputState>,
    bookmarks: bool,
    scope: String,
    error: Option<String>,
    anchor: DialogAnchor,
    _observer: Subscription,
}

pub fn open(
    target: DialogTarget,
    info: DocumentSnapshot,
    closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(doc) = target.controller.read(cx).active_document(target.window_id) else {
        return;
    };
    let destination = doc.suggested_split_folder();
    let has_header_band = doc.data_start > 0 || info.has_header;
    let suggested = destination.file_name().unwrap_or_default().to_owned();
    let section = info.section.is_some();
    let mut scope = format!(
        "Split all data rows in {}{}.",
        if section { "this section of " } else { "" },
        info.filename
    );
    if info.filter_active {
        scope.push_str(" Rows hidden by the filter are included.");
    }
    if doc.data_start > u64::from(info.has_header) {
        scope.push_str(" The Headers setting also applies to the frozen preamble.");
    }
    let anchor = DialogAnchor::new(cx);
    let body = cx.new(|cx| {
        let observer = cx.observe(&target.controller, |_, _, cx| cx.notify());
        SplitDialog {
            parent: destination.parent().unwrap_or(Path::new(".")).to_owned(),
            folder_name: cx.new(|cx| {
                InputState::new(window, cx).default_value(suggested.to_string_lossy().into_owned())
            }),
            suggested,
            target,
            scope,
            error: None,
            anchor,
            _observer: observer,
            rows: cx.new(|cx| InputState::new(window, cx).default_value("1000")),
            has_header_band,
            headers: cx.new(|cx| {
                SelectState::new(
                    HEADER_CHOICES
                        .iter()
                        .map(|(label, _)| *label)
                        .collect::<Vec<_>>(),
                    Some(IndexPath::new(if has_header_band { 0 } else { 2 })),
                    window,
                    cx,
                )
            }),
            footer: cx.new(|cx| InputState::new(window, cx).placeholder("Optional footer record")),
            bookmarks: false,
        }
    });
    let closed = std::rc::Rc::new(closed);
    window.open_dialog(cx, move |dialog, _, _| {
        let view = body.clone();
        let closed = closed.clone();
        dialog
            .title("Split File")
            .w(px(550.))
            .overlay_closable(false)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, _| content.child(view.clone()))
            .on_ok(|_, _, _| false)
            .on_close(move |_, window, cx| closed(window, cx))
    });
}

impl SplitDialog {
    fn destination(&self, cx: &App) -> Result<PathBuf, String> {
        let value = self.folder_name.read(cx).value();
        let value: &str = value.as_ref();
        let name = if value == self.suggested.to_string_lossy() {
            self.suggested.as_os_str()
        } else {
            std::ffi::OsStr::new(value)
        };
        if !matches!(Path::new(name).components().next(), Some(Component::Normal(leaf)) if leaf == name)
        {
            return Err("Enter a single folder name.".into());
        }
        Ok(self.parent.join(name))
    }

    fn check(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        self.destination(cx)?;
        let mode = if self.bookmarks {
            SplitBy::Bookmarks
        } else {
            let rows = self
                .rows
                .read(cx)
                .value()
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or("Enter a positive number of data rows per part.")?;
            SplitBy::Rows(rows)
        };
        let headers = self
            .headers
            .read(cx)
            .selected_index(cx)
            .and_then(|index| HEADER_CHOICES.get(index.row))
            .ok_or("Choose which files should include headers.")?
            .1;
        let footer = self.footer.read(cx).value().to_string();
        self.target.controller.update(cx, |c, cx| {
            c.split_check(
                self.target.window_id,
                self.target.doc_id,
                mode,
                headers,
                (!footer.is_empty()).then_some(footer),
                cx,
            )
        })
    }

    fn write(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let dest = self.destination(cx)?;
        self.target.controller.update(cx, |c, cx| {
            c.split_write(self.target.window_id, self.target.doc_id, dest, cx)
        })
    }
}

impl Render for SplitDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.target.controller.read(cx);
        let wf = c.split();
        let ready = wf.plan().is_some();
        let busy = wf.busy();
        let finished = wf.finished;
        let locked = busy || ready || finished;
        let message = self.error.clone().or_else(|| wf.message.clone());
        let error = self.error.is_some() || wf.error;
        let summary = wf.plan().map(|p| {
            format!(
                "{} data rows · {} parts · {} bytes required\n{} to {}",
                p.data_rows,
                p.part_count,
                p.output_bytes,
                p.part_name(1),
                p.part_name(p.part_count)
            )
        });
        let progress = wf.progress_text();
        let cancel = wf.cancellable();
        let bookmark_reason = c
            .active_document(self.target.window_id)
            .and_then(|d| d.split_at_bookmarks_disabled_reason());
        let parent_label = self.parent.display().to_string();
        let anchor = self.anchor.clone();

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().child(self.scope.clone()))
            .child(
                Checkbox::new("split-at-bookmarks")
                    .label("Split at bookmarks")
                    .checked(self.bookmarks)
                    .disabled(locked || bookmark_reason.is_some())
                    .on_click(cx.listener(|s, value, _, cx| {
                        s.bookmarks = *value;
                        s.error = None;
                        cx.notify();
                    })),
            )
            .when(!locked, |el| {
                el.when_some(bookmark_reason, |el, s| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(s),
                    )
                })
            })
            .when(!self.bookmarks, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(125.)).child("Rows per part"))
                        .child(
                            div().flex_1().child(
                                Input::new(&self.rows)
                                    .small()
                                    .disabled(locked)
                                    .aria_label("Rows per part"),
                            ),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(125.)).child("Headers"))
                    .child(
                        div().flex_1().child(
                            Select::new(&self.headers)
                                .id("split-headers")
                                .small()
                                .accessibility_label("Headers")
                                .disabled(locked || !self.has_header_band),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(125.)).child("Footer"))
                    .child(
                        div().flex_1().child(
                            Input::new(&self.footer)
                                .small()
                                .disabled(locked)
                                .aria_label("Footer"),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(125.)).child("New folder name"))
                    .child(
                        div().flex_1().child(
                            Input::new(&self.folder_name)
                                .small()
                                .disabled(locked)
                                .aria_label("New folder name"),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("split-choose-location")
                            .label("Choose Location…")
                            .small()
                            .disabled(locked)
                            .on_click(cx.listener(|_, _, _, cx| {
                                let selection = cx.prompt_for_paths(PathPromptOptions {
                                    files: false,
                                    directories: true,
                                    multiple: false,
                                    prompt: Some("Choose parent folder".into()),
                                });
                                cx.spawn(async move |weak, cx| {
                                    if let Ok(Ok(Some(paths))) = selection.await
                                        && let Some(path) = paths.into_iter().next()
                                    {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.parent = path;
                                            this.error = None;
                                            cx.notify();
                                        });
                                    }
                                })
                                .detach();
                            })),
                    )
                    .child(div().text_sm().flex_1().child(parent_label)),
            )
            .when_some(summary, |el, s| {
                el.child(
                    div()
                        .id("split-preview")
                        .role(Role::Status)
                        .text_sm()
                        .child(s),
                )
            })
            .when_some(progress, |el, s| {
                el.child(div().id("split-progress").text_sm().child(s))
            })
            .when_some(message, |el, s| {
                el.child(
                    div()
                        .id("split-message")
                        .role(if error { Role::Alert } else { Role::Status })
                        .when(error, |el| el.text_color(cx.theme().danger))
                        .text_sm()
                        .child(s),
                )
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(self.anchor.element())
                    .child(
                        Button::new("split-close")
                            .label("Close")
                            .small()
                            .on_click(move |_, window, cx| anchor.cancel(window, cx)),
                    )
                    .when(cancel, |el| {
                        el.child(
                            Button::new("split-cancel")
                                .label("Cancel Job")
                                .small()
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.target.controller.update(cx, |c, cx| c.split_cancel(cx));
                                })),
                        )
                    })
                    .when(ready || finished, |el| {
                        el.child(
                            Button::new("split-reset")
                                .label("Change Settings")
                                .small()
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.error = None;
                                    s.target.controller.update(cx, |c, cx| c.split_reset(cx));
                                })),
                        )
                    })
                    .when(!locked, |el| {
                        el.child(
                            Button::new("split-check")
                                .label("Check Split")
                                .primary()
                                .small()
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.error = s.check(cx).err();
                                    cx.notify();
                                })),
                        )
                    })
                    .when(ready, |el| {
                        el.child(
                            Button::new("split-write")
                                .label("Split")
                                .primary()
                                .small()
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.error = s.write(cx).err();
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }
}
