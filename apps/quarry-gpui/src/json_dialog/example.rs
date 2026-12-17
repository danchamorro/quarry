//! The example is a proposal until Apply. The original mapping, preset and
//! check result remain usable if the user goes back.
use super::controls::{KIND_LABELS, field_label, index, on_select, select};
use super::render::{column, detail, label, row};
use super::*;
use quarry_core::json_export::{Example, MAX_EXAMPLE_BYTES};
use quarry_workbench::json_export::ExampleSource;
use std::collections::HashSet;

pub(super) struct ExampleReview {
    pub example: Arc<Example>,
    columns: Vec<usize>,
    page: usize,
    page_size: usize,
    rows: Vec<MatchRow>,
    scroll: ScrollHandle,
}

struct MatchRow {
    index: usize,
    source: Entity<ChoiceState>,
    kind: Entity<ChoiceState>,
    _subs: [Subscription; 2],
}

impl ExampleReview {
    pub(super) fn new(
        example: Example,
        dialog: &JsonDialog,
        window: &mut Window,
        cx: &mut Context<JsonDialog>,
    ) -> Self {
        let columns = dialog
            .mapping
            .fields
            .iter()
            .filter(|f| f.included)
            .map(|f| f.column)
            .collect::<Vec<_>>();
        // Bound the total number of searchable choices on a very wide file.
        let page_size = (65_536 / columns.len().max(1)).clamp(1, PAGE_SIZE);
        let page = example
            .fields
            .iter()
            .position(|f| f.column.is_none())
            .unwrap_or(0)
            / page_size;
        let mut this = Self {
            example: Arc::new(example),
            columns,
            page,
            page_size,
            rows: Vec::new(),
            scroll: ScrollHandle::new(),
        };
        this.refresh(&dialog.input, window, cx);
        this
    }
    fn refresh(&mut self, input: &Snapshot, window: &mut Window, cx: &mut Context<JsonDialog>) {
        self.rows = self
            .example
            .fields
            .iter()
            .enumerate()
            .skip(self.page * self.page_size)
            .take(self.page_size)
            .map(|(i, field)| {
                let selected = field
                    .column
                    .and_then(|col| self.columns.iter().position(|c| *c == col))
                    .map_or(0, |i| i + 1);
                let labels = std::iter::once("Choose column…".to_string())
                    .chain(self.columns.iter().map(|&col| field_label(input, col)));
                let source = make_select(labels, selected, true, window, cx);
                let kind = select(&KIND_LABELS, index(Kind::ALL, field.kind), window, cx);
                let source_changed = on_select(&source, window, cx, move |s, value, _, cx| {
                    if let Some(Review::Example(review)) = &mut s.review {
                        let column = value
                            .checked_sub(1)
                            .and_then(|idx| review.columns.get(idx).copied());
                        let Some(field) = Arc::make_mut(&mut review.example).fields.get_mut(i)
                        else {
                            return;
                        };
                        field.column = column;
                        s.schedule_preview(false, cx);
                    }
                });
                let kind_changed = on_select(&kind, window, cx, move |s, value, _, cx| {
                    if let Some(Review::Example(review)) = &mut s.review {
                        let Some(field) = Arc::make_mut(&mut review.example).fields.get_mut(i)
                        else {
                            return;
                        };
                        field.kind = Kind::ALL[value];
                        s.schedule_preview(false, cx);
                    }
                });
                MatchRow {
                    index: i,
                    source,
                    kind,
                    _subs: [source_changed, kind_changed],
                }
            })
            .collect();
    }
    pub(super) fn missing(&self) -> usize {
        self.example
            .fields
            .iter()
            .filter(|field| field.column.is_none())
            .count()
    }

    fn assigned(&self) -> usize {
        self.example
            .fields
            .iter()
            .filter_map(|f| f.column)
            .collect::<HashSet<_>>()
            .len()
    }
}

