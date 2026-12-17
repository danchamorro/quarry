use super::*;
use quarry_workbench::Palette;

pub(super) fn row() -> Div {
    div().flex().items_center().gap_2().min_w_0()
}

pub(super) fn column() -> Div {
    div().flex().flex_col().min_w_0().min_h(px(0.))
}

pub(super) fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

pub(super) fn detail(text: impl Into<SharedString>, cx: &App) -> Div {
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

pub(super) fn tab(id: &'static str, name: impl Into<SharedString>, active: bool) -> Button {
    let button = Button::new(id).label(name.into()).toggled(active).small();
    if active {
        button.primary()
    } else {
        button.ghost()
    }
}

pub(super) fn frame(p: Palette) -> Div {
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
        let auto = m.fields.iter().any(|f| f.included && f.kind == Kind::Auto);
        let plain = m.fields.iter().any(|f| f.included && f.kind == Kind::Text);
        let unnamed = m.unnamed_count(&self.input.headers);
        let unavailable = if self.count() == 0 {
            Some("Choose a scope with at least one row.")
        } else if !plain {
            Some("Set an included field to String to suggest types.")
        } else if locked {
            Some("Wait for the current operation to finish.")
        } else {
            None
        };
        let tips = unavailable.unwrap_or("Review fixed types from up to 1,000 rows. ID-like names, leading zeros and mixed values stay text.");
        let actions = row()
            .flex_wrap()
            .child(
                Button::new("json-suggest")
                    .label("Suggest types…")
                    .small()
                    .outline()
                    .disabled(unavailable.is_some())
                    .when_some(unavailable, |button, reason| {
                        // AccessKit's AT-SPI bridge reports disabled buttons as
                        // enabled. Expose the reason as a non-actionable status.
                        button
                            .accessibility_label(format!("Suggest types unavailable. {reason}"))
                            .when(cfg!(target_os = "linux"), |b| b.role(Role::Status))
                    })
                    .on_click(cx.listener(|s, _, _, cx| s.start(Operation::Suggest, cx))),
            )
            .when(unnamed > 0 && unnamed < m.field_count(), |el| {
                el.child(
                    Button::new("json-skip-unnamed")
                        .label(format!("Skip unnamed ({unnamed})"))
                        .accessibility_label(format!(
                            "Exclude {unnamed} columns with blank or missing source headers"
                        ))
                        .small()
                        .disabled(locked)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.anchor.focus(w, cx);
                            let result = s.mapping.skip_unnamed(&s.input.headers);
                            if result.is_ok() {
                                s.changed(cx);
                            }
                            s.notice = Some(result.map(|n| {
                                let noun = if n == 1 { "column" } else { "columns" };
                                format!(
                                    "Excluded {n} unnamed {noun}. Review the selection in Fields."
                                )
                            }));
                            cx.notify();
                        })),
                )
            })
            .when(objects, |el| {
                el.child(
                    Button::new("json-repair")
                        .label("Repair blank or duplicate keys")
                        .small()
                        .disabled(locked)
                        .on_click(cx.listener(|s, _, w, cx| {
                            let repaired = s.mapping.repair_keys();
                            if repaired > 0 {
                                s.refresh_fields(w, cx);
                                s.changed(cx);
                                let noun = if repaired == 1 { "key" } else { "keys" };
                                s.notice = Some(Ok(format!(
                                    "Renamed {repaired} {noun}. Review the new names in Fields."
                                )));
                            } else {
                                s.notice = Some(Ok("No blank or duplicate keys to rename.".into()));
                                cx.notify();
                            }
                        })),
                )
            });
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
                    _ if !self.input.has_header && !self.input.section => {
                        "No header. If row 1 contains names, close this dialog and choose Format → Header → First row is header, then Reopen."
                    }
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
            .child(actions)
            .child(detail(tips, cx))
    }

    fn values(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let m = &self.mapping;
        let arrays = m.shape == Shape::Arrays;
        let rules = if arrays {
            "Missing positions become null so that array indexes stay aligned."
        } else {
            "Empty cells are present but blank. Missing cells are absent from a short row."
        };
        let add = row()
            .child(
                div().flex_1().child(
                    Input::new(&self.editors.marker)
                        .small()
                        .aria_label("New null marker")
                        .disabled(locked),
                ),
            )
            .child(
                Button::new("json-add-marker")
                    .small()
                    .label("Add")
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, w, cx| s.add_marker(w, cx))),
            );
        let markers = m
            .null_values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                let short: String = value.chars().take(28).collect();
                Button::new(("json-remove-marker", i))
                    .label(format!("{short}  ×"))
                    .small()
                    .accessibility_label(format!("Remove null marker {short}"))
                    .disabled(locked)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.anchor.focus(w, cx);
                        s.mapping.null_values.remove(i);
                        s.changed(cx);
                    }))
            })
            .collect::<Vec<_>>();
        column().gap_3()
            .child(choice("json-empty", "Empty cells", &self.editors.empty, locked))
            .child(choice("json-missing", "Missing cells", &self.editors.missing, locked || arrays))
            .child(detail(rules,cx))
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(label("Null markers"))
            .child(add)
            .when(!markers.is_empty(), |el| el.child(row().flex_wrap().children(markers)))
            .child(detail("Press Enter or Add for each marker. Exact, case-sensitive matches become null.",cx))
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(Checkbox::new("json-safe")
                .label("Protect JavaScript integers")
                .checked(m.safe_integers).disabled(locked)
                .on_click(cx.listener(|s, v, _, cx| {
                    s.mapping.safe_integers = *v;
                    s.changed(cx);
                })))
            .child(detail("Auto keeps integers beyond ±9,007,199,254,740,991 as strings. Numeric and embedded JSON fields flag them.",cx))
    }

    fn fields(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let arrays = self.mapping.shape == Shape::Arrays;
        let total = self.field_matches.len();
        let num_pages = total.div_ceil(PAGE_SIZE);
        let searching = !self.editors.search.read(cx).value().is_empty();
        column()
            .gap_2()
            .when(self.isolated.is_some(), |el| {
                el.child(
                    row()
                        .child(
                            Button::new("json-show-fields")
                                .label(if searching {
                                    "Back to results"
                                } else {
                                    "Show all fields"
                                })
                                .small()
                                .ghost()
                                .disabled(locked)
                                .on_click(cx.listener(|s, _, w, cx| s.reveal(None, w, cx))),
                        )
                        .child(detail("Selected from output", cx)),
                )
            })
            .when(self.isolated.is_none(), |el| {
                el.child(
                    row()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.editors.search)
                                    .id("json-field-search")
                                    .small()
                                    .aria_label("Find a source column or JSON key")
                                    .disabled(locked),
                            ),
                        )
                        .children(
                            [
                                ("json-all", "All", "Include", true),
                                ("json-none", "None", "Exclude", false),
                            ]
                            .map(|(id, all, verb, include)| {
                                let (caption, label) = if searching {
                                    (
                                        format!("{verb} {total}"),
                                        format!("{verb} all {total} search results"),
                                    )
                                } else {
                                    (all.to_owned(), format!("{verb} all columns"))
                                };
                                Button::new(id)
                                    .label(caption)
                                    .small()
                                    .disabled(locked || total == 0)
                                    .accessibility_label(label)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        // Use the same result set the user is paging through.
                                        for &i in &s.field_matches {
                                            s.mapping.fields[i].included = include;
                                        }
                                        s.changed(cx);
                                    }))
                            }),
                        ),
                )
            })
            .when(num_pages > 1, |el| {
                el.child(
                    row()
                        .child(
                            Button::new("json-page-prev")
                                .label("Previous")
                                .xsmall()
                                .disabled(locked || self.field_page == 0)
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.anchor.focus(w, cx);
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
                                    s.anchor.focus(w, cx);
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
                    .child(label("Type").w(px(90.)))
                    .when(!searching && self.isolated.is_none(), |el| {
                        el.child(label("Order").w(px(47.)))
                    }),
            )
            .when(self.fields.is_empty(), |el| {
                el.child(detail("No columns match your search.", cx))
            })
            .children(
                self.fields
                    .iter()
                    .map(|editor| self.field(editor, locked, cx)),
            )
            .when(self.isolated.is_some(), |el| {
                el.child(detail(
                    "JSON embeds a valid value. List splits text on a literal separator.",
                    cx,
                ))
            })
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
        let reorder = self.isolated.is_none() && self.editors.search.read(cx).value().is_empty();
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
                                    .id(("json-field-key", i))
                                    .small()
                                    .aria_label(format!("JSON key for {header}"))
                                    .disabled(disabled),
                            ),
                        )
                    })
                    .child(
                        div().w(px(90.)).flex_shrink_0().child(
                            Select::new(&editor.kind)
                                .id(("json-field-type", i))
                                .small()
                                .accessibility_label(format!("Type for {header}"))
                                .disabled(disabled),
                        ),
                    )
                    .when(reorder, |el| {
                        el.child(
                            row()
                                .gap_0()
                                .w(px(47.))
                                .flex_shrink_0()
                                .child(
                                    Button::new(("json-up", i))
                                        .label("↑")
                                        .small()
                                        .ghost()
                                        .accessibility_label(format!("Move {header} up"))
                                        .tooltip("Move field up")
                                        .disabled(locked || i == 0)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.move_field(i, true, w, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("json-down", i))
                                        .label("↓")
                                        .small()
                                        .ghost()
                                        .accessibility_label(format!("Move {header} down"))
                                        .tooltip("Move field down")
                                        .disabled(locked || i + 1 == self.mapping.fields.len())
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.move_field(i, false, w, cx)
                                        })),
                                ),
                        )
                    }),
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

    fn settings(&self, p: Palette, locked: bool, cx: &mut Context<Self>) -> Div {
        let current = self.page;
        let content = match current {
            Page::Output => self.output(locked, cx),
            Page::Fields => self.fields(locked, cx),
            Page::Values => self.values(locked, cx),
            Page::Example => self.example_input(locked, cx),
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
                        (
                            Page::Example,
                            "json-example-page",
                            "Match example".to_owned(),
                        ),
                    ]
                    .into_iter()
                    .map(|(page, id, title)| {
                        tab(id, title, page == current)
                            .disabled(locked)
                            .on_click(cx.listener(move |s, _, window, cx| {
                                // A dropdown on the old page can own focus.
                                // Keep Escape and Tab inside the dialog.
                                s.anchor.focus(window, cx);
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
                    .id((
                        "json-settings",
                        current as usize
                            + 4 * self.field_page
                            + if self.isolated.is_some() { 100_000 } else { 0 },
                    ))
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
            let progress = format!(
                "{label} · {} of {} · {}",
                group_digits(report.rows),
                row_label(total),
                format_bytes(report.bytes)
            );
            // Make progress queryable without announcing every batch as a status change.
            return status.child(
                div()
                    .id("json-progress")
                    .role(Role::ProgressIndicator)
                    .aria_label(progress.clone())
                    .aria_min_numeric_value(0.)
                    .aria_max_numeric_value(total.max(1) as f64)
                    .aria_numeric_value(report.rows.min(total) as f64)
                    .text_size(px(12.))
                    .child(progress),
            );
        }
        let sample = self
            .preview
            .as_ref()
            .and_then(|result| result.as_ref().ok());
        let (message, color, role) = match (&self.notice,self.checked,sample) {
            (Some(Err(error)),_,_) => (error.clone(), p.error_text, Role::Alert),
            (Some(Ok(message)),_,_) => (message.clone(), p.success_text, Role::Status),
            (None,Some(r),_) => {
                (
                    format!(
                        "Checked {} · {} bytes",
                        row_label(r.rows),
                        group_digits(r.bytes)
                    ),
                    p.success_text,
                    Role::Status,
                )
            }
            _ if self.issues.is_some() => (
                "Some cells are invalid. Open Issues to review the affected fields.".into(),
                p.error_text,
                Role::Alert,
            ),
            (None,_,Some(sample)) => (
                format!("Estimated {} total from {}. Check all for errors and the exact size.",
                    format_bytes(sample.estimated_bytes),
                    row_label(self.count().min(self.rows))
                ),
                p.text_secondary,
                Role::Status,
            ),
            _ => (
                "Click a preview value to edit its field. Check all rows for errors and exact size.".into(),
                p.text_secondary,
                Role::Status,
            ),
        };
        status.child(
            div()
                .id("json-status")
                .role(role)
                .aria_label(message.clone())
                .test_support()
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
        let invalid = self.issues.is_some();
        let anchor = self.anchor.clone();
        let presets = row()
            .gap_1()
            .child(
                Button::new("json-load")
                    .small()
                    .ghost()
                    .label("Load preset…")
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, w, cx| s.load(false, w, cx))),
            )
            .child(
                Button::new("json-save")
                    .small()
                    .ghost()
                    .label("Save preset…")
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, w, cx| s.pick_new(true, w, cx))),
            );
        let actions = row()
            .gap_1()
            .flex_wrap()
            .justify_end()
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
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.anchor.focus(w, cx);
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
                    .disabled(locked || invalid || copy_too_large)
                    .on_click(cx.listener(|s, _, _, cx| s.start(Operation::Copy, cx))),
            )
            .child(
                Button::new("json-export")
                    .small()
                    .primary()
                    .label("Export…")
                    .disabled(locked || invalid)
                    .on_click(cx.listener(|s, _, w, cx| s.pick_new(false, w, cx))),
            );
        row()
            .gap_1()
            .flex_wrap()
            .child(presets)
            .child(actions.flex_grow(1.))
    }
}

