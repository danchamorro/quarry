//! Virtualized `DataTable` delegate backed directly by `WorkbenchController` and
//! `quarry_workbench::Document` (zero duplicate document or worker thread).

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    App, Context, Edges, Entity, FontFeatures, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement, Styled, Window, div,
    px, rgb,
};
use quarry_workbench::{
    Document, GRID_FONT_SIZE, MAX_GRID_TEXT_CHARS, MAX_WRAPPED_LINES, RowWrapCache,
    RowWrapCacheKey, SemanticClass, SemanticTintCache, WRAPPED_LINE_HEIGHT_PX, WindowId,
    WrapFrameBudget, classify_cell, field_preview, source_looks_numeric,
};

use crate::whitespace_ui::render_whitespace;
use crate::workbench::WorkbenchController;

/// Internal cell padding applied inside full-bleed `render_td` / `render_th` containers
/// (since `Column::paddings` is zeroed so vertical grid lines span edge-to-edge without gaps).
pub(crate) const GRID_CELL_PAD_X_SINGLE_PX: f32 = 6.0;
const GRID_CELL_PAD_Y_SINGLE_PX: f32 = 3.0;
pub(crate) const GRID_CELL_PAD_X_WRAP_PX: f32 = 8.0;
const GRID_CELL_PAD_Y_WRAP_PX: f32 = 4.0;

/// Right-edge vertical grid line style shared across header, frozen preamble, and body cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerticalDivider {
    /// Standard 1 px `table_row_border` (`grid_line`) column divider.
    Hairline,
    /// 1 px stronger `border` (`separator`) divider on the `#` gutter when no columns are pinned.
    GutterBoundary,
    /// 2 px stronger `border` (`separator`) divider on the right edge of the last pinned column.
    PinnedBoundary,
}

impl VerticalDivider {
    pub(crate) const fn width_px(self) -> f32 {
        match self {
            Self::Hairline | Self::GutterBoundary => 1.0,
            Self::PinnedBoundary => 2.0,
        }
    }
}

/// Computes the right-edge vertical divider for `table_col` (`0` = `#` gutter, `1..` = data columns)
/// so header, frozen preamble, and body rows stay aligned to the exact same edge and thickness.
pub(crate) const fn column_right_divider(table_col: usize, pinned_count: usize) -> VerticalDivider {
    if table_col == 0 {
        if pinned_count == 0 {
            VerticalDivider::GutterBoundary
        } else {
            VerticalDivider::Hairline
        }
    } else if pinned_count > 0 && table_col == pinned_count {
        VerticalDivider::PinnedBoundary
    } else {
        VerticalDivider::Hairline
    }
}

/// OpenType `tnum` (tabular figures) font feature configuration for native CoreText
/// and `cosmic-text` shaping so numeric columns and row numbers stay vertically aligned.
pub fn tabular_font_features() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]))
}

/// Interactive requests emitted from grid headers, row gutter cells, and data cells.
#[derive(Clone, Debug)]
pub enum GridAction {
    ColumnContextMenu {
        source_col: usize,
        position: Point<Pixels>,
    },
    RowContextMenu {
        table_row: usize,
        source_row: u64,
        position: Point<Pixels>,
    },
    CellContextMenu {
        table_row: usize,
        table_col: usize,
        source_row: u64,
        source_col: usize,
        position: Point<Pixels>,
    },
    ShiftSelectCell {
        table_row: usize,
        table_col: usize,
    },
    RenameHeader {
        source_col: usize,
    },
}

/// Callback invoked when the user triggers a grid context menu or header rename.
pub type GridActionCallback = Rc<dyn Fn(GridAction, &mut Window, &mut App)>;

pub struct Grid {
    controller: Entity<WorkbenchController>,
    window_id: WindowId,
    on_action: GridActionCallback,
    gutter_mouse_row: Rc<Cell<Option<usize>>>,
    shift_cell_mouse: Rc<Cell<Option<(usize, usize)>>>,
    widths: HashMap<usize, Pixels>,
    refreshed_columns: Vec<usize>,
    visible_rows: Range<usize>,
    visible_columns: Range<usize>,
    row_scroll_start: Cell<Option<(usize, usize)>>,
    wrap_cache: RowWrapCache,
    semantic_cache: SemanticTintCache,
    frame_budget: WrapFrameBudget,
    frame_ended: Rc<Cell<bool>>,
    frame_end_scheduled: Rc<Cell<bool>>,
}

impl Grid {
    pub fn new(
        controller: Entity<WorkbenchController>,
        window_id: WindowId,
        on_action: GridActionCallback,
    ) -> Self {
        Self {
            controller,
            window_id,
            on_action,
            gutter_mouse_row: Rc::new(Cell::new(None)),
            shift_cell_mouse: Rc::new(Cell::new(None)),
            widths: HashMap::new(),
            refreshed_columns: Vec::new(),
            visible_rows: 0..40,
            visible_columns: 0..16,
            row_scroll_start: Cell::new(None),
            wrap_cache: RowWrapCache::default(),
            semantic_cache: SemanticTintCache::default(),
            frame_budget: WrapFrameBudget::default_frame(),
            frame_ended: Rc::new(Cell::new(false)),
            frame_end_scheduled: Rc::new(Cell::new(false)),
        }
    }

    /// Records a mouse-driven gutter selection on `row` so the subsequent `TableEvent::SelectCell`
    /// does not overwrite modifier/toggle/multi-row selection.
    pub fn record_gutter_mouse_selection(&self, row: usize) {
        self.gutter_mouse_row.set(Some(row));
    }

    /// Consumes a recent mouse-click gutter selection on `row` so the bubbled `TableEvent::SelectCell`
    /// does not overwrite modifier/toggle mouse row selection.
    pub fn take_gutter_mouse_selection(&self, row: usize) -> bool {
        self.gutter_mouse_row.take() == Some(row)
    }