impl JsonDialog {
    pub(super) fn example_input(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let disabled = locked || self.mapping.field_count() == 0;
        let paste = Button::new("json-example-paste")
            .small()
            .primary()
            .label("Paste JSON")
            .disabled(disabled)
            .on_click(cx.listener(|s, _, _, cx| {
                let value = cx.read_from_clipboard().and_then(|clip| clip.text());
                let error = match value {
                    Some(text) if text.len() > MAX_EXAMPLE_BYTES => {
                        "Use a JSON example up to 256 KiB."
                    }
                    Some(text) if !text.trim().is_empty() => {
                        s.start(Operation::Match(ExampleSource::Clipboard(text)), cx);
                        return;
                    }
                    _ => "Copy a JSON object to your clipboard first.",
                };
                s.notice = Some(Err(error.into()));
                cx.notify();
            }));
        let browse = Button::new("json-example-open")
            .small()
            .label("Open JSON file…")
            .disabled(disabled)
            .on_click(cx.listener(|s, _, w, cx| s.load(true, w, cx)));
        let hint = if self.mapping.field_count() == 0 {
            "Include at least one column in Fields to start matching."
        } else {
            "Quarry checks the headers and current keys of included columns. Review each match before applying."
        };
        column().gap_3()
            .child(label("Start from an example JSON object"))
            .child(detail("Copy one record from your API docs or open a local example. Quarry matches its keys to CSV headers and takes type hints from the values.",cx))
            .child(row().flex_wrap().child(paste).child(browse))
            .child(detail(hint,cx))
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(label("How matching works"))
            .child(detail("A header like customer_name can fill the name inside a customer object. An array of strings suggests a list split on |.",cx))
            .child(detail("Use one object or an array containing just one object, up to 256 KiB. Values come from your CSV. Example values are never saved.",cx))
    }

    fn match_row(&self, review: &ExampleReview, editor: &MatchRow, cx: &mut Context<Self>) -> Div {
        let i = editor.index;
        let field = &review.example.fields[i];
        let name = quarry_workbench::field_preview(field.key.as_bytes(), 96);
        let target = label(name.clone())
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when(field.column.is_none(), |el| {
                el.text_color(cx.theme().warning)
            });
        let source = Select::new(&editor.source)
            .id(("json-match-source", i))
            .small()
            .accessibility_label(format!("CSV column for {name}"));
        let kind = Select::new(&editor.kind)
            .id(("json-match-type", i))
            .small()
            .accessibility_label(format!("Value type for {name}"));
        row()
            .flex_shrink_0()
            .child(target)
            .child(div().flex_1().min_w_0().child(source))
            .child(div().w(px(100.)).flex_shrink_0().child(kind))
    }

