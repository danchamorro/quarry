//! A changed set of headers needs explicit review before replacing the
//! current mapping. Until then only the preview uses the proposed columns.
use super::render::{column, detail, label, row};
use super::*;
use quarry_core::json_export::{HeaderChange, ProfileMatch};

pub(super) struct PresetReview {
    path: PathBuf,
    pub(super) profile: ProfileMatch,
    page: usize,
}

impl PresetReview {
    pub(super) fn new(path: PathBuf, profile: ProfileMatch) -> Self {
        Self {
            path,
            profile,
            page: 0,
        }
    }
}

impl JsonDialog {
    pub(super) fn preset_panel(&self, review: &PresetReview, cx: &mut Context<Self>) -> Div {
        let changes = &review.profile.changes;
        let pages = changes.len().div_ceil(PAGE_SIZE);
        let column_name = |index: usize| self.input.headers[index].as_deref().unwrap_or("");
        let rows = changes
            .iter()
            .enumerate()
            .skip(review.page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .map(|(index, change)| {
                let (name, before, after) = match change {
                    HeaderChange::Moved { from, to } => (
                        column_name(*to),
                        format!("#{}", from + 1),
                        format!("#{}", to + 1),
                    ),
                    HeaderChange::Added(to) => (
                        column_name(*to),
                        "New".into(),
                        format!("#{} · Excluded", to + 1),
                    ),
                    HeaderChange::Removed { from, name } => (
                        name.as_str(),
                        format!("#{} · Unused", from + 1),
                        "Absent".into(),
                    ),
                };
                let display: String = name
                    .chars()
                    .take(128)
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                row()
                    .id(("json-header-change", index))
                    .role(Role::Label)
                    .aria_value(format!("{display}. Preset {before}. This file {after}."))
                    .test_support()
                    .py_2()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        label(display)
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(detail(before, cx).w(px(105.)))
                    .child(label(after).w(px(120.)))
            })
            .collect::<Vec<_>>();
        column()
            .flex_1()
            .gap_2()
            .child(label("Review preset columns"))
            .child(detail(format!("{} uses a different column layout. Names match exactly. New columns stay excluded.", filename(&review.path)), cx))
            .child(row().pt_1()
                .child(detail("CSV header", cx).flex_1())
                .child(detail("Preset", cx).w(px(105.)))
                .child(detail("This file", cx).w(px(120.))))
            .child(column().flex_1().border_t_1().border_color(cx.theme().border)
                .id(("json-preset-changes", review.page))
                .overflow_y_scroll().children(rows))
            .when(pages > 1, |el| el.child(row()
                .child(detail(format!("Page {} of {pages}", review.page + 1), cx).flex_1())
                .child(Button::new("json-preset-previous").small().label("Previous")
                    .disabled(review.page == 0).on_click(cx.listener(|s, _, _, cx| {
                        if let Some(Review::Preset(review)) = &mut s.review {
                            review.page = review.page.saturating_sub(1);
                            cx.notify();
                        }
                    })))
                .child(Button::new("json-preset-next").small().label("Next")
                    .disabled(review.page + 1 == pages).on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(Review::Preset(review)) = &mut s.review {
                            review.page = (review.page + 1).min(pages - 1);
                            cx.notify();
                        }
                    })))))
    }

    pub(super) fn preset_footer(&self, cx: &mut Context<Self>) -> Div {
        row()
            .justify_end()
            .child(
                Button::new("json-preset-back")
                    .small()
                    .label("Back")
                    .on_click(cx.listener(|s, _, window, cx| {
                        s.anchor.focus(window, cx);
                        s.review = None;
                        s.show_preview = false;
                        s.notice = None;
                        s.schedule_preview(false, cx);
                    })),
            )
            .child(
                Button::new("json-preset-apply")
                    .small()
                    .primary()
                    .label("Match by name")
                    .on_click(cx.listener(|s, _, window, cx| {
                        if let Some(Review::Preset(review)) = s.review.take() {
                            s.accept_preset(review.path, review.profile, window, cx);
                            s.notice = Some(Ok(
                                "Matched columns by name. Save a new preset to keep this layout."
                                    .into(),
                            ));
                        }
                    })),
            )
    }

    pub(super) fn accept_preset(
        &mut self,
        path: PathBuf,
        profile: ProfileMatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preset = Some(PresetSource {
            path,
            match_headers: !profile.changes.is_empty(),
        });
        self.mapping = profile.mapping;
        self.checked = None;
        self.rebuild(window, cx);
        self.schedule_preview(false, cx);
    }
}