    /// Clears any recorded mouse-click gutter row marker when selection leaves column 0.
    pub fn clear_gutter_mouse_selection(&self) {
        self.gutter_mouse_row.set(None);
    }

    /// Consumes a recent Shift+Click cell range marker so the bubbled `TableEvent::SelectCell`
    /// does not collapse the extended display-space rectangular range.
    pub fn take_shift_cell_mouse_selection(&self, row: usize, column: usize) -> bool {
        self.shift_cell_mouse.take() == Some((row, column))
    }

    /// Consumes a recent Shift+Click cell range marker on `row` when a table mouse-up escalates
    /// to `TableEvent::SelectRow` (for example if Shift is released before mouse-up), returning
    /// the original target table column so cell selection can be restored without replacing the range.
    pub fn take_shift_cell_mouse_selection_on_row(&self, row: usize) -> Option<usize> {
        let current = self.shift_cell_mouse.get()?;
        if current.0 == row {
            self.shift_cell_mouse.set(None);
            Some(current.1)
        } else {
            None
        }
    }

    /// Clears any recorded Shift+Click cell marker.
    pub fn clear_shift_cell_mouse_selection(&self) {
        self.shift_cell_mouse.set(None);
    }

    pub fn columns(&self, cx: &App) -> Vec<usize> {
        self.controller
            .read(cx)
            .active_document(self.window_id)
            .map(|doc| doc.columns.visible.clone())
            .unwrap_or_default()
    }

    pub fn refreshed_columns(&self) -> &[usize] {
        &self.refreshed_columns
    }

    pub fn set_refreshed_columns(&mut self, shown: Vec<usize>) {
        self.refreshed_columns = shown;
    }

    pub fn set_widths(&mut self, widths: &[Pixels], cx: &App) {
        let shown = if !self.refreshed_columns.is_empty()
            && widths.len() == self.refreshed_columns.len() + 1
        {
            self.refreshed_columns.clone()
        } else {
            self.columns(cx)
        };
        for (source, width) in shown.iter().zip(widths.iter().skip(1)) {
            self.widths.insert(*source, *width);
        }
        self.wrap_cache.clear();
    }

    /// Snapshots any live data-column widths (for example during an active header resize drag)
    /// into `self.widths` using the column order currently represented by `TableState` before a
    /// `TableState::refresh`, leaving `wrap_cache` intact when no data-column width changed.
    pub fn sync_live_widths_for_columns(&mut self, shown: &[usize], widths: &[Pixels]) {
        let mut changed = false;
        for (source, &width) in shown.iter().zip(widths.iter().skip(1)) {
            let current = self.widths.get(source).copied().unwrap_or(px(124.));
            if current != width {
                self.widths.insert(*source, width);
                changed = true;
            }
        }
        if changed {
            self.wrap_cache.clear();
        }
    }

    pub fn reset_widths(&mut self) {
        self.widths.clear();
        self.refreshed_columns.clear();
        self.wrap_cache.clear();
        self.semantic_cache.clear();
    }

    pub fn clear_wrap_cache(&mut self) {
        self.wrap_cache.clear();
        self.frame_budget.reset();
        self.frame_ended.set(false);
        self.frame_end_scheduled.set(false);
    }

    pub fn clear_semantic_cache(&mut self) {
        self.semantic_cache.clear();
    }

    #[cfg(test)]
    pub fn semantic_cache_len(&self) -> usize {
        self.semantic_cache.len()
    }

    #[cfg(test)]
    pub fn wrap_cache_stats(&self) -> (usize, u64, u64) {
        (
            self.wrap_cache.len(),
            self.wrap_cache.hits(),
            self.wrap_cache.misses(),
        )
    }

    #[cfg(test)]
    pub fn wrap_cache_cell_count(&self) -> usize {
        self.wrap_cache.cell_entries_len()
    }

    #[cfg(test)]
    pub fn wrap_frame_budget_stats(&self) -> (usize, usize) {
        (
            self.frame_budget.used_bytes(),
            self.frame_budget.clamped_cells(),
        )
    }

    pub fn gutter_width_px(&self, cx: &App) -> f32 {
        self.controller
            .read(cx)
            .active_document(self.window_id)
            .map(document_gutter_width_px)
            .unwrap_or(58.0)
    }

    pub fn width_for_source_col(&self, source_col: usize) -> f32 {
        self.widths
            .get(&source_col)
            .map(|p| f32::from(*p))
            .unwrap_or(124.0)
    }

    /// Returns the scrolling column index range (`0..scrollable_len`) capped by the
    /// `64 - pinned_count` paint budget so pinned + scrolling columns painted in a frame
    /// never exceed `MAX_VISIBLE_COLUMNS_BUDGET` (`64`).
    pub fn painted_scrolling_columns(&self, cx: &App) -> Range<usize> {
        let (pinned, total_shown, budget) = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .map_or(
                (0, 0, quarry_workbench::MAX_VISIBLE_COLUMNS_BUDGET),
                |doc| {
                    (
                        doc.columns.pinned_count(),
                        doc.columns.visible.len(),
                        doc.columns.scrolling_paint_budget(),
                    )
                },
            );
        let scrollable_len = total_shown.saturating_sub(pinned);
        let start = self.visible_columns.start.min(scrollable_len);
        let end = self
            .visible_columns
            .end
            .min(scrollable_len)
            .min(start.saturating_add(budget));
        start..end
    }

