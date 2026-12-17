use super::*;
use quarry_workbench::{CellFormat, Palette, inspector_token_color, tokenize_line};

fn row() -> Div {
    div().flex().items_center().gap_2().min_w_0()
}

fn column() -> Div {
    div().flex().flex_col().min_w_0().min_h(px(0.))
}

fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

fn detail(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn choice(
    id: &'static str,
    label: &'static str,
    state: &Entity<ChoiceState>,
    disabled: bool,
) -> Div {
    row()
        .w_full()
        .child(div().text_sm().w(px(106.)).flex_shrink_0().child(label))
        .child(
            div().flex_1().min_w_0().child(
                Select::new(state)
                    .id(id)
                    .small()
                    .accessibility_label(label)
                    .disabled(disabled),
            ),
        )
}

fn tab(id: &'static str, name: impl Into<SharedString>, active: bool) -> Button {
    let button = Button::new(id).label(name.into()).small();
    if active {
        button.primary()
    } else {
        button.ghost()
    }
}

fn frame(p: Palette) -> Div {
    column()
        .border_1()
        .border_color(rgb(p.separator.to_rgb_hex()))
        .rounded(px(7.))
        .overflow_hidden()
}

impl JsonDialog {
    fn output(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let m = &self.mapping;
        let json = m.format == Format::Json;
        let keyed = m.shape == Shape::Map;
        let objects = m.shape != Shape::Arrays;
        let auto = m.fields.iter().any(|f| f.kind == Kind::Auto);
        let plain = m.fields.iter().any(|f| f.kind == Kind::Text);
        column()
            .gap_3()
            .child(
                row()
                    .child(div().w(px(106.)).text_sm().child("Format"))
                    .child(
                        tab("json-format", "JSON", json)
                            .disabled(locked)
                            .on_click(cx.listener(|s, _, w, cx| s.set_format(Format::Json, w, cx))),
                    )
                    .child(
                        tab("json-lines-format", "JSON Lines", !json)
                            .disabled(locked)
                            .on_click(
                                cx.listener(|s, _, w, cx| s.set_format(Format::Ndjson, w, cx)),
                            ),
                    ),
            )
            .child(choice(
                "json-shape",
                "Row shape",
                &self.editors.shape,
                locked,
            ))
            .when(keyed, |el| {
                el.child(choice(
                    "json-map-key",
                    "Unique ID",
                    &self.editors.map_key,
                    locked,
                ))
            })
            .when(json, |el| {
                el.child(choice(
                    "json-indent",
                    "Indentation",
                    &self.editors.indent,
                    locked,
                ))
            })
            .when(objects, |el| {
                el.child(choice(
                    "json-key-style",
                    "Key style",
                    &self.editors.style,
                    locked,
                ))
            })
            .child(detail(
                match (m.format, m.shape) {
                    (_, Shape::Map) => {
                        "One object keyed by text IDs. Blank or duplicate IDs stop export."
                    }
                    (Format::Ndjson, _) => {
                        "One compact record per line. Ready for streams and log pipelines."
                    }
                    (_, Shape::Arrays) => {
                        "Values stay in column order, including missing positions."
                    }
                    _ => "One object per row. Original headers become keys.",
                },
                cx,
            ))
            .child(div().border_t_1().border_color(cx.theme().border))
            .when(objects, |el| {
                el.child(
                    row()
                        .child(
                            Checkbox::new("json-nested")
                                .label("Nest keys by separator")
                                .checked(m.nest.is_some())
                                .disabled(locked)
                                .on_click(cx.listener(|s, value: &bool, _, cx| {
                                    s.mapping.nest = value
                                        .then(|| s.editors.separator.read(cx).value().to_string());
                                    s.changed(cx);
                                })),
                        )
                        .child(
                            div().w(px(60.)).child(
                                Input::new(&self.editors.separator)
                                    .small()
                                    .aria_label("Nesting separator")
                                    .disabled(locked || m.nest.is_none()),
                            ),
                        ),
                )
            })
            .child(
                Checkbox::new("json-auto")
                    .label("Detect numbers and booleans")
                    .checked(auto)
                    .indeterminate(auto && plain)
                    .disabled(locked || (!auto && !plain))
                    .on_click(cx.listener(|s, v, w, cx| s.auto(*v, w, cx))),
            )
            .child(detail(
                if auto {
                    "Leading zeros stay as text. Choose explicit types in Fields."
                } else {
                    "Values stay as text by default. Use Fields for types, lists and embedded JSON."
                },
                cx,
            ))
            .when(objects, |el| {
                el.child(
                    row().child(
                        Button::new("json-repair")
                            .label("Repair blank or duplicate keys")
                            .small()
                            .disabled(locked)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.mapping.repair_keys();
                                s.refresh_fields(w, cx);
                                s.changed(cx);
                            })),
                    ),
                )
            })
    }

    fn values(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let m = &self.mapping;
        let arrays = m.shape == Shape::Arrays;
        column().gap_3()
            .child(choice("json-empty","Empty cells",&self.editors.empty,locked))
            .child(choice("json-missing","Missing cells",&self.editors.missing,locked))
            .child(detail(if arrays {"Array positions cannot be omitted. Use null to preserve alignment."}
                else {"Empty cells are present but blank. Missing cells are absent from a short row."},cx))
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(label("Null markers"))
            .child(row()
                .child(div().flex_1().child(Input::new(&self.editors.marker).small().aria_label("New null marker").disabled(locked)))
                .child(Button::new("json-add-marker").small().label("Add").disabled(locked).on_click(cx.listener(|s,_,w,cx|s.add_marker(w,cx)))))
            .when(!m.null_values.is_empty(),|el|el.child(row().flex_wrap().children(m.null_values.iter().enumerate().map(|(i,value)|{
                let short:String=value.chars().take(28).collect();
                Button::new(("json-remove-marker",i)).label(format!("{short}  ×")).small()
                    .accessibility_label(format!("Remove null marker {short}")).disabled(locked)
                    .on_click(cx.listener(move |s,_,_,cx|{s.mapping.null_values.remove(i);s.changed(cx);}))
            }))))
            .child(detail("Exact, case-sensitive matches become JSON null before type conversion.",cx))
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(Checkbox::new("json-safe").label("Protect JavaScript integers").checked(m.safe_integers).disabled(locked)
                .on_click(cx.listener(|s,v,_,cx|{s.mapping.safe_integers = *v;s.changed(cx);})))
            .child(detail("Auto keeps integers beyond ±9,007,199,254,740,991 as strings. Explicit numeric fields flag them.",cx))
    }

    fn fields(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let arrays = self.mapping.shape == Shape::Arrays;
        let num_pages = self.field_total.div_ceil(PAGE_SIZE);
        column()
            .gap_2()
            .child(
                row()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.editors.search)
                                .small()
                                .aria_label("Find a source column or JSON key")
                                .disabled(locked),
                        ),
                    )
                    .child(
                        Button::new("json-all")
                            .label("All")
                            .small()
                            .disabled(locked)
                            .accessibility_label("Include all columns")
                            .on_click(cx.listener(|s, _, _, cx| {
                                for f in &mut s.mapping.fields {
                                    f.included = true;
                                }
                                s.changed(cx);
                            })),
                    )
                    .child(
                        Button::new("json-none")
                            .label("None")
                            .small()
                            .disabled(locked)
                            .accessibility_label("Exclude all columns")
                            .on_click(cx.listener(|s, _, _, cx| {
                                for f in &mut s.mapping.fields {
                                    f.included = false;
                                }
                                s.changed(cx);
                            })),
                    ),
            )
            .when(num_pages > 1, |el| {
                el.child(
                    row()
                        .child(
                            Button::new("json-page-prev")
                                .label("Previous")
                                .xsmall()
                                .disabled(locked || self.field_page == 0)
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.field_page = s.field_page.saturating_sub(1);
                                    s.refresh_fields(w, cx);
                                })),
                        )
                        .child(detail(format!("{} / {num_pages}", self.field_page + 1), cx))
                        .child(
                            Button::new("json-page-next")
                                .label("Next")
                                .xsmall()
                                .disabled(locked || self.field_page + 1 >= num_pages)
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.field_page += 1;
                                    s.refresh_fields(w, cx);
                                })),
                        ),
                )
            })
            .child(
                row()
                    .child(label("Source").flex_1())
                    .when(!arrays, |el| el.child(label("JSON key").flex_1()))
                    .child(label("Type").w(px(102.))),
            )
            .when(self.fields.is_empty(), |el| {
                el.child(detail("No columns match your search.", cx))
            })
            .children(
                self.fields
                    .iter()
                    .map(|editor| self.field(editor, locked, cx)),
            )
            .child(detail(
                "JSON embeds a valid value. List splits text on a literal separator.",
                cx,
            ))
    }

    fn field(&self, editor: &FieldRow, locked: bool, cx: &mut Context<Self>) -> Div {
        let i = editor.index;
        let f = &self.mapping.fields[i];
        let header = self.input.headers[f.column]
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.chars().take(100).collect::<String>())
            .unwrap_or_else(|| format!("Column {}", f.column + 1));
        let disabled = locked || !f.included;
        column()
            .gap_1()
            .flex_shrink_0()
            .child(
                row()
                    .child(
                        row()
                            .flex_1()
                            .child(
                                Checkbox::new(("json-include", i))
                                    .checked(f.included)
                                    .disabled(locked)
                                    .accessibility_label(format!(
                                        "Include column {} {header}",
                                        f.column + 1
                                    ))
                                    .on_click(cx.listener(move |s, v, _, cx| {
                                        s.mapping.fields[i].included = *v;
                                        s.changed(cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(header.clone()),
                            ),
                    )
                    .when(self.mapping.shape != Shape::Arrays, |el| {
                        el.child(
                            div().flex_1().min_w_0().child(
                                Input::new(&editor.key)
                                    .small()
                                    .aria_label(format!("JSON key for {header}"))
                                    .disabled(disabled),
                            ),
                        )
                    })
                    .child(
                        div().w(px(102.)).flex_shrink_0().child(
                            Select::new(&editor.kind)
                                .id(("json-field-type", i))
                                .small()
                                .accessibility_label(format!("Type for {header}"))
                                .disabled(disabled),
                        ),
                    ),
            )
            .when(f.kind == Kind::List && f.included, |el| {
                el.child(
                    row()
                        .justify_end()
                        .child(detail("Split list on", cx))
                        .child(
                            div().w(px(102.)).child(
                                Input::new(&editor.separator)
                                    .small()
                                    .aria_label(format!("List separator for {header}"))
                                    .disabled(locked),
                            ),
                        ),
                )
            })
    }

    fn preview_code(&self, text: &str, cx: &App) -> Div {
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
            let tokens = tokenize_line(source, CellFormat::Json, false, 4096);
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
            let styled = StyledText::new(tokens.text).with_highlights(highlights);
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
                    .id("json-code")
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
                el.child(detail("Display shortened. Copy sample for complete records.", cx).p_2())
            })
    }

    fn preview_panel(&self, p: Palette, locked: bool, cx: &mut Context<Self>) -> Div {
        let text = self.preview.as_ref().and_then(|r| r.as_ref().ok());
        let sample_size = self.rows.min(self.count());
        let view = match &self.preview {
            Some(Ok(text)) => self.preview_code(text, cx),
            Some(Err(error)) => column()
                .p_4()
                .gap_2()
                .child(label("Review the mapping").text_color(rgb(p.error_text.to_rgb_hex())))
                .child(
                    div()
                        .id("json-preview-error")
                        .role(Role::Alert)
                        .text_sm()
                        .child(error.clone()),
                ),
            None => column().p_4().child(detail("Updating preview…", cx)),
        };
        frame(p)
            .flex_1()
            .bg(rgb(p.canvas.to_rgb_hex()))
            .child(
                row()
                    .h(px(42.))
                    .px_2()
                    .bg(rgb(p.chrome.to_rgb_hex()))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(label("Preview").flex_1().pl_1())
                    .child(
                        div().w(px(98.)).child(
                            Select::new(&self.editors.sample)
                                .small()
                                .id("json-preview-count")
                                .accessibility_label("Preview rows")
                                .disabled(locked),
                        ),
                    )
                    .child(
                        Button::new("json-copy-sample")
                            .label("Copy sample")
                            .small()
                            .ghost()
                            .disabled(locked || text.is_none())
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(Ok(sample)) = &s.preview {
                                    s.copy_text(sample.clone(), "Copied preview rows.", cx);
                                }
                            })),
                    ),
            )
            .child(view.flex_1())
            .when_some(text, |el, t| {
                el.child(
                    row()
                        .px_3()
                        .h(px(30.))
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            detail(
                                format!(
                                    "{} of {} rows",
                                    group_digits(sample_size),
                                    group_digits(self.count())
                                ),
                                cx,
                            )
                            .flex_1(),
                        )
                        .child(detail(
                            format!("{} bytes", group_digits(t.len() as u64)),
                            cx,
                        )),
                )
            })
    }

    fn settings(&self, p: Palette, locked: bool, cx: &mut Context<Self>) -> Div {
        let current = self.page;
        let content = match current {
            Page::Output => self.output(locked, cx),
            Page::Fields => self.fields(locked, cx),
            Page::Values => self.values(locked, cx),
        };
        column()
            .flex_1()
            .child(
                row().h(px(42.)).pb_2().gap_1().children(
                    [
                        (Page::Output, "json-output-page", "Output".to_owned()),
                        (
                            Page::Fields,
                            "json-fields-page",
                            format!("Fields ({})", self.mapping.field_count()),
                        ),
                        (Page::Values, "json-values-page", "Values".to_owned()),
                    ]
                    .into_iter()
                    .map(|(page, id, title)| {
                        tab(id, title, page == current)
                            .disabled(locked)
                            .on_click(cx.listener(move |s, _, window, cx| {
                                s.page = page;
                                if page == Page::Fields {
                                    s.refresh_fields(window, cx);
                                }
                                cx.notify();
                            }))
                    }),
                ),
            )
            .child(
                column()
                    .flex_1()
                    .id(("json-settings", current as usize))
                    .pt_3()
                    .pr_1()
                    .border_t_1()
                    .border_color(rgb(p.separator.to_rgb_hex()))
                    .overflow_y_scroll()
                    .child(content.flex_shrink_0().pb_2()),
            )
    }

    fn status(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let flow = self.target.controller.read(cx).json();
        let mut status = row().min_h(px(30.));
        if let Some((label, report, total)) = flow.progress() {
            let fraction = report.rows as f32 / total.max(1) as f32;
            status = status.child(
                div()
                    .w(px(92.))
                    .h(px(5.))
                    .rounded_full()
                    .bg(rgb(p.hover.to_rgb_hex()))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(relative(fraction.clamp(0., 1.)))
                            .bg(rgb(p.selection_strong.to_rgb_hex())),
                    ),
            );
            return status.child(
                div()
                    .id("json-progress")
                    .role(Role::Status)
                    .text_size(px(12.))
                    .child(format!(
                        "{label} · {} of {} rows · {}",
                        group_digits(report.rows),
                        group_digits(total),
                        format_bytes(report.bytes)
                    )),
            );
        }
        let (message, color, role) = match &self.notice {
            Some(Err(error)) => (error.clone(), p.error_text, Role::Alert),
            Some(Ok(message)) => (message.clone(), p.success_text, Role::Status),
            None if self.checked.is_some() => {
                let r = self.checked.unwrap();
                (
                    format!(
                        "Checked all {} rows · {} bytes",
                        group_digits(r.rows),
                        group_digits(r.bytes)
                    ),
                    p.success_text,
                    Role::Status,
                )
            }
            None if self.input.large => (
                "Check all rows for the exact size before exporting this large file.".into(),
                p.text_secondary,
                Role::Status,
            ),
            None => (
                "Check all rows to validate values and measure the exact file size.".into(),
                p.text_secondary,
                Role::Status,
            ),
        };
        status.child(
            div()
                .id("json-status")
                .role(role)
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(rgb(color.to_rgb_hex()))
                .child(message),
        )
    }

    fn footer(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let workflow = self.target.controller.read(cx).json();
        let cancel = workflow.cancellable();
        let copy_too_large = self
            .checked
            .is_some_and(|r| r.bytes > quarry_workbench::MAX_COPY_BYTES as u64);
        let check_needed = self.input.large && self.checked.is_none();
        let anchor = self.anchor.clone();
        let cli = self
            .preset
            .as_deref()
            .and_then(|path| self.input.command(self.scope, path));
        row()
            .relative()
            .gap_1()
            .flex_wrap()
            .child(self.anchor.element())
            .child(
                Button::new("json-load")
                    .small()
                    .ghost()
                    .label("Load preset…")
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, _, cx| s.load(cx))),
            )
            .child(
                Button::new("json-save")
                    .small()
                    .ghost()
                    .label("Save preset…")
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, _, cx| s.pick_new(true, cx))),
            )
            .when_some(cli, |el, cmd| {
                el.child(
                    Button::new("json-cli")
                        .small()
                        .label("Copy CLI")
                        .disabled(locked)
                        .accessibility_label("Copy CLI command with preset")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.copy_text(
                                cmd.clone(),
                                "Copied a CLI command with the current scope and preset.",
                                cx,
                            )
                        })),
                )
            })
            .child(div().flex_1())
            .when(!locked, |el| {
                el.child(
                    Button::new("json-close")
                        .small()
                        .label("Close")
                        .on_click(move |_, window, cx| anchor.cancel(window, cx)),
                )
            })
            .when(cancel, |el| {
                el.child(
                    Button::new("json-cancel")
                        .small()
                        .label("Cancel job")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.target.controller.read(cx).json().cancel();
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("json-check")
                    .small()
                    .label("Check all")
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, _, cx| s.start(Operation::Check, cx))),
            )
            .child(
                Button::new("json-copy")
                    .small()
                    .label(if self.mapping.format == Format::Json {
                        "Copy JSON"
                    } else {
                        "Copy JSONL"
                    })
                    .disabled(locked || copy_too_large)
                    .on_click(cx.listener(|s, _, _, cx| s.start(Operation::Copy, cx))),
            )
            .child(
                Button::new("json-export")
                    .small()
                    .primary()
                    .label("Export…")
                    .disabled(locked || check_needed)
                    .on_click(cx.listener(|s, _, _, cx| s.pick_new(false, cx))),
            )
    }
}

