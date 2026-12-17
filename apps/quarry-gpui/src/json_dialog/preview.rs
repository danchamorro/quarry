use super::render::{column, detail, frame, label, row, tab};
use super::*;
use quarry_workbench::{CellFormat, Palette, inspector_token_color, tokenize_line};
impl JsonDialog {
    fn preview_code(
        &self,
        text: &str,
        links: &[quarry_core::json_export::SourceLink],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut offset = 0;
        let theme = self.target.controller.read(cx).resolved_theme();
        let p = theme.palette;
        let mut lines = Vec::new();
        let mut limited = false;
        let mut shown = 0;
        for (i, source) in text.lines().enumerate() {
            if i >= 320 || shown >= 48 * 1024 {
                limited = true;
                break;
            }
            let syntax = if self.pane == Pane::Command {
                CellFormat::PlainText
            } else {
                CellFormat::Json
            };
            let tokens = tokenize_line(source, syntax, false, 4096);
            shown += tokens.text.len();
            limited |= tokens.truncated_bytes > 0;
            let highlights = tokens.spans.into_iter().map(|span| {
                let color = inspector_token_color(span.kind, theme.appearance, &p);
                (
                    span.range,
                    HighlightStyle {
                        color: Some(rgb(color.to_rgb_hex()).into()),
                        ..Default::default()
                    },
                )
            });
            let end = offset + tokens.text.len();
            let first = links.partition_point(|link| link.range.end <= offset);
            let (ranges, columns): (Vec<_>, Vec<_>) = links[first..]
                .iter()
                .take_while(|link| link.range.start < end)
                .map(|link| {
                    (
                        (link.range.start.max(offset) - offset)..(link.range.end.min(end) - offset),
                        link.column,
                    )
                })
                .unzip();
            offset += source.len() + 1;
            let styled = StyledText::new(tokens.text).with_highlights(highlights);
            let view = cx.weak_entity();
            let styled = InteractiveText::new(("json-line", i), styled).on_click(
                ranges,
                move |idx, w, cx| {
                    let _ = view.update(cx, |s, cx| s.reveal(Some(columns[idx]), w, cx));
                },
            );
            lines.push(
                row()
                    .flex_shrink_0()
                    .items_start()
                    .child(
                        div()
                            .w(px(30.))
                            .flex_shrink_0()
                            .text_right()
                            .text_size(px(11.))
                            .text_color(rgb(p.text_tertiary.to_rgb_hex()))
                            .child((i + 1).to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .text_color(rgb(p.text.to_rgb_hex()))
                            .child(styled),
                    ),
            );
        }
        column()
            .flex_1()
            .child(
                column()
                    .flex_1()
                    .id(("json-code", self.pane as usize))
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .line_height(px(20.))
                    .py_2()
                    .pr_2()
                    .children(lines)
                    .when(text.is_empty(), |el| {
                        el.child(detail("No matching rows", cx).pl_3())
                    }),
            )
            .when(limited, |el| {
                el.child(detail("Display shortened. Copy to get the full text.", cx).p_2())
            })
    }

    fn issues_panel(
        &self,
        issues: &Problems,
        p: Palette,
        locked: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        column().flex_1().child(
            column()
                .id("json-issues")
                .flex_1()
                .overflow_y_scroll()
                .p_3()
                .gap_3()
                .child(
                    label("First problem in each affected field")
                        .text_color(rgb(p.error_text.to_rgb_hex())),
                )
                .child(detail(
                    "Row numbers start at the first data row in the source, before filtering.",
                    cx,
                ))
                .children(issues.examples.iter().map(|issue| {
                    let col = issue.column;
                    let count = if issue.cells > 1 {
                        format!("{} invalid cells", group_digits(issue.cells))
                    } else {
                        "1 invalid cell".to_string()
                    };
                    column()
                        .flex_shrink_0()
                        .pt_2()
                        .gap_1()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            row()
                                .child(
                                    label(format!(
                                        "Column {}  ·  {count}",
                                        group_digits(col as u64 + 1)
                                    ))
                                    .flex_1(),
                                )
                                .child(
                                    Button::new(("json-fix", col))
                                        .small()
                                        .label("Edit field")
                                        .accessibility_label(format!(
                                            "Edit source column {}",
                                            col + 1
                                        ))
                                        .disabled(locked)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.reveal(Some(col), w, cx)
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id(("json-issue", col))
                                .role(Role::Label)
                                .aria_label(format!("{} {count} in this column.", issue.message))
                                .test_support()
                                .text_size(px(12.))
                                .child(issue.message.clone()),
                        )
                }))
                .when(issues.columns > issues.examples.len(), |el| {
                    el.child(detail(
                        format!(
                            "Showing the first {} of {} columns.",
                            issues.examples.len(),
                            group_digits(issues.columns as u64)
                        ),
                        cx,
                    ))
                }),
        )
    }

    pub(super) fn preview_panel(&self, p: Palette, locked: bool, cx: &mut Context<Self>) -> Div {
        let sample = self.preview.as_ref().and_then(|r| r.as_ref().ok());
        let count = self.rows.min(self.count());
        let view = match self.pane {
            Pane::Preview => match &self.preview {
                Some(Ok(sample)) => self.preview_code(&sample.text, &sample.links, cx),
                Some(Err(error)) => column()
                    .p_4()
                    .gap_2()
                    .child(label("Review the mapping").text_color(rgb(p.error_text.to_rgb_hex())))
                    .child(
                        div()
                            .id("json-preview-error")
                            .role(Role::Alert)
                            .aria_label(error.clone())
                            .test_support()
                            .text_sm()
                            .child(error.clone()),
                    ),
                None => column().p_4().child(detail("Updating preview…", cx)),
            },
            Pane::Types | Pane::Schema | Pane::Command => match &self.snippet {
                Some(Ok(text)) => {
                    let description = match self.pane {
                        Pane::Types => {
                            "Types reflect your mapping, including optional keys, empty strings and missing cells."
                        }
                        Pane::Schema if self.mapping.format == Format::Ndjson => {
                            "JSON Schema for one JSON Lines record. Validate each line independently."
                        }
                        Pane::Schema => {
                            "JSON Schema for the complete output document, based on your current mapping."
                        }
                        Pane::Command if self.preset.is_some() => {
                            "This command uses your saved preset and writes to standard output."
                        }
                        _ => {
                            "Run in a POSIX shell with Quarry on PATH. Replace --output - with --check to validate first."
                        }
                    };
                    let wrapped = (self.pane == Pane::Command).then(|| wrap_command(text));
                    let display = wrapped.as_deref().unwrap_or(text);
                    column()
                        .flex_1()
                        .child(self.preview_code(display, &[], cx))
                        .child(
                            detail(description, cx)
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(cx.theme().border),
                        )
                }
                Some(Err(error)) => column().p_4().child(
                    detail(error.clone(), cx)
                        .id("json-code-error")
                        .role(Role::Alert)
                        .aria_label(error.clone()),
                ),
                None => column().p_4().child(detail("Updating…", cx)),
            },
            Pane::Issues => self.issues_panel(
                self.issues.as_ref().expect("issues available"),
                p,
                locked,
                cx,
            ),
        };
        let (copy_id, copy_label, available) = match self.pane {
            Pane::Preview => ("json-copy-sample", "Copy sample", sample.is_some()),
            Pane::Types => (
                "json-copy-types",
                "Copy types",
                matches!(self.snippet, Some(Ok(_))),
            ),
            Pane::Schema => (
                "json-copy-schema",
                "Copy schema",
                matches!(self.snippet, Some(Ok(_))),
            ),
            Pane::Command => ("json-cli", "Copy CLI", matches!(self.snippet, Some(Ok(_)))),
            Pane::Issues => ("json-copy-issues", "Copy issues", true),
        };
        let tabs = [
            (Pane::Preview, "json-pane-sample", "Preview"),
            (Pane::Types, "json-pane-types", "TypeScript"),
            (Pane::Schema, "json-pane-schema", "Schema"),
            (Pane::Command, "json-pane-command", "CLI"),
            (Pane::Issues, "json-pane-errors", "Issues"),
        ]
        .into_iter()
        .filter(|(pane, _, _)| *pane != Pane::Issues || self.issues.is_some())
        .map(|(pane, id, name)| {
            tab(id, name, pane == self.pane)
                .disabled(locked)
                .on_click(cx.listener(move |s, _, _, cx| s.select_pane(pane, cx)))
        });
        let header = row()
            .min_h(px(42.))
            .px_2()
            .gap_1()
            .flex_wrap()
            .bg(rgb(p.chrome.to_rgb_hex()))
            .border_b_1()
            .border_color(cx.theme().border)
            .children(tabs)
            .child(div().flex_1())
            .child(
                Button::new(copy_id)
                    .label(copy_label)
                    .small()
                    .disabled(locked || !available)
                    .on_click(cx.listener(|s, _, _, cx| s.copy_pane(cx))),
            );
        let footer = row()
            .px_2()
            .min_h(px(36.))
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div().w(px(96.)).child(
                    Select::new(&self.editors.sample)
                        .small()
                        .id("json-preview-count")
                        .accessibility_label("Preview rows")
                        .disabled(locked),
                ),
            )
            .when_some(sample, |el, sample| {
                el.child(detail(
                    if count == self.count() {
                        format!(
                            "All {} {}",
                            group_digits(count),
                            if count == 1 { "row" } else { "rows" }
                        )
                    } else {
                        format!("of {}", group_digits(self.count()))
                    },
                    cx,
                ))
                .child(div().flex_1())
                .child(detail(
                    format!("{} bytes", group_digits(sample.text.len() as u64)),
                    cx,
                ))
            });
        let missing = match &self.review {
            Some(Review::Example(review)) if sample.is_some() => review.missing(),
            _ => 0,
        };
        frame(p)
            .flex_1()
            .bg(rgb(p.canvas.to_rgb_hex()))
            .child(header)
            .when(missing > 0, |el| {
                let partial = format!(
                    "Partial preview  ·  {} {} to match",
                    group_digits(missing as u64),
                    if missing == 1 { "field" } else { "fields" }
                );
                el.child(
                    row()
                        .px_2()
                        .py_1()
                        .child(
                            detail(partial.clone(), cx)
                                .flex_1()
                                .id("json-partial-preview")
                                .role(Role::Status)
                                .aria_label(partial)
                                .test_support()
                                .text_color(cx.theme().warning),
                        )
                        .child(
                            Button::new("json-show-unmatched")
                                .small()
                                .label("Show unmatched")
                                .on_click(cx.listener(|s, _, w, cx| s.first_unmatched(w, cx))),
                        ),
                )
            })
            .child(view.flex_1())
            .when(self.pane == Pane::Preview, |el| el.child(footer))
    }