    /// Derives the scrolling column index range (`0..scrollable_len`) visible inside
    /// `viewport_width` at horizontal scroll offset `offset_x`, capped by the
    /// `64 - pinned_count` paint budget. Falls back to `painted_scrolling_columns` when
    /// `viewport_width <= 0` (before initial layout).
    pub fn scrolling_columns_for_viewport(
        &self,
        offset_x: Pixels,
        viewport_width: Pixels,
        cx: &App,
    ) -> Range<usize> {
        let (shown, pinned, budget) = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .map_or_else(
                || (Vec::new(), 0, quarry_workbench::MAX_VISIBLE_COLUMNS_BUDGET),
                |doc| {
                    (
                        doc.columns.visible.clone(),
                        doc.columns.pinned_count(),
                        doc.columns.scrolling_paint_budget(),
                    )
                },
            );
        let scrollable = &shown[pinned.min(shown.len())..];
        let scrollable_len = scrollable.len();
        if scrollable_len == 0 || budget == 0 {
            return 0..0;
        }
        let vp_w = f32::from(viewport_width);
        if vp_w <= 0.0 {
            let painted = self.painted_scrolling_columns(cx);
            return if painted.is_empty() {
                0..scrollable_len.min(budget)
            } else {
                painted
            };
        }
        let scroll_left = (-f32::from(offset_x)).max(0.0);
        let scroll_right = scroll_left + vp_w;
        let mut x = 0.0_f32;
        let mut start = scrollable_len;
        let mut end = 0;
        for (ix, &source_col) in scrollable.iter().enumerate() {
            let w = self.width_for_source_col(source_col);
            let col_right = x + w;
            if start == scrollable_len && col_right > scroll_left {
                start = ix;
            }
            if start < scrollable_len {
                if x < scroll_right {
                    end = ix + 1;
                } else {
                    break;
                }
            }
            x = col_right;
        }
        if start == scrollable_len {
            start = scrollable_len - 1;
            end = scrollable_len;
        } else if end <= start {
            end = (start + 1).min(scrollable_len);
        }
        let capped_end = end.min(start.saturating_add(budget)).min(scrollable_len);
        start..capped_end
    }

    /// Computes a clamped horizontal scroll offset that centers rendered `table_col` (`>= 1`)
    /// within `viewport_width` (scrollable data area width, excluding the fixed row gutter and
    /// left-pinned columns). Returns `None` for pinned columns because they stay fixed in view.
    pub fn horizontal_center_offset_for_col(
        &self,
        table_col: usize,
        viewport_width: Pixels,
        cx: &App,
    ) -> Option<Pixels> {
        if table_col == 0 || viewport_width <= px(0.) {
            return None;
        }
        let (shown, pinned_count) = {
            let controller = self.controller.read(cx);
            let doc = controller.active_document(self.window_id)?;
            (doc.columns.visible.clone(), doc.columns.pinned_count())
        };
        let display_idx = table_col - 1;
        if display_idx >= shown.len() || display_idx < pinned_count {
            return None;
        }
        let mut col_left = 0.0_f32;
        let mut target_width = 124.0_f32;
        let mut total_width = 0.0_f32;
        for (ix, &source_col) in shown.iter().enumerate().skip(pinned_count) {
            let w = self.width_for_source_col(source_col);
            if ix < display_idx {
                col_left += w;
            } else if ix == display_idx {
                target_width = w;
            }
            total_width += w;
        }
        let vp = f32::from(viewport_width);
        let max_scroll = (total_width - vp).max(0.0);
        let desired_scroll = (col_left + target_width * 0.5 - vp * 0.5).clamp(0.0, max_scroll);
        Some(px(-desired_scroll))
    }

    pub fn visible_rows(&self) -> Range<usize> {
        self.visible_rows.clone()
    }

    pub fn visible_rows_count(&self) -> usize {
        self.visible_rows.len().max(40)
    }

    pub fn auto_fit(&mut self, cx: &App) {
        let controller = self.controller.read(cx);
        let Some(doc) = controller.active_document(self.window_id) else {
            return;
        };
        let shown = &doc.columns.visible;
        for &source in shown {
            let mut chars = doc.column_name(source).chars().count();
            for row_ix in 0..doc.visible_row_count() {
                if let Some((source_row, fields)) = doc.visible_row(row_ix) {
                    let raw = fields.get(source).map(Vec::as_slice).unwrap_or(&[]);
                    let value = doc.cell_value(source_row, source, raw);
                    chars = chars.max(field_preview(value, 80).chars().count());
                }
            }
            self.widths.insert(
                source,
                px((chars.min(48) as f32 * 8.2 + 24.).clamp(76., 420.)),
            );
        }
        self.wrap_cache.clear();
    }

    /// Maps a rendered `(row, table_column)` to `(source_row, source_column)` if loaded.
    pub fn cell_at(&self, row: usize, column: usize, cx: &App) -> Option<(u64, usize)> {
        if column == 0 {
            return None;
        }
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        let source_col = *doc.columns.visible.get(column - 1)?;
        let (source_row, _) = loaded_row(doc, row)?;
        Some((source_row, source_col))
    }

    /// Maps a rendered `(row, table_column)` (for `column > 0`) to
    /// `(source_row, source_column, Option<raw_bytes>)`, where `None` indicates an absent/ragged field.
    pub fn cell_raw_value(
        &self,
        row: usize,
        column: usize,
        cx: &App,
    ) -> Option<(u64, usize, Option<Vec<u8>>)> {
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        let (source_row, source_col, raw) = borrowed_cell_raw(doc, row, column)?;
        Some((source_row, source_col, raw.map(<[u8]>::to_vec)))
    }

    /// Maps a rendered `table_column` (1-based) to its physical `source_column`.
    pub fn source_column_at(&self, column: usize, cx: &App) -> Option<usize> {
        if column == 0 {
            return None;
        }
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        doc.columns.visible.get(column - 1).copied()
    }