impl Render for JsonDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.target.controller.read(cx).resolved_theme().palette;
        let locked = self.locked(cx);
        let scope = &self.input.scopes[self.scope];
        let compact = window.viewport_size().width < px(780.);
        let chrome = if compact { 270. } else { 218. };
        let available = window.viewport_size().height - px(chrome);
        let height = available.clamp(px(180.), px(510.));
        let (fields, kind) = match &self.review {
            Some(Review::Example(review)) => (review.example.fields.len(), "target field"),
            Some(Review::Preset(review)) => (review.profile.mapping.field_count(), "field"),
            _ => (self.mapping.field_count(), "field"),
        };
        let mut detail_text = format!(
            "{}  ·  {} {kind}{}",
            row_label(self.count()),
            group_digits(fields as u64),
            if fields == 1 { "" } else { "s" }
        );
        if self.input.edited {
            detail_text.push_str("  ·  Includes edits");
        }
        if self.input.section {
            detail_text.push_str("  ·  Section only");
        }
        if scope.scope == Scope::All && (self.input.filtered || self.input.hidden > 0) {
            detail_text.push_str(match (self.input.filtered, self.input.hidden > 0) {
                (true, true) => "  ·  Includes filtered rows and hidden columns",
                (true, false) => "  ·  Ignores the filter",
                _ => "  ·  Includes hidden columns",
            });
        }
        let reviewing = self.review.is_some();
        let panels = div()
            .flex()
            .gap_4()
            .w_full()
            .min_w_0()
            .h(height)
            .when(!compact || !self.show_preview, |el| {
                el.child(match &self.review {
                    Some(Review::Types(review)) => self.suggestions_panel(review, cx),
                    Some(Review::Example(review)) => self.example_panel(review, cx),
                    Some(Review::Preset(review)) => self.preset_panel(review, cx),
                    None => self.settings(p, locked, cx),
                })
            })
            .when(!compact || self.show_preview, |el| {
                el.child(self.preview_panel(p, locked || reviewing, cx))
            });
        let source = row()
            .id("json-source")
            .role(Role::Group)
            .aria_label(format!(
                "Export to JSON · {} · {detail_text}",
                filename(&self.input.path)
            ))
            .test_support()
            .pb_1()
            .when(compact, |el| {
                el.child(
                    Button::new("json-toggle-preview")
                        .small()
                        .outline()
                        .label(match (self.show_preview, reviewing) {
                            (true, true) => "Back to review",
                            (true, _) => "Edit mapping",
                            (false, true) => "Preview",
                            (false, _) if self.pane == Pane::Issues => "See issues",
                            _ => "Preview & code",
                        })
                        .disabled(locked)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.anchor.focus(w, cx);
                            s.show_preview = !s.show_preview;
                            cx.notify();
                        })),
                )
            })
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
                        .disabled(locked || reviewing || self.input.scopes.len() == 1),
                ),
            );
        let footer = match &self.review {
            Some(Review::Types(review)) => self.suggestions_footer(review, cx),
            Some(Review::Example(review)) => self.example_footer(review, cx),
            Some(Review::Preset(_)) => self.preset_footer(cx),
            None => self.footer(locked, cx),
        };
        // Tiling compositors can give Quarry less than its minimum height.
        // Reserve the dialog margins, title and padding. Let the editor scroll
        // before it pushes the job controls out of reach.
        let body = column()
            .gap_2()
            .text_color(rgb(p.text.to_rgb_hex()))
            .relative()
            .child(self.anchor.element());
        let body = if available < height {
            body.max_h((window.viewport_size().height - px(96.)).max(px(120.)))
                .child(
                    column()
                        .id("json-short-editor")
                        .test_support()
                        .flex_1()
                        .overflow_y_scroll()
                        .child(column().gap_2().flex_shrink_0().child(source).child(panels)),
                )
        } else {
            body.child(source).child(panels)
        };
        body.child(self.status(p, cx).flex_shrink_0())
            .child(footer.flex_shrink_0())
    }
}