    fn copy_pane(&mut self, cx: &mut Context<Self>) {
        match self.pane {
            Pane::Preview => {
                if let Some(Ok(sample)) = &self.preview {
                    self.copy_text(sample.text.clone(), "Copied preview rows.", cx);
                }
            }
            Pane::Types | Pane::Schema | Pane::Command => {
                if let Some(Ok(text)) = &self.snippet {
                    let message = if self.pane == Pane::Types {
                        "Copied TypeScript types."
                    } else if self.pane == Pane::Schema {
                        "Copied JSON Schema."
                    } else {
                        "Copied the CLI command."
                    };
                    self.copy_text(text.clone(), message, cx);
                }
            }
            Pane::Issues => {
                if let Some(issues) = &self.issues {
                    self.copy_text(issues.to_string(), "Copied validation issues.", cx);
                }
            }
        }
    }
}

// Keep copied commands on a single line. In the panel, wrap at option
// boundaries without splitting quoted paths, filter expressions or keys.
fn wrap_command(cmd: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    let mut escape = false;
    let mut start = 0;
    for (i, c) in cmd.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if c == '\\' && !quoted {
            escape = true;
        }
        if c == '\'' {
            quoted = !quoted;
        }
        if !quoted && cmd[i..].starts_with(" --") {
            out.push_str(&cmd[start..i]);
            out.push_str(" \\\n ");
            start = i;
        }
    }
    out.push_str(&cmd[start..]);
    out
}