    /// Maps a physical `source_row` to its rendered `table_row` index (including under filters).
    pub fn display_row_for_source(&self, source_row: u64, cx: &App) -> Option<usize> {
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        if doc.filter_active() {
            doc.filtered_rows
                .iter()
                .position(|r| r.row == source_row)
                .map(|rel| (doc.filter_buffer_start as usize).saturating_add(rel))
        } else {
            usize::try_from(source_row.checked_sub(doc.data_start)?).ok()
        }
    }

    /// Maps a physical `(source_row, source_column)` to rendered `(table_row, table_column)` when visible.
    pub fn display_position_for_source(
        &self,
        source_row: u64,
        source_col: usize,
        cx: &App,
    ) -> Option<(usize, usize)> {
        let table_row = self.display_row_for_source(source_row, cx)?;
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        let table_col = doc
            .columns
            .visible
            .iter()
            .position(|&c| c == source_col)
            .map(|ix| ix + 1)?;
        Some((table_row, table_col))
    }

    /// Returns the source row index for rendered `table_row` if loaded.
    pub fn source_row_at(&self, row: usize, cx: &App) -> Option<u64> {
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        loaded_row(doc, row).map(|(source_row, _)| source_row)
    }

    fn gutter_label(&self, row: usize, cx: &App) -> Option<String> {
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        let (source_row, _) = loaded_row(doc, row)?;
        if let Some(global_row) = doc.global_data_row_number(source_row) {
            return Some(global_row.to_string());
        }
        Some((source_row + 1 - doc.data_start).to_string())
    }
}

fn gutter_width_for_max_row(max_ordinal: u64) -> f32 {
    let digits = max_ordinal.max(1).ilog10() as usize + 1;
    (digits as f32 * 9.5 + 28.0).clamp(58.0, 140.0)
}

fn document_gutter_width_px(doc: &Document) -> f32 {
    let mut max_source = doc
        .data_start
        .saturating_add(doc.available_data_rows().saturating_sub(1));
    if doc.filter_active() {
        if let Some(max_filtered) = doc.filtered_rows.iter().map(|r| r.row).max() {
            max_source = max_source.max(max_filtered);
        }
    } else if !doc.buffered_rows.is_empty() {
        let last_buffered = doc
            .buffer_start
            .saturating_add(doc.buffered_rows.len().saturating_sub(1) as u64);
        max_source = max_source.max(last_buffered);
    }
    let max_ordinal = doc
        .global_data_row_number(max_source)
        .unwrap_or_else(|| max_source.saturating_sub(doc.data_start).saturating_add(1))
        .max(1);
    gutter_width_for_max_row(max_ordinal)
}

fn borrowed_cell_raw(
    doc: &Document,
    row: usize,
    column: usize,
) -> Option<(u64, usize, Option<&[u8]>)> {
    if column == 0 {
        return None;
    }
    let source_col = *doc.columns.visible.get(column - 1)?;
    let (source_row, fields) = loaded_row(doc, row)?;
    let raw = if let Some(edited) = doc.cell_edits.get(&(source_row, source_col)) {
        Some(edited.as_slice())
    } else {
        fields.get(source_col).map(Vec::as_slice)
    };
    Some((source_row, source_col, raw))
}

fn loaded_row(doc: &Document, table_row: usize) -> Option<(u64, &[Vec<u8>])> {
    if doc.filter_active() {
        let rel = (table_row as u64).checked_sub(doc.filter_buffer_start)?;
        let index = usize::try_from(rel).ok()?;
        let found = doc.filtered_rows.get(index)?;
        Some((found.row, found.fields.as_slice()))
    } else {
        let source_row = doc.data_start.checked_add(table_row as u64)?;
        let rel = source_row.checked_sub(doc.buffer_start)?;
        let index = usize::try_from(rel).ok()?;
        let found = doc.buffered_rows.get(index)?;
        Some((source_row, found.fields.as_slice()))
    }
}

impl TableDelegate for Grid {
    fn columns_count(&self, cx: &App) -> usize {
        self.controller
            .read(cx)
            .active_document(self.window_id)
            .map_or(1, |doc| doc.columns.visible.len() + 1)
    }

    fn rows_count(&self, cx: &App) -> usize {
        self.controller
            .read(cx)
            .active_document(self.window_id)
            .map_or(0, |doc| {
                usize::try_from(doc.grid_total_rows()).unwrap_or(usize::MAX)
            })
    }

