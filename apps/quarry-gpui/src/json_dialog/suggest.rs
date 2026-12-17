//! Review suggestions against live data without mutating the actual mapping.
//! Only Apply changes the export, preset, checked size and repeatable command.
use super::controls::{KIND_LABELS, field_label, index};
use super::render::{column, detail, label, row};
use super::*;
use quarry_core::json_export::Suggestions;
use std::collections::HashSet;

pub(super) struct TypeReview {
    suggestions: Suggestions,
    accepted: HashSet<usize>,
    page: usize,
}

impl TypeReview {
    pub(super) fn new(suggestions: Suggestions) -> Self {
        let accepted = suggestions.fields.iter().map(|s| s.column).collect();
        Self {
            suggestions,
            accepted,
            page: 0,
        }
    }

    pub(super) fn apply(&self, mapping: &mut Mapping) {
        self.suggestions
            .apply(mapping, |col| self.accepted.contains(&col));
    }
}

impl JsonDialog {
    pub(super) fn suggestions_panel(&self, review: &TypeReview, cx: &mut Context<Self>) -> Div {
        let fields = &review.suggestions.fields;
        let total = fields.len();
        let first = review.page * PAGE_SIZE;
        let rows = fields
            .iter()
            .skip(first)
            .take(PAGE_SIZE)
            .map(|field| {
                let col = field.column;
                let name = field_label(&self.input, col);
                let kind = match field.kind {
                    Kind::List => "List ( | )",
                    Kind::Json => "JSON",
                    kind => KIND_LABELS[index(Kind::ALL, kind)],
                };
                let values = group_digits(field.values);
                row()
                    .py_1()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        Checkbox::new(("json-suggestion", col))
                            .accessibility_label(format!("Use {kind} for {name}"))
                            .checked(review.accepted.contains(&col))
                            .on_click(cx.listener(move |s, enabled: &bool, _, cx| {
                                if let Some(Review::Types(review)) = &mut s.review {
                                    if *enabled {
                                        review.accepted.insert(col);
                                    } else {
                                        review.accepted.remove(&col);
                                    }
                                    s.schedule_preview(false, cx);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        label(name)
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(detail(values, cx).text_right().w(px(68.)))
                    .child(label(kind).w(px(84.)).text_right())
            })
            .collect::<Vec<_>>();
        let header = row()
            .min_h(px(42.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(label("Review suggested types").flex_1())
            .child(
                Button::new("json-suggest-all")
                    .small()
                    .label("All")
                    .on_click(cx.listener(|s, _, _, cx| s.select_suggestions(true, cx))),
            )
            .child(
                Button::new("json-suggest-none")
                    .small()
                    .label("None")
                    .on_click(cx.listener(|s, _, _, cx| s.select_suggestions(false, cx))),
            );
        let columns = row()
            .child(detail("Source column", cx).flex_1())
            .child(detail("Values", cx).w(px(68.)).text_right())
            .child(detail("Type", cx).w(px(84.)).text_right());
        let choices = column().flex_1().id(("json-suggestions",review.page)).overflow_y_scroll().gap_2()
            .child(detail("Every row must match the selected type. Clear a checkbox to keep a field as text.",cx))
            .child(columns)
            .children(rows)
            .child(detail("Empty, missing and null values follow the rules in Values. Run Check all to verify rows beyond the sample.",cx));
        column()
            .flex_1()
            .gap_2()
            .child(header)
            .child(choices)
            .when(total > PAGE_SIZE, |el| {
                el.child(self.suggestion_pages(first, total, cx))
            })
    }

    fn select_suggestions(&mut self, all: bool, cx: &mut Context<Self>) {
        if let Some(Review::Types(review)) = &mut self.review {
            review.accepted.clear();
            if all {
                review
                    .accepted
                    .extend(review.suggestions.fields.iter().map(|field| field.column));
            }
            self.schedule_preview(false, cx);
        }
    }

    fn suggestion_pages(&self, first: usize, total: usize, cx: &mut Context<Self>) -> Div {
        let position = format!(
            "{}–{} of {}",
            group_digits(first as u64 + 1),
            group_digits((first + PAGE_SIZE).min(total) as u64),
            group_digits(total as u64)
        );
        row()
            .child(detail(position, cx).flex_1())
            .child(
                Button::new("json-suggest-prev")
                    .small()
                    .label("Previous")
                    .disabled(first == 0)
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(Review::Types(review)) = &mut s.review {
                            review.page = review.page.saturating_sub(1);
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("json-suggest-next")
                    .small()
                    .label("Next")
                    .disabled(first + PAGE_SIZE >= total)
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(Review::Types(review)) = &mut s.review {
                            review.page += 1;
                            cx.notify();
                        }
                    })),
            )
    }

    pub(super) fn suggestions_footer(&self, review: &TypeReview, cx: &mut Context<Self>) -> Div {
        let count = review.accepted.len();
        row()
            .child(div().flex_1())
            .child(
                Button::new("json-suggest-back")
                    .small()
                    .label("Back")
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.anchor.focus(w, cx);
                        s.show_preview = false;
                        s.review = None;
                        s.notice = None;
                        s.schedule_preview(false, cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("json-apply-types")
                    .small()
                    .primary()
                    .label(format!(
                        "Apply {} {}",
                        group_digits(count as u64),
                        if count == 1 { "type" } else { "types" }
                    ))
                    .disabled(count == 0)
                    .on_click(cx.listener(|s, _, window, cx| {
                        if let Some(Review::Types(review)) = s.review.take() {
                            s.anchor.focus(window, cx);
                            review.apply(&mut s.mapping);
                            s.show_preview = false;
                            s.page = Page::Fields;
                            s.isolated = None;
                            s.field_page = 0;
                            s.editors
                                .search
                                .update(cx, |v, cx| v.set_value("", window, cx));
                            s.refresh_fields(window, cx);
                            s.changed(cx);
                            s.notice = Some(Ok(
                                "Types applied. Check all rows for values outside the sample."
                                    .into(),
                            ));
                            cx.notify();
                        }
                    })),
            )
    }
}