impl Render for JsonDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.target.controller.read(cx).resolved_theme().palette;
        let locked = self.locked(cx);
        let scope = &self.input.scopes[self.scope];
        let height = (window.viewport_size().height - px(268.)).clamp(px(200.), px(492.));
        let compact = window.viewport_size().width < px(780.);
        let mut detail_text = format!(
            "{} rows  ·  {} fields",
            group_digits(self.count()),
            group_digits(self.mapping.field_count() as u64)
        );
        if self.input.edited {
            detail_text.push_str("  ·  Includes edits");
        }
        if self.input.section {
            detail_text.push_str("  ·  Section only");
        }
        if scope.scope == Scope::All && (self.input.filtered || self.input.hidden > 0) {
            detail_text.push_str("  ·  Includes hidden data");
        }
        let settings = self.settings(p, locked, cx);
        let preview = self.preview_panel(p, locked, cx);
        column()
            .gap_2()
            .text_color(rgb(p.text.to_rgb_hex()))
            .child(
                row()
                    .pb_1()
                    .child(
                        label(filename(&self.input.path))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(detail(detail_text, cx))
                    .child(
                        div().w(px(160.)).flex_shrink_0().child(
                            Select::new(&self.editors.scope)
                                .id("json-scope")
                                .small()
                                .accessibility_label("Export scope")
                                .disabled(locked || self.input.scopes.len() == 1),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .w_full()
                    .min_w_0()
                    .h(height)
                    .when(compact, |el| el.flex_col())
                    .child(settings)
                    .child(preview),
            )
            .child(self.status(p, cx))
            .child(self.footer(locked, cx))
    }
}
