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
                                if let Some(review) = &mut s.type_review {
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
        column().flex_1().gap_2()
            .child(row().min_h(px(42.)).border_b_1().border_color(cx.theme().border)
                .child(label("Review suggested types").flex_1())
                .child(Button::new("json-suggest-all").small().label("All")
                    .on_click(cx.listener(|s,_,_,cx|{
                        if let Some(review)=&mut s.type_review {
                            review.accepted = review.suggestions.fields.iter().map(|f|f.column).collect();
                            s.schedule_preview(false,cx);
                            cx.notify();
                        }
                    })))
                .child(Button::new("json-suggest-none").small().label("None")
                    .on_click(cx.listener(|s,_,_,cx|{
                        if let Some(review)=&mut s.type_review {
                            review.accepted.clear();
                            s.schedule_preview(false,cx);
                            cx.notify();
                        }
                    }))))
            .child(column().flex_1().id(("json-suggestions",review.page)).overflow_y_scroll().gap_2()
                .child(detail("Selected fields must match the proposed type in every row. Clear a checkbox to keep that field as text.",cx))
                .child(row().child(detail("Source column",cx).flex_1())
                    .child(detail("Values",cx).w(px(68.)).text_right())
                    .child(detail("Type",cx).w(px(84.)).text_right()))
                .children(rows)
                .child(detail("Empty, missing and null values follow the rules in Values. Run Check all to verify rows beyond the sample.",cx)))
            .when(total>PAGE_SIZE, |el| el.child(row()
                .child(detail(format!("{}–{} of {}",first + 1,(first + PAGE_SIZE).min(total),group_digits(total as u64)),cx).flex_1())
                .child(Button::new("json-suggest-prev").small().label("Previous").disabled(first==0)
                    .on_click(cx.listener(|s,_,_,cx|{if let Some(review)=&mut s.type_review { review.page=review.page.saturating_sub(1);cx.notify(); }})))
                .child(Button::new("json-suggest-next").small().label("Next").disabled(first+PAGE_SIZE>=total)
                    .on_click(cx.listener(|s,_,_,cx|{if let Some(review)=&mut s.type_review { review.page+=1;cx.notify(); }})))))
    }

    pub(super) fn suggestions_footer(&self, review: &TypeReview, cx: &mut Context<Self>) -> Div {
        let count = review.accepted.len();
        row()
            .child(div().flex_1())
            .child(
                Button::new("json-suggest-back")
                    .small()
                    .label("Back")
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.type_review = None;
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
                        if let Some(review) = s.type_review.take() {
                            review.apply(&mut s.mapping);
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