    fn column(&self, column: usize, cx: &App) -> Column {
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id);
        if column == 0 {
            let gutter_width = self.gutter_width_px(cx);
            return Column::new("source-row", "#")
                .width(px(gutter_width))
                .paddings(Edges::all(px(0.)))
                .fixed_left()
                .resizable(false)
                .movable(false)
                .selectable(false)
                .text_right();
        }
        let Some(doc) = doc else {
            return Column::new("empty", "").paddings(Edges::all(px(0.)));
        };
        let Some(&source) = doc.columns.visible.get(column - 1) else {
            return Column::new(format!("missing-{column}"), "").paddings(Edges::all(px(0.)));
        };
        let selected = doc.selected_columns.contains(&source);
        let pinned = doc.columns.is_pinned(source);
        let title = if selected {
            format!("✓ {}", doc.column_name(source))
        } else {
            doc.column_name(source)
        };
        let mut col = Column::new(format!("source-{source}"), title)
            .width(self.widths.get(&source).copied().unwrap_or(px(124.)))
            .paddings(Edges::all(px(0.)))
            .min_width(px(60.))
            .max_width(px(900.));
        if pinned {
            col = col.fixed_left();
        }
        col
    }

    fn cell_label(&self, row: usize, column: usize, cx: &App) -> Option<SharedString> {
        if column == 0 {
            let value = self.gutter_label(row, cx)?;
            if value.is_empty() {
                return None;
            }
            let bookmarked = self.source_row_at(row, cx).is_some_and(|src_row| {
                self.controller
                    .read(cx)
                    .active_document(self.window_id)
                    .is_some_and(|doc| doc.bookmarks.contains_row(src_row))
            });
            return Some(if bookmarked {
                format!("Row {value}, bookmarked").into()
            } else {
                format!("Row {value}").into()
            });
        }
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        let (_, source_col, raw_opt) = borrowed_cell_raw(doc, row, column)?;
        let header = doc.column_name(source_col);
        let Some(raw) = raw_opt else {
            return Some(format!("{header}: Field is absent from this row.").into());
        };
        let preview = field_preview(raw, MAX_GRID_TEXT_CHARS.min(240));
        if preview.is_empty() {
            Some(format!("{header}: empty").into())
        } else if classify_cell(Some(raw)) == SemanticClass::NullLiteral {
            Some(format!("{header}: {preview} (literal NULL)").into())
        } else {
            Some(format!("{header}: {preview}").into())
        }
    }

    fn render_th(
        &mut self,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let (wrap_active, pinned_count) = {
            let controller = self.controller.read(cx);
            (
                controller.effective_word_wrap(self.window_id).is_active(),
                controller
                    .active_document(self.window_id)
                    .map_or(0, |d| d.columns.pinned_count()),
            )
        };
        let pad_x = if wrap_active {
            GRID_CELL_PAD_X_WRAP_PX
        } else {
            GRID_CELL_PAD_X_SINGLE_PX
        };
        let right_divider = column_right_divider(column, pinned_count);
        if column == 0 {
            let name = self.column(column, cx).name.clone();
            let mut gutter = div()
                .id("grid-th-row-num")
                .relative()
                .size_full()
                .pl(px(pad_x))
                .flex()
                .items_center()
                .justify_end()
                .child(name);
            // DataTable's `render_th` adds `pr(pad_x)` around the delegate when `Column::paddings`
            // is zeroed, and omits a resize handle on non-resizable col 0. When columns are pinned,
            // paint the 1 px gutter divider at the exact column right edge (`right(-pad_x)`).
            if right_divider == VerticalDivider::Hairline {
                gutter = gutter.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(-pad_x))
                        .w(px(right_divider.width_px()))
                        .bg(cx.theme().table_row_border),
                );
            }
            return gutter;
        }
        let source_col = self.source_column_at(column, cx);
        let (selected, pinned, header_name, header_len, tokens, show_all) = {
            let controller = self.controller.read(cx);
            let tokens = controller.active_palette();
            let show_all = controller.show_all_whitespace();
            let doc = controller.active_document(self.window_id);
            let selected = source_col
                .is_some_and(|src| doc.is_some_and(|doc| doc.selected_columns.contains(&src)));
            let pinned =
                source_col.is_some_and(|src| doc.is_some_and(|d| d.columns.is_pinned(src)));
            let header_name = source_col
                .and_then(|src| doc.map(|d| d.column_name(src)))
                .unwrap_or_default();
            let header_len =
                source_col.and_then(|src| doc.and_then(|d| d.header_value(src).map(<[u8]>::len)));
            (selected, pinned, header_name, header_len, tokens, show_all)
        };

        let (rendered, indicated, pending, tooltip_text) =
            if let (Some(src_col), Some(raw_len)) = (source_col, header_len) {
                let win_id = self.window_id;
                let summary = self.controller.update(cx, |controller, _| {
                    controller.inspect_header_whitespace(win_id, src_col, raw_len)
                });
                let controller = self.controller.read(cx);
                if let Some(raw) = controller
                    .active_document(win_id)
                    .and_then(|d| d.header_value(src_col))
                {
                    let rendered = render_whitespace(raw, summary, show_all, 120);
                    let indicated =
                        summary.is_some_and(|s| s.indicated(show_all)) || rendered.visible_marks;
                    let pending = summary.is_none() && !raw.is_empty();
                    let tip = (indicated || pending)
                        .then(|| controller.whitespace_explanation(win_id, summary));
                    (Some(rendered), indicated, pending, tip)
                } else {
                    (None, false, false, None)
                }
            } else {
                (None, false, false, None)
            };

        let mut header_inner = div()
            .size_full()
            .pl(px(pad_x))
            .flex()
            .items_center()
            .gap_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .cursor_pointer()
            .text_color(if selected {
                cx.theme().primary
            } else {
                cx.theme().foreground
            });

        if selected {
            header_inner = header_inner.child(div().flex_shrink_0().child("✓"));
        }

        if pinned {
            header_inner = header_inner.child(
                div()
                    .flex_shrink_0()
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(3.))
                    .bg(rgb(tokens.selection.to_rgb_hex()))
                    .text_size(px(10.))
                    .text_color(rgb(tokens.accent_text.to_rgb_hex()))
                    .child("PIN"),
            );
        }

        let text_el = div().flex_1().min_w_0().overflow_hidden().text_ellipsis();
        header_inner = if let Some(rendered) = rendered {
            header_inner.child(
                text_el.child(rendered.into_styled_text(rgb(tokens.mark.to_rgb_hex()).into())),
            )
        } else {
            header_inner.child(text_el.child(header_name))
        };

        let mut header = div()
            .id(("grid-th", column))
            .relative()
            .size_full()
            .child(header_inner);

        if right_divider == VerticalDivider::PinnedBoundary {
            // Paint the 2 px pinned-column boundary flush with the column's right edge
            // (accounting for DataTable's outer `pr(pad_x)` wrapper in `render_th`),
            // matching the preamble and body 2 px `border_r_2` separator pixel-for-pixel.
            header = header.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-pad_x))
                    .w(px(right_divider.width_px()))
                    .bg(cx.theme().border),
            );
        }

        if indicated {
            header = header.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .w(px(5.))
                    .h(px(5.))
                    .rounded_full()
                    .bg(rgb(tokens.indicator_fill.to_rgb_hex())),
            );
        } else if pending {
            header = header.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .w(px(5.))
                    .h(px(5.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(tokens.mark.to_rgb_hex())),
            );
        }

        if let Some(tip) = tooltip_text {
            header = header.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        }

        if let Some(src_col) = source_col {
            let controller = self.controller.clone();
            let win_id = self.window_id;
            let on_action_left = self.on_action.clone();
            let on_action_right = self.on_action.clone();
            header = header
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    if event.click_count == 2 {
                        (on_action_left)(
                            GridAction::RenameHeader {
                                source_col: src_col,
                            },
                            window,
                            cx,
                        );
                        return;
                    }
                    let shift = event.modifiers.shift;
                    let toggle = event.modifiers.platform || event.modifiers.control;
                    controller.update(cx, |controller, cx| {
                        controller.select_column_active(win_id, src_col, shift, toggle, cx);
                    });
                })
                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    cx.stop_propagation();
                    (on_action_right)(
                        GridAction::ColumnContextMenu {
                            source_col: src_col,
                            position: event.position,
                        },
                        window,
                        cx,
                    );
                });
        }
        header
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let (tokens, show_all, wrap_active, semantic_tinting) = {
            let controller = self.controller.read(cx);
            (
                controller.active_palette(),
                controller.show_all_whitespace(),
                controller.effective_word_wrap(self.window_id).is_active(),
                controller.semantic_tinting_enabled(),
            )
        };
        if self.frame_ended.replace(false) {
            self.row_scroll_start.set(None);
            if wrap_active {
                self.frame_budget.reset();
            }
        }
        if !self.frame_end_scheduled.replace(true) {
            let frame_ended = self.frame_ended.clone();
            let frame_end_scheduled = self.frame_end_scheduled.clone();
            window.defer(cx, move |_, _| {
                frame_ended.set(true);
                frame_end_scheduled.set(false);
            });
        }
        let src_row_opt = self.source_row_at(row, cx);
        let src_col_opt = self.source_column_at(column, cx);
        let (
            row_selected,
            row_bookmarked,
            col_selected,
            range_selected,
            pinned_count,
            scrolling_budget,
        ) = {
            let controller = self.controller.read(cx);
            let doc = controller.active_document(self.window_id);
            let row_sel =
                src_row_opt.is_some_and(|r| doc.is_some_and(|d| d.is_table_row_selected(row, r)));
            let row_bm = column == 0
                && src_row_opt.is_some_and(|r| doc.is_some_and(|d| d.bookmarks.contains_row(r)));
            let col_sel =
                src_col_opt.is_some_and(|c| doc.is_some_and(|d| d.selected_columns.contains(&c)));
            let range_sel = column > 0
                && doc.is_some_and(|d| {
                    d.active_cell_range()
                        .is_some_and(|range| range.contains(row as u64, column - 1))
                });
            let pinned_count = doc.map_or(0, |d| d.columns.pinned_count());
            let scrolling_budget = doc.map_or(quarry_workbench::MAX_VISIBLE_COLUMNS_BUDGET, |d| {
                d.columns.scrolling_paint_budget()
            });
            (
                row_sel,
                row_bm,
                col_sel,
                range_sel,
                pinned_count,
                scrolling_budget,
            )
        };

        let mut cell = div()
            .id(("grid-cell", row * 1024 + column))
            .relative()
            .size_full()
            .flex()
            .gap_1()
            .overflow_hidden()
            .text_size(px(quarry_workbench::GRID_FONT_SIZE))
            .font_features(tabular_font_features())
            .text_color(if column == 0 {
                if row_selected {
                    rgb(tokens.on_accent.to_rgb_hex()).into()
                } else {
                    rgb(tokens.accent_text.to_rgb_hex()).into()
                }
            } else {
                cx.theme().foreground
            });
        cell = if wrap_active {
            cell.px(px(GRID_CELL_PAD_X_WRAP_PX))
                .py(px(GRID_CELL_PAD_Y_WRAP_PX))
                .items_start()
        } else {
            cell.px(px(GRID_CELL_PAD_X_SINGLE_PX))
                .py(px(GRID_CELL_PAD_Y_SINGLE_PX))
                .items_center()
                .whitespace_nowrap()
                .text_ellipsis()
        };
        cell = match column_right_divider(column, pinned_count) {
            VerticalDivider::PinnedBoundary => cell.border_r_2().border_color(cx.theme().border),
            VerticalDivider::GutterBoundary => cell.border_r_1().border_color(cx.theme().border),
            VerticalDivider::Hairline => {
                cell.border_r_1().border_color(cx.theme().table_row_border)
            }
        };

        if column == 0 {
            if row_selected {
                cell = cell.bg(rgb(tokens.selection_strong.to_rgb_hex()));
            }
            if let Some(src_row) = src_row_opt {
                let controller = self.controller.clone();
                let win_id = self.window_id;
                let on_action_right = self.on_action.clone();
                let gutter_mouse_row = self.gutter_mouse_row.clone();
                cell = cell
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                        gutter_mouse_row.set(Some(row));
                        let shift = event.modifiers.shift;
                        let toggle = event.modifiers.platform || event.modifiers.control;
                        controller.update(cx, |controller, cx| {
                            controller.select_row_active(win_id, src_row, shift, toggle, cx);
                        });
                    })
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        cx.stop_propagation();
                        (on_action_right)(
                            GridAction::RowContextMenu {
                                table_row: row,
                                source_row: src_row,
                                position: event.position,
                            },
                            window,
                            cx,
                        );
                    });
            }
            if row_bookmarked {
                let mut dot = div()
                    .w(px(6.))
                    .h(px(6.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(if row_selected {
                        tokens.on_accent.to_rgb_hex()
                    } else {
                        tokens.accent_text.to_rgb_hex()
                    }));
                if wrap_active {
                    dot = dot.mt(px(6.));
                }
                cell = cell.child(dot);
            }
            let text = self.gutter_label(row, cx).unwrap_or_default();
            return cell.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_right()
                    .child(text),
            );
        }

        if row_selected || col_selected || range_selected {
            cell = cell.bg(rgb(tokens.selection.to_rgb_hex()));
        }

        let on_action_shift = self.on_action.clone();
        let shift_cell_mouse = self.shift_cell_mouse.clone();
        cell = cell.on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if event.modifiers.shift {
                shift_cell_mouse.set(Some((row, column)));
                (on_action_shift)(
                    GridAction::ShiftSelectCell {
                        table_row: row,
                        table_col: column,
                    },
                    window,
                    cx,
                );
            }
        });

        if column > pinned_count {
            let scroll_ix = column - 1 - pinned_count;
            let first_scroll = match self.row_scroll_start.get() {
                Some((r, first)) if r == row => first.min(scroll_ix),
                _ => scroll_ix,
            };
            self.row_scroll_start.set(Some((row, first_scroll)));
            if scroll_ix >= first_scroll.saturating_add(scrolling_budget) {
                return cell.child(div().flex_1().min_w_0());
            }
        }

        let cell_meta = {
            let controller = self.controller.read(cx);
            controller
                .active_document(self.window_id)
                .and_then(|doc| borrowed_cell_raw(doc, row, column))
                .map(|(src_row, src_col, raw)| (src_row, src_col, raw.map(<[u8]>::len)))
        };

        if let Some((src_row, src_col, raw_len_opt)) = cell_meta {
            let on_action_right = self.on_action.clone();
            cell = cell.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                (on_action_right)(
                    GridAction::CellContextMenu {
                        table_row: row,
                        table_col: column,
                        source_row: src_row,
                        source_col: src_col,
                        position: event.position,
                    },
                    window,
                    cx,
                );
            });

            let Some(raw_len) = raw_len_opt else {
                // Absent/ragged field in this row: show clear hover tooltip distinguishing it from empty.
                let absent_tip = "This row has no cell in this file column.".to_owned();
                return cell
                    .tooltip(move |window, cx| Tooltip::new(absent_tip.clone()).build(window, cx))
                    .child(div().flex_1().min_w_0());
            };

            let win_id = self.window_id;
            let summary = self.controller.update(cx, |controller, _| {
                controller.inspect_cell_whitespace(win_id, src_row, src_col, raw_len)
            });

            let col_width_px = self.width_for_source_col(src_col);
            let wrap_cache = &mut self.wrap_cache;
            let semantic_cache = &mut self.semantic_cache;
            let frame_budget = &mut self.frame_budget;
            let rendered_cell = {
                let controller = self.controller.read(cx);
                controller.active_document(win_id).and_then(|doc| {
                    let (_, _, raw_opt) = borrowed_cell_raw(doc, row, column)?;
                    let raw = raw_opt?;
                    let numeric_cell = source_looks_numeric(raw);
                    let semantic_class = if semantic_tinting {
                        semantic_cache.get_or_classify(
                            src_row,
                            src_col,
                            doc.semantic_generation(),
                            Some(raw),
                        )
                    } else {
                        SemanticClass::Plain
                    };
                    let wrapped_metrics = if wrap_active {
                        let cache_key = RowWrapCacheKey {
                            row: src_row,
                            source_generation: doc.instance_id,
                            edit_revision: doc.edit_revision,
                            show_all_whitespace: show_all,
                            font_size_tenths: (GRID_FONT_SIZE * 10.0) as u16,
                            width_fingerprint: 0,
                        };
                        wrap_cache.get_or_measure_cell(
                            cache_key,
                            src_col,
                            col_width_px,
                            GRID_FONT_SIZE,
                            raw,
                            frame_budget,
                        )
                    } else {
                        None
                    };
                    let allow_wrap_cell = wrapped_metrics.is_some();
                    let max_chars = wrapped_metrics
                        .map(|m| m.display_char_budget)
                        .unwrap_or_else(|| MAX_GRID_TEXT_CHARS.min(240));
                    let rendered = render_whitespace(raw, summary, show_all, max_chars);
                    let invalid_utf8 =
                        summary.map_or(rendered.prefix_invalid_utf8, |s| s.invalid_utf8);
                    let indicated =
                        summary.is_some_and(|s| s.indicated(show_all)) || rendered.visible_marks;
                    let pending = summary.is_none() && !raw.is_empty();
                    let ws_tip = (indicated || pending)
                        .then(|| controller.whitespace_explanation(win_id, summary));
                    // Fast zero-allocation eligibility check on paint; format detection and preview
                    // materialization run lazily inside `.tooltip(...)` only if the user hovers.
                    let can_hover_peek =
                        quarry_workbench::needs_hover_peek(raw, col_width_px, GRID_FONT_SIZE);
                    Some((
                        allow_wrap_cell,
                        numeric_cell,
                        semantic_class,
                        rendered,
                        invalid_utf8,
                        indicated,
                        pending,
                        ws_tip,
                        can_hover_peek,
                    ))
                })
            };

            let Some((
                allow_wrap_cell,
                numeric_cell,
                semantic_class,
                rendered,
                invalid_utf8,
                indicated,
                pending,
                ws_tip,
                can_hover_peek,
            )) = rendered_cell
            else {
                return cell.child(div().flex_1().min_w_0());
            };

            let mut text_div = div().flex_1().min_w_0().overflow_hidden().text_ellipsis();
            if allow_wrap_cell {
                text_div = text_div
                    .whitespace_normal()
                    .line_clamp(MAX_WRAPPED_LINES)
                    .line_height(px(WRAPPED_LINE_HEIGHT_PX));
            } else {
                text_div = text_div.whitespace_nowrap();
            }
            if numeric_cell {
                text_div = text_div.text_right();
            }
            if semantic_tinting && let Some(tint_color) = semantic_class.text_color(&tokens) {
                text_div = text_div.text_color(rgb(tint_color.to_rgb_hex()));
            }
            cell = cell.child(
                text_div.child(rendered.into_styled_text(rgb(tokens.mark.to_rgb_hex()).into())),
            );

            if indicated {
                cell = cell.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(4.))
                        .w(px(5.))
                        .h(px(5.))
                        .rounded_full()
                        .bg(rgb(tokens.indicator_fill.to_rgb_hex())),
                );
            } else if pending {
                cell = cell.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(4.))
                        .w(px(5.))
                        .h(px(5.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(tokens.mark.to_rgb_hex())),
                );
            }

            if can_hover_peek || invalid_utf8 || indicated || pending {
                let tip_controller = self.controller.clone();
                let tip_win = self.window_id;
                cell = cell.tooltip(move |window, cx| {
                    let mut sections = Vec::new();
                    if can_hover_peek {
                        let controller = tip_controller.read(cx);
                        if let Some(doc) = controller.active_document(tip_win)
                            && let Some(raw) = doc.effective_cell(src_row, src_col)
                            && let Some(peek) = quarry_workbench::build_hover_peek(
                                raw,
                                col_width_px,
                                GRID_FONT_SIZE,
                            )
                        {
                            let shortcut = if cfg!(target_os = "macos") {
                                "⌘I"
                            } else {
                                "Ctrl+I"
                            };
                            let is_selected = doc.selection
                                == Some(quarry_workbench::GridSelection::Cell {
                                    row: src_row,
                                    column: src_col,
                                });
                            let hint = if is_selected {
                                format!("Press {shortcut} to inspect")
                            } else {
                                format!("Click & press {shortcut} (or right-click → Inspect Cell)")
                            };
                            sections.push(format!(
                                "{} · {} bytes · {hint}\n{}",
                                peek.format.label(),
                                peek.total_bytes,
                                peek.preview_text
                            ));
                        }
                    }
                    if invalid_utf8 {
                        sections
                            .push("This cell is not valid UTF-8 and cannot be edited.".to_owned());
                    }
                    if let Some(ws) = ws_tip.as_ref() {
                        sections.push(ws.clone());
                    }
                    let tip = sections.join("\n\n");
                    Tooltip::new(tip).build(window, cx)
                });
            }
        } else {
            cell = cell.child(div().flex_1().min_w_0());
        }
        cell
    }

    fn visible_rows_changed(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let prev_start = self.visible_rows.start;
        self.visible_rows = range.clone();
        let window_id = self.window_id;
        self.controller.update(cx, |controller, cx| {
            let (is_watching, total_rows) = controller
                .active_document(window_id)
                .map_or((false, 0), |doc| {
                    (doc.is_live_watching(), doc.grid_total_rows())
                });
            if is_watching {
                let at_bottom = total_rows == 0 || (range.end as u64) >= total_rows;
                if at_bottom {
                    let _ = controller.set_live_watch_tail_follow_active(window_id, true, cx);
                } else if range.start < prev_start {
                    let _ = controller.set_live_watch_tail_follow_active(window_id, false, cx);
                }
            }
            let skip_for_in_flight_tail = controller
                .scheduler()
                .active_document(window_id)
                .is_some_and(|doc_id| {
                    controller.has_live_watch_tail_read_in_flight(doc_id)
                        && controller
                            .active_document(window_id)
                            .is_some_and(|doc| doc.is_live_watching() && doc.live_watch_tail_follow)
                });
            if skip_for_in_flight_tail {
                if let Some(doc) = controller.active_document_mut(window_id) {
                    let new_visible = range.len().max(1);
                    if new_visible > doc.visible_rows {
                        doc.live_watch_viewport_dirty = true;
                    }
                    doc.visible_rows = new_visible;
                }
                return;
            }
            controller.request_viewport_rows(window_id, range.start as u64, range.len().max(1), cx);
        });
    }

    fn visible_columns_changed(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let budget = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .map_or(quarry_workbench::MAX_VISIBLE_COLUMNS_BUDGET, |doc| {
                doc.columns.scrolling_paint_budget()
            });
        let end = range.end.min(range.start.saturating_add(budget));
        self.visible_columns = range.start..end;
        self.row_scroll_start.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::gutter_width_for_max_row;

    #[test]
    fn gutter_width_scales_with_row_ordinal_digits_and_clamps() {
        assert_eq!(gutter_width_for_max_row(0), 58.0);
        assert_eq!(gutter_width_for_max_row(1), 58.0);
        assert_eq!(gutter_width_for_max_row(999), 58.0);
        assert_eq!(gutter_width_for_max_row(1_000), 66.0);
        assert_eq!(gutter_width_for_max_row(15_000), 75.5);
        assert_eq!(gutter_width_for_max_row(999_999), 85.0);
        assert_eq!(gutter_width_for_max_row(1_000_000), 94.5);
        assert_eq!(gutter_width_for_max_row(50_000_001), 104.0);
        assert_eq!(gutter_width_for_max_row(72_000_000), 104.0);
        assert_eq!(gutter_width_for_max_row(100_000_000), 113.5);
        assert_eq!(gutter_width_for_max_row(1_000_000_000), 123.0);
        assert_eq!(gutter_width_for_max_row(u64::MAX), 140.0);
    }
}