    pub(super) fn example_panel(&self, review: &ExampleReview, cx: &mut Context<Self>) -> Div {
        let total = review.example.fields.len();
        let assigned = review.assigned();
        let header = row()
            .id("json-match-count")
            .role(Role::Label)
            .aria_value(format!("{assigned} of {total} matched"))
            .test_support()
            .min_h(px(42.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(label("Match example fields").flex_1())
            .child(detail(format!("{assigned} of {total} matched"), cx));
        let headings = row()
            .child(detail("JSON key", cx).flex_1())
            .child(detail("CSV column", cx).flex_1())
            .child(detail("Type", cx).w(px(100.)));
        let hint = if assigned == total {
            "Only these fields will be exported, in this order. Change the type here or adjust list separators in Fields after applying."
        } else {
            "Choose a different CSV column for each key. An empty match means a name is missing, ambiguous or already used."
        };
        let whole_cell =
            "The JSON type copies the entire cell, including keys missing from the example.";
        let body = column()
            .flex_1()
            .id(("json-matches", review.page))
            .overflow_y_scroll()
            .track_scroll(&review.scroll)
            .gap_2()
            .child(detail(hint, cx))
            .child(headings)
            .children(
                review
                    .rows
                    .iter()
                    .map(|editor| self.match_row(review, editor, cx)),
            );
        column()
            .flex_1()
            .gap_2()
            .child(header)
            .when(
                review.example.fields.iter().any(|f| f.kind == Kind::Json),
                |el| {
                    el.child(
                        detail(whole_cell, cx)
                            .id("json-whole-cell")
                            .role(Role::Label)
                            .aria_value(whole_cell)
                            .test_support()
                            .text_color(cx.theme().warning),
                    )
                },
            )
            .child(body)
            .when(total > review.page_size, |el| {
                el.child(self.match_pages(review, cx))
            })
    }

    fn match_pages(&self, review: &ExampleReview, cx: &mut Context<Self>) -> Div {
        let pages = review.example.fields.len().div_ceil(review.page_size);
        row()
            .child(detail(format!("Page {} of {pages}", review.page + 1), cx).flex_1())
            .child(
                Button::new("json-match-prev")
                    .small()
                    .label("Previous")
                    .disabled(review.page == 0)
                    .on_click(cx.listener(|s, _, w, cx| s.match_page(false, w, cx))),
            )
            .child(
                Button::new("json-match-next")
                    .small()
                    .label("Next")
                    .disabled(review.page + 1 >= pages)
                    .on_click(cx.listener(|s, _, w, cx| s.match_page(true, w, cx))),
            )
    }

    fn match_page(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Review::Example(review)) = &mut self.review {
            self.anchor.focus(window, cx);
            let last = review.example.fields.len().saturating_sub(1) / review.page_size;
            review.page = if next {
                (review.page + 1).min(last)
            } else {
                review.page.saturating_sub(1)
            };
            review.refresh(&self.input, window, cx);
            review.scroll.scroll_to_item(0);
            cx.notify();
        }
    }

    pub(super) fn first_unmatched(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Review::Example(review)) = &mut self.review else {
            return;
        };
        let Some(index) = review
            .example
            .fields
            .iter()
            .position(|f| f.column.is_none())
        else {
            return;
        };
        self.show_preview = false;
        let page = index / review.page_size;
        if page != review.page {
            review.page = page;
            review.refresh(&self.input, window, cx);
        }
        let row = index % review.page_size;
        // The hint and column headings precede the match rows.
        review.scroll.scroll_to_item(row + 2);
        review.rows[row].source.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(super) fn example_footer(&self, review: &ExampleReview, cx: &mut Context<Self>) -> Div {
        let matched = review.assigned();
        let omitted = review.columns.len().saturating_sub(matched);
        let summary = if omitted == 0 {
            String::new()
        } else {
            format!(
                "{} unused {}",
                group_digits(omitted as u64),
                if omitted == 1 { "column" } else { "columns" }
            )
        };
        let back = Button::new("json-match-back")
            .small()
            .label("Back")
            .on_click(cx.listener(|s, _, w, cx| {
                s.anchor.focus(w, cx);
                s.show_preview = false;
                s.review = None;
                s.notice = None;
                s.schedule_preview(false, cx);
            }));
        let apply = Button::new("json-match-apply")
            .small()
            .primary()
            .label("Apply mapping")
            .disabled(matched != review.example.fields.len())
            .on_click(cx.listener(|s, _, w, cx| s.apply_match(w, cx)));
        row()
            .child(detail(summary, cx).flex_1())
            .child(back)
            .child(apply)
    }

    fn apply_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Review::Example(review)) = &self.review else {
            return;
        };
        match review
            .example
            .apply(&self.mapping, self.input.headers.len())
        {
            Ok(mapping) => {
                self.review = None;
                self.mapping = mapping;
                self.show_preview = false;
                self.page = Page::Fields;
                self.rebuild(window, cx);
                self.changed(cx);
                self.notice = Some(Ok(
                    "Mapping applied. Check all rows or save these rules as a preset.".into(),
                ));
            }
            Err(message) => self.notice = Some(Err(message)),
        }
        cx.notify();
    }
}
