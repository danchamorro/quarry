mod cell_inspector;
mod command_palette;
mod find_bar;
mod grid;
mod json_dialog;
#[cfg(any(test, all(target_os = "linux", target_arch = "aarch64")))]
mod linux_venus;
mod menus;
mod operations;
mod panels;
mod query_bar;
mod section_modal;
#[cfg(target_os = "macos")]
mod sparkle_macos;
mod split_dialog;
mod updates_ui;
mod whitespace_ui;
mod window_chrome;
mod workbench;
mod workflows_ui;

#[cfg(test)]
mod ui_tests;

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// App-wide monotonic clipboard generation shared across all windows and clipboard writers in
/// the same GPUI `App` so a slower background Smart Copy can never overwrite a newer explicit
/// copy, while parallel `#[gpui::test]` app contexts remain isolated.
#[derive(Default)]
struct AppClipboardGeneration(u64);

impl gpui::Global for AppClipboardGeneration {}

pub(crate) fn bump_clipboard_generation(cx: &mut App) -> u64 {
    let next = cx
        .try_global::<AppClipboardGeneration>()
        .map_or(1, |g| g.0)
        .wrapping_add(1);
    cx.set_global(AppClipboardGeneration(next));
    next
}

fn current_clipboard_generation(cx: &App) -> u64 {
    cx.try_global::<AppClipboardGeneration>().map_or(1, |g| g.0)
}

/// Compact fingerprint of the current OS clipboard contents (without retaining payload bytes)
/// so an in-flight background Smart Copy detects external-application clipboard changes and
/// never overwrites newer user-copied content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClipboardFingerprint {
    entry_count: usize,
    total_bytes: usize,
    hash_a: u64,
    hash_b: u64,
}

fn clipboard_fingerprint(cx: &App) -> Option<ClipboardFingerprint> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let item = cx.read_from_clipboard()?;
    let entries = item.entries();
    let mut hasher_a = DefaultHasher::new();
    let mut hash_b: u64 = 0xcbf2_9ce4_8422_2325;
    let mix_fnv = |state: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *state ^= u64::from(b);
            *state = state.wrapping_mul(0x0100_0000_01b3);
        }
    };
    let mut total_bytes = 0usize;
    entries.len().hash(&mut hasher_a);
    for entry in entries {
        match entry {
            ClipboardEntry::String(s) => {
                0u8.hash(&mut hasher_a);
                let text = s.text().as_bytes();
                text.len().hash(&mut hasher_a);
                text.hash(&mut hasher_a);
                mix_fnv(&mut hash_b, &[0u8]);
                mix_fnv(&mut hash_b, text);
                total_bytes = total_bytes.saturating_add(text.len());
            }
            ClipboardEntry::Image(img) => {
                1u8.hash(&mut hasher_a);
                img.format.hash(&mut hasher_a);
                img.bytes.len().hash(&mut hasher_a);
                img.bytes.hash(&mut hasher_a);
                mix_fnv(&mut hash_b, &[1u8]);
                mix_fnv(&mut hash_b, &img.bytes);
                total_bytes = total_bytes.saturating_add(img.bytes.len());
            }
            ClipboardEntry::ExternalPaths(paths) => {
                2u8.hash(&mut hasher_a);
                paths.paths().len().hash(&mut hasher_a);
                mix_fnv(&mut hash_b, &[2u8]);
                for path in paths.paths() {
                    let bytes = path.as_os_str().as_encoded_bytes();
                    bytes.len().hash(&mut hasher_a);
                    bytes.hash(&mut hasher_a);
                    mix_fnv(&mut hash_b, bytes);
                    total_bytes = total_bytes.saturating_add(bytes.len());
                }
            }
        }
    }
    Some(ClipboardFingerprint {
        entry_count: entries.len(),
        total_bytes,
        hash_a: hasher_a.finish(),
        hash_b,
    })
}

#[cfg(target_os = "macos")]
const APP_ID: &str = "io.github.danchamorro.quarry";

#[cfg(not(target_os = "macos"))]
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::{
    base::actions::{
        Cancel as TableCancel, SelectDown, SelectFirst, SelectLast, SelectNextColumn,
        SelectPageDown, SelectPageUp, SelectPrevColumn, SelectUp,
    },
    component::{
        ActiveTheme, Disableable, Root, Sizable, Size, Theme, ThemeMode, WindowExt,
        button::{Button, ButtonVariants},
        input::{
            Copy as InputCopy, Cut as InputCut, IndentInline, Input, InputEvent, InputState,
            OutdentInline, Textarea, TextareaState,
        },
        menu::{PopupMenu, PopupMenuItem},
        table::{DataTable, TableEvent, TableState},
    },
    prelude::*,
    *,
};
use quarry_core::{
    BoundaryTrust, CaseSensitivity, Encoding, OpenOptions, ProcessMemorySample, WatchAlert,
};
use quarry_workbench::{
    AppMessage, CommandId, CursorMotion, DisplayCellCoord, DocumentId, EffectiveWordWrap,
    FailedOpen, GridKeyModifiers, GridSelection, MAX_COPY_BYTES, MessageSeverity, ResidencyState,
    ResolvedTheme, SINGLE_LINE_ROW_HEIGHT_PX, SmartCopyError, SmartCopyFormat, ThemeAppearance,
    ThemePreference, VIM_GG_TIMEOUT, VimAction, VimKeyState, VolumeSpaceSample,
    WRAPPED_ROW_HEIGHT_PX, WindowId, compressed::uncompressed_name,
    conflicts_with_voiceover_or_shortcut, format_bytes, group_digits, step_adjacent_cell,
    step_display_cursor,
};

use cell_inspector::{CellInspector, CellInspectorEvent};
use command_palette::{CommandPalette, CommandPaletteEvent, PaletteOpenMode};
use find_bar::{FindBar, FindBarEvent};
use grid::{Grid, GridAction, GridActionCallback};
use menus::{
    AboutQuarry, CheckForUpdates, CleanupColumns, ClearBookmarks, CloseTab, CloseWindow,
    CombineColumns, CombineFiles, CopyAsCsv, CopyAsJson, CopyAsMarkdown, CopyAsSqlIn, CopyAsTsv,
    CopySelection, DeleteSelectedColumns, DeleteSelectedRows, DiscardChanges, EditCell,
    ExportFiltered, ExportJson, FindDuplicates, FindNext, FindPrevious, FindText, GoToRowOrColumn,
    InsertColumns, InsertRows, InspectFile, JoinFiles, MenuCheckState, MoveColumns,
    MoveTabToNewWindow, NewWindow, NextBookmark, NextTab, OpenCommandPalette, OpenContextMenu,
    OpenFile, OpenIso88591, OpenKeybindings, OpenSection, OpenUtf8, OpenUtf16Be, OpenUtf16Le,
    OpenWindows1252, PauseResumeIndexing, PinSelectedColumn, PreviousBookmark, PreviousTab,
    QUARRY_KEY_CONTEXT, QuitApp, RedoEdit, ReloadFromDisk, RenameHeader, ReplaceText, SaveAsFile,
    SaveAsUtf8, SaveFile, ShowAllWhitespace, SortRows, SplitColumn, SplitFile, TemporaryStorage,
    ThemeCustom, ThemeDark, ThemeLight, ThemeMenuSelection, ThemeOmarchy, ThemeSystem,
    ToggleBookmark, ToggleBookmarks, ToggleCellInspector, ToggleColumns, ToggleFilters,
    ToggleFocusMode, ToggleLiveWatch, ToggleQueryBar, ToggleSemanticTinting, ToggleVimMotions,
    ToggleWordWrap, UndoEdit, UnpinAllColumns, UnpinSelectedColumn, UpdateSettings,
    VerifySectionBoundary, apply_keymap_bindings, encoding_label, install_menus, sync_menus,
};

/// Minimum desktop window size (`860 x 540`) matching Focus Mode's >= 95% data viewport guarantee.
const MIN_WINDOW_WIDTH_PX: f32 = 860.0;
const MIN_WINDOW_HEIGHT_PX: f32 = 540.0;

/// Compact column header row height in Focus Mode so data viewport height stays >= 95%
/// of drawable content height even at minimum window size (`860 x 540`: `(540 - 26) / 540 = 95.19%`).
const FOCUS_MODE_HEADER_ROW_HEIGHT_PX: f32 = 26.0;
const FROZEN_PREAMBLE_ROW_HEIGHT_PX: f32 = 24.0;
use panels::{PanelEvent, Panels, Tool};
use query_bar::{QueryBar, QueryBarEvent};
use workbench::{
    CloseReviewAction, DocumentSnapshot, DuplicatePreviewInfo, LiveWatchUiSnapshot, MAX_EDIT_BYTES,
    WorkbenchController, WorkflowDialogKind,
};

const ROW_INPUT_MIN_DIGITS: usize = 10;
const ROW_INPUT_DIGIT_WIDTH_PX: f32 = 8.5;
const ROW_INPUT_CHROME_PX: f32 = 24.0;
const ROW_INPUT_MAX_WIDTH_PX: f32 = 168.0;

pub(crate) fn row_input_width_px(available_rows: u64, typed_chars: usize) -> f32 {
    let available_digits = available_rows.max(1).ilog10() as usize + 1;
    let target_digits = available_digits.max(typed_chars).max(ROW_INPUT_MIN_DIGITS);
    (target_digits as f32 * ROW_INPUT_DIGIT_WIDTH_PX + ROW_INPUT_CHROME_PX)
        .ceil()
        .min(ROW_INPUT_MAX_WIDTH_PX)
}

pub(crate) fn format_duplicate_preview_banner(preview: &DuplicatePreviewInfo) -> String {
    format!(
        "Found {} extra duplicate row{} ({} unique of {} total).",
        group_digits(preview.duplicate_rows),
        if preview.duplicate_rows == 1 { "" } else { "s" },
        group_digits(preview.unique_rows),
        group_digits(preview.total_rows),
    )
}

pub struct QuarryWindow {
    window_id: WindowId,
    controller: Entity<WorkbenchController>,
    focus_handle: FocusHandle,
    #[cfg(not(target_os = "macos"))]
    menu_bar: Entity<AppMenuBar>,
    table: Entity<TableState<Grid>>,
    panels: Entity<Panels>,
    find_bar: Entity<FindBar>,
    query_bar: Entity<QueryBar>,
    cell_inspector: Entity<CellInspector>,
    command_palette: Entity<CommandPalette>,
    row_input: Entity<InputState>,
    last_row_input_width_px: f32,
    vim_state: VimKeyState,
    vim_timeout_task: Option<Task<()>>,
    pending_tab_advance: Option<bool>,
    pending_tab_advance_after_filter: Option<PendingTabAdvance>,
    pending_display_cursor: Option<PendingDisplayCursor>,
    suppress_table_selection_depth: usize,
    last_synced_doc: Option<(DocumentId, u64)>,
    last_headers: Vec<String>,
    last_shown_columns: Vec<usize>,
    last_pinned_columns: Vec<usize>,
    last_row_gutter_anchor: Option<u64>,
    last_word_wrap_active: bool,
    last_word_wrap_auto_disabled_doc: Option<(DocumentId, u64)>,
    last_live_watch_rows: Option<(DocumentId, u64)>,
    last_live_watch_tail_follow: bool,
    focus_mode: bool,
    last_menu_state: MenuCheckState,
    confirming: bool,
    editing: bool,
    editor_status: Option<Entity<CellEditStatus>>,
    grid_context_menu: Option<ActiveGridContextMenu>,
    copy_generation: u64,
    active_copy_cancel: Option<Arc<AtomicBool>>,
    active_copy_task: Option<Task<()>>,
    #[cfg(test)]
    smart_copy_limit_override: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

struct ActiveGridContextMenu {
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    _dismiss_sub: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingDisplayCursor {
    doc_id: DocumentId,
    view_revision: u64,
    selection_revision: u64,
    display_row: usize,
    source_col: usize,
    range_anchor: Option<DisplayCellCoord>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingTabAdvance {
    doc_id: DocumentId,
    source_row: u64,
    source_col: usize,
    forward: bool,
    fallback_display_row: usize,
}

#[derive(Default)]
struct CellEditStatus {
    error: Option<String>,
}

/// Refreshes `TableState` columns while keeping `Grid::refreshed_columns` synchronized with the
/// exact source-column order currently represented by `table.col_groups[1..]`. When
/// `preserve_live_widths` is true, any live uncommitted widths (such as an active resize drag)
/// are snapshotted against that exact prior table order before rebuilding `col_groups`.
fn refresh_grid_table(
    table: &mut TableState<Grid>,
    preserve_live_widths: bool,
    cx: &mut Context<TableState<Grid>>,
) {
    if preserve_live_widths {
        let prev_shown = table.delegate().refreshed_columns().to_vec();
        let prev_col_count = prev_shown.len() + 1;
        if !prev_shown.is_empty() && table.col_width(prev_col_count).is_none() {
            let live_widths: Vec<Pixels> = (0..prev_col_count)
                .filter_map(|ix| table.col_width(ix))
                .collect();
            if live_widths.len() == prev_col_count {
                table
                    .delegate_mut()
                    .sync_live_widths_for_columns(&prev_shown, &live_widths);
            }
        }
    }
    table.refresh(cx);
    let current_shown = table.delegate().columns(cx);
    table.delegate_mut().set_refreshed_columns(current_shown);
}

impl QuarryWindow {
    fn new(
        window_id: WindowId,
        controller: Entity<WorkbenchController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        #[cfg(not(target_os = "macos"))]
        let menu_bar = AppMenuBar::new(cx);
        let grid_weak = cx.weak_entity();
        let on_grid_action: GridActionCallback = Rc::new(move |action, window, cx| {
            let _ = grid_weak.update(cx, |this, cx| {
                this.handle_grid_action(action, window, cx);
            });
        });
        let table = cx.new(|cx| {
            TableState::new(
                Grid::new(controller.clone(), window_id, on_grid_action),
                window,
                cx,
            )
            .cell_selectable(true)
            .row_header(false)
            .select_on_modifier_click(false)
            .col_movable(false)
            .loop_selection(false)
        });
        let format_profiles = controller.read(cx).format_profiles().cloned();
        let panels = cx.new(|cx| Panels::new(format_profiles, window, cx));
        let find_bar = cx.new(|cx| FindBar::new(controller.clone(), window_id, window, cx));
        let query_bar = cx.new(|cx| QueryBar::new(controller.clone(), window_id, window, cx));
        let cell_inspector = cx.new(|cx| CellInspector::new(controller.clone(), window_id, cx));
        let command_palette =
            cx.new(|cx| CommandPalette::new(controller.clone(), window_id, window, cx));
        let row_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
        let initial_appearance = window_appearance_to_theme(window.appearance());
        if let Some(resolved) =
            controller.update(cx, |c, cx| c.sync_system_appearance(initial_appearance, cx))
        {
            apply_resolved_theme(&resolved, cx);
        }
        let subscriptions = vec![
            cx.observe_window_appearance(window, |this, window, cx| {
                let appearance = window_appearance_to_theme(window.appearance());
                if let Some(resolved) = this
                    .controller
                    .update(cx, |c, cx| c.sync_system_appearance(appearance, cx))
                {
                    apply_resolved_theme(&resolved, cx);
                    cx.refresh_windows();
                }
                #[cfg(not(target_os = "macos"))]
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.sync_app_menus_force(cx);
                }
            }),
            cx.observe(&table, |this, _, cx| {
                if this
                    .controller
                    .read(cx)
                    .active_document(this.window_id)
                    .is_some_and(|doc| doc.preamble_row_count() > 0)
                {
                    cx.notify();
                }
            }),
            cx.observe_in(&controller, window, |this, _, window, cx| {
                this.sync_from_controller(window, cx);
            }),
            cx.subscribe_in(
                &find_bar,
                window,
                |this, _, event: &FindBarEvent, window, cx| match event {
                    FindBarEvent::SwitchToFilter => {
                        this.find_bar.update(cx, |bar, cx| bar.close_silent(cx));
                        this.open_quick_filter(window, cx);
                    }
                    FindBarEvent::Closed => {
                        this.restore_grid_focus(window, cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &cell_inspector,
                window,
                |this, _, event: &CellInspectorEvent, window, cx| match event {
                    CellInspectorEvent::Closed => {
                        this.restore_grid_focus(window, cx);
                        cx.notify();
                    }
                    CellInspectorEvent::EditCell {
                        source_row,
                        source_col,
                    } => {
                        if let Some((table_row, table_col)) = this
                            .table
                            .read(cx)
                            .delegate()
                            .display_position_for_source(*source_row, *source_col, cx)
                        {
                            this.edit_cell(table_row, table_col, window, cx);
                        } else {
                            this.set_message(
                                AppMessage::warning(
                                    "Scroll back to the inspected row before editing this cell.",
                                ),
                                cx,
                            );
                        }
                    }
                    CellInspectorEvent::CopyText { text, label } => {
                        this.claim_clipboard_generation(cx);
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        this.set_message(AppMessage::status(*label), cx);
                    }
                    CellInspectorEvent::CopyError(err) => {
                        this.set_message(AppMessage::warning(err.clone()), cx);
                    }
                },
            ),
            cx.subscribe_in(
                &command_palette,
                window,
                |this, _, event: &CommandPaletteEvent, window, cx| match event {
                    CommandPaletteEvent::ExecuteCommand {
                        window_id,
                        doc_id,
                        command,
                    } => {
                        this.execute_palette_command(*window_id, *doc_id, *command, window, cx);
                    }
                    CommandPaletteEvent::JumpToColumn {
                        window_id,
                        doc_id,
                        source_col,
                    } => {
                        this.jump_to_column_from_palette(
                            *window_id,
                            *doc_id,
                            *source_col,
                            window,
                            cx,
                        );
                    }
                    CommandPaletteEvent::JumpToRow {
                        window_id,
                        doc_id,
                        row_1based,
                    } => {
                        this.jump_to_row_from_palette(*window_id, *doc_id, *row_1based, window, cx);
                    }
                    CommandPaletteEvent::Closed => {
                        this.restore_grid_focus(window, cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &query_bar,
                window,
                |this, _, event: &QueryBarEvent, window, cx| match event {
                    QueryBarEvent::Apply(query) => {
                        this.pending_display_cursor = None;
                        this.pending_tab_advance_after_filter = None;
                        this.table
                            .update(cx, |table, cx| table.scroll_to_row(0, cx));
                        this.row_input
                            .update(cx, |state, cx| state.set_value("1", window, cx));
                        let res = this.controller.update(cx, |controller, cx| {
                            controller.start_filter_active(this.window_id, query.clone(), cx)
                        });
                        if let Err(error) = res {
                            this.query_bar
                                .update(cx, |bar, _| bar.cancel_pending_apply_sync());
                            this.set_message(AppMessage::error(error), cx);
                        }
                    }
                    QueryBarEvent::Clear => {
                        this.pending_display_cursor = None;
                        this.pending_tab_advance_after_filter = None;
                        this.table
                            .update(cx, |table, cx| table.scroll_to_row(0, cx));
                        this.row_input
                            .update(cx, |state, cx| state.set_value("1", window, cx));
                        let visible_rows = this.table.read(cx).delegate().visible_rows_count();
                        let res = this.controller.update(cx, |controller, cx| {
                            let cleared = controller.clear_filter_active(this.window_id, cx);
                            if cleared.is_ok() {
                                controller.request_viewport_rows(
                                    this.window_id,
                                    0,
                                    visible_rows,
                                    cx,
                                );
                            }
                            cleared
                        });
                        if let Err(error) = res {
                            this.set_message(AppMessage::error(error), cx);
                        }
                    }
                    QueryBarEvent::OpenRules => {
                        if this.command_enabled(CommandId::Filters, cx) {
                            this.panels.update(cx, |panels, cx| {
                                panels.open_tool(Tool::Filters, window, cx)
                            });
                        }
                    }
                    QueryBarEvent::SwitchToFind => {
                        if this.can_use_find_bar(cx) {
                            this.query_bar.update(cx, |bar, cx| bar.close_silent(cx));
                            this.find_bar
                                .update(cx, |bar, cx| bar.open_find(false, window, cx));
                        }
                    }
                    QueryBarEvent::Closed => {
                        let table_focus = this
                            .snapshot(cx)
                            .is_some()
                            .then(|| this.table.focus_handle(cx));
                        let root_focus = this.focus_handle.clone();
                        window.defer(cx, move |window, cx| {
                            if let Some(tf) = table_focus {
                                tf.focus(window, cx);
                            } else {
                                root_focus.focus(window, cx);
                            }
                        });
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &table,
                window,
                |this, table, event, window, cx| match event {
                    TableEvent::SelectRow(row) => {
                        if this.suppress_table_selection_depth > 0 {
                            return;
                        }
                        if let Some(col) = table
                            .read(cx)
                            .delegate()
                            .take_shift_cell_mouse_selection_on_row(*row)
                        {
                            this.with_suppressed_table_selection(cx, |this, cx| {
                                this.table.update(cx, |table, cx| {
                                    table.set_selected_cell(*row, col, cx);
                                    cx.notify();
                                });
                            });
                            return;
                        }
                        this.pending_display_cursor = None;
                        this.pending_tab_advance_after_filter = None;
                        if table.read(cx).delegate().take_gutter_mouse_selection(*row) {
                            return;
                        }
                        if let Some(src_row) = table.read(cx).delegate().source_row_at(*row, cx) {
                            this.controller.update(cx, |controller, cx| {
                                controller.select_row_keyboard_active(this.window_id, src_row, cx);
                            });
                        }
                    }
                    TableEvent::ClearSelection => {
                        if this.suppress_table_selection_depth > 0 {
                            return;
                        }
                        this.pending_display_cursor = None;
                        this.pending_tab_advance_after_filter = None;
                        table.read(cx).delegate().clear_gutter_mouse_selection();
                        table.read(cx).delegate().clear_shift_cell_mouse_selection();
                        this.controller.update(cx, |controller, cx| {
                            controller.clear_selection_active(this.window_id, cx);
                        });
                    }
                    TableEvent::SelectCell(row, column) => {
                        if this.suppress_table_selection_depth > 0 {
                            return;
                        }
                        this.pending_tab_advance_after_filter = None;
                        if *column == 0 {
                            this.pending_display_cursor = None;
                            if table.read(cx).delegate().take_gutter_mouse_selection(*row) {
                                return;
                            }
                            if let Some(src_row) = table.read(cx).delegate().source_row_at(*row, cx)
                            {
                                this.controller.update(cx, |controller, cx| {
                                    controller.select_row_keyboard_active(
                                        this.window_id,
                                        src_row,
                                        cx,
                                    );
                                });
                            }
                            return;
                        }
                        table.read(cx).delegate().clear_gutter_mouse_selection();
                        if table
                            .read(cx)
                            .delegate()
                            .take_shift_cell_mouse_selection(*row, *column)
                        {
                            return;
                        }
                        let display_col_idx = *column - 1;
                        let source_col = this
                            .controller
                            .read(cx)
                            .active_document(this.window_id)
                            .and_then(|doc| doc.columns.visible.get(display_col_idx).copied());
                        let resolved = this.controller.update(cx, |controller, cx| {
                            controller.select_display_cell_active(
                                this.window_id,
                                *row,
                                display_col_idx,
                                cx,
                            )
                        });
                        if resolved.is_some() {
                            this.pending_display_cursor = None;
                        } else if let (
                            Some(doc_id),
                            Some(view_revision),
                            Some(selection_revision),
                            Some(source_col),
                        ) = (
                            this.controller
                                .read(cx)
                                .scheduler()
                                .active_document(this.window_id),
                            this.controller
                                .read(cx)
                                .active_view_revision(this.window_id),
                            this.controller
                                .read(cx)
                                .active_selection_revision(this.window_id),
                            source_col,
                        ) {
                            this.pending_display_cursor = Some(PendingDisplayCursor {
                                doc_id,
                                view_revision,
                                selection_revision,
                                display_row: *row,
                                source_col,
                                range_anchor: None,
                            });
                        }
                    }
                    TableEvent::DoubleClickedCell(row, column) => {
                        if *column == 0 {
                            return;
                        }
                        let target = table.read(cx).delegate().cell_at(*row, *column, cx);
                        this.controller.update(cx, |controller, cx| {
                            controller.select_cell_active(this.window_id, target, cx);
                        });
                        this.edit_cell(*row, *column, window, cx);
                    }
                    TableEvent::ColumnWidthsChanged(widths) => {
                        let widths = widths.clone();
                        this.table.update(cx, |table, cx| {
                            table.delegate_mut().set_widths(&widths, cx);
                        });
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&panels, window, |this, _, event, window, cx| {
                match event {
                    PanelEvent::Columns { order, shown } => {
                        this.controller.update(cx, |controller, cx| {
                            controller.set_active_column_layout(
                                this.window_id,
                                order.clone(),
                                shown.clone(),
                                cx,
                            );
                        });
                        this.table.update(cx, |table, cx| {
                            refresh_grid_table(table, true, cx);
                            cx.notify();
                        });
                    }
                    PanelEvent::ResetColumns => {
                        this.controller.update(cx, |controller, cx| {
                            controller.reset_active_columns(this.window_id, cx);
                        });
                        this.table.update(cx, |table, cx| {
                            refresh_grid_table(table, true, cx);
                            cx.notify();
                        });
                    }
                    PanelEvent::TogglePinColumn(source_col, pinned) => {
                        this.set_column_pinned(*source_col, *pinned, cx);
                    }
                    PanelEvent::UnpinAllColumns => {
                        this.unpin_all_columns_action(&UnpinAllColumns, window, cx);
                    }
                    PanelEvent::AutoFit => this.table.update(cx, |table, cx| {
                        table.delegate_mut().auto_fit(cx);
                        refresh_grid_table(table, false, cx);
                        cx.notify();
                    }),
                    PanelEvent::Filter(query) => {
                        this.pending_display_cursor = None;
                        this.table
                            .update(cx, |table, cx| table.scroll_to_row(0, cx));
                        this.row_input
                            .update(cx, |state, cx| state.set_value("1", window, cx));
                        let res = this.controller.update(cx, |controller, cx| {
                            controller.start_filter_active(this.window_id, query.clone(), cx)
                        });
                        if let Err(error) = res {
                            this.set_message(AppMessage::error(error), cx);
                        }
                    }
                    PanelEvent::ClearFilter => {
                        this.pending_display_cursor = None;
                        this.table
                            .update(cx, |table, cx| table.scroll_to_row(0, cx));
                        this.row_input
                            .update(cx, |state, cx| state.set_value("1", window, cx));
                        let visible_rows = this.table.read(cx).delegate().visible_rows_count();
                        let res = this.controller.update(cx, |controller, cx| {
                            let cleared = controller.clear_filter_active(this.window_id, cx);
                            if cleared.is_ok() {
                                controller.request_viewport_rows(
                                    this.window_id,
                                    0,
                                    visible_rows,
                                    cx,
                                );
                            }
                            cleared
                        });
                        if let Err(error) = res {
                            this.set_message(AppMessage::error(error), cx);
                        }
                    }
                    PanelEvent::ExportFiltered => {
                        this.choose_export_filtered_destination(window, cx);
                    }
                    PanelEvent::CancelFilterOrExport => {
                        this.controller.update(cx, |controller, cx| {
                            controller.cancel_filter_or_export_active(this.window_id, cx);
                        });
                    }
                    PanelEvent::Reopen(options, encoding) => {
                        let res = this.controller.update(cx, |controller, cx| {
                            controller.reopen_active_tab(this.window_id, *options, *encoding, cx)
                        });
                        this.show_reopened(res, cx);
                    }
                    PanelEvent::ToggleBookmarkCurrent => {
                        this.toggle_bookmark_action(&ToggleBookmark, window, cx);
                    }
                    PanelEvent::JumpToBookmark(local_row) => {
                        let res = this.controller.update(cx, |controller, cx| {
                            controller.jump_to_bookmark_active(this.window_id, *local_row, cx)
                        });
                        match res {
                            Ok((table_row, _)) => {
                                this.table.update(cx, |table, cx| {
                                    table.scroll_to_row(table_row, cx);
                                    cx.notify();
                                });
                            }
                            Err(error) => this.set_message(AppMessage::warning(error), cx),
                        }
                    }
                    PanelEvent::RemoveBookmark(local_row) => {
                        this.controller.update(cx, |controller, cx| {
                            controller.remove_bookmark_row_active(this.window_id, *local_row, cx);
                        });
                        this.table.update(cx, |_, cx| cx.notify());
                    }
                    PanelEvent::NextBookmark => {
                        this.next_bookmark_action(&NextBookmark, window, cx);
                    }
                    PanelEvent::PreviousBookmark => {
                        this.previous_bookmark_action(&PreviousBookmark, window, cx);
                    }
                    PanelEvent::ClearBookmarks => {
                        this.clear_bookmarks_action(&ClearBookmarks, window, cx);
                    }
                }
                cx.notify();
            }),
            cx.subscribe_in(&row_input, window, |this, _, event, _, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.go_to_row(cx);
                }
                InputEvent::Change => {
                    let next_width = this.current_row_input_width_px(cx);
                    if (next_width - this.last_row_input_width_px).abs() > f32::EPSILON {
                        this.last_row_input_width_px = next_width;
                        cx.notify();
                    }
                }
                _ => {}
            }),
        ];
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| {
                this.close_window_requested(window, cx);
                false
            })
            .unwrap_or(true)
        });
        Self {
            window_id,
            controller,
            focus_handle,
            #[cfg(not(target_os = "macos"))]
            menu_bar,
            table,
            panels,
            find_bar,
            query_bar,
            cell_inspector,
            command_palette,
            row_input,
            last_row_input_width_px: row_input_width_px(0, 1),
            vim_state: VimKeyState::default(),
            vim_timeout_task: None,
            pending_tab_advance: None,
            pending_tab_advance_after_filter: None,
            pending_display_cursor: None,
            suppress_table_selection_depth: 0,
            last_synced_doc: None,
            last_headers: Vec::new(),
            last_shown_columns: Vec::new(),
            last_pinned_columns: Vec::new(),
            last_row_gutter_anchor: None,
            last_word_wrap_active: false,
            last_word_wrap_auto_disabled_doc: None,
            last_live_watch_rows: None,
            last_live_watch_tail_follow: false,
            focus_mode: false,
            last_menu_state: MenuCheckState::default(),
            confirming: false,
            editing: false,
            editor_status: None,
            grid_context_menu: None,
            copy_generation: 0,
            active_copy_cancel: None,
            active_copy_task: None,
            #[cfg(test)]
            smart_copy_limit_override: None,
            _subscriptions: subscriptions,
        }
    }

    fn set_message(&mut self, message: AppMessage, cx: &mut Context<Self>) {
        self.controller.update(cx, |controller, cx| {
            controller.set_window_message(self.window_id, Some(message), cx);
        });
    }

    fn set_editing(&mut self, editing: bool, cx: &mut Context<Self>) {
        self.editing = editing;
        let window_id = self.window_id;
        self.controller.update(cx, |controller, cx| {
            controller.set_window_editing(window_id, editing, cx);
        });
    }

    fn snapshot(&self, cx: &App) -> Option<DocumentSnapshot> {
        self.controller.read(cx).active_snapshot(self.window_id)
    }

    fn current_menu_state(&self, cx: &App) -> MenuCheckState {
        let controller = self.controller.read(cx);
        let theme = match &controller.resolved_theme().preference {
            ThemePreference::System => ThemeMenuSelection::System,
            ThemePreference::Light => ThemeMenuSelection::Light,
            ThemePreference::Dark => ThemeMenuSelection::Dark,
            ThemePreference::Omarchy => ThemeMenuSelection::Omarchy,
            ThemePreference::Custom(_) => ThemeMenuSelection::Custom,
        };
        MenuCheckState {
            focus_mode: self.focus_mode,
            live_watch: controller
                .active_document(self.window_id)
                .is_some_and(|doc| doc.is_live_watching()),
            semantic_tinting: controller.semantic_tinting_enabled(),
            show_all_whitespace: controller.show_all_whitespace(),
            word_wrap: controller.effective_word_wrap(self.window_id).is_active(),
            vim_motions: controller.vim_motions_enabled(),
            theme,
            keymap_generation: controller.keymap_generation(),
        }
    }

    fn sync_app_menus(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        let state = self.current_menu_state(cx);
        if state == self.last_menu_state {
            return;
        }
        self.apply_menu_state(state, cx);
    }

    fn sync_app_menus_force(&mut self, cx: &mut Context<Self>) {
        let state = self.current_menu_state(cx);
        self.apply_menu_state(state, cx);
    }

    fn apply_menu_state(&mut self, state: MenuCheckState, cx: &mut Context<Self>) {
        self.last_menu_state = state;
        sync_menus(state, cx);
        #[cfg(not(target_os = "macos"))]
        {
            self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
        }
    }

    #[cfg(test)]
    pub(crate) fn is_focus_mode(&self) -> bool {
        self.focus_mode
    }

    #[cfg(test)]
    pub(crate) fn menu_check_state_for_test(&self, cx: &App) -> MenuCheckState {
        self.current_menu_state(cx)
    }

    #[cfg(test)]
    pub(crate) fn last_menu_state_for_test(&self) -> MenuCheckState {
        self.last_menu_state
    }

    fn command_enabled(&self, command: CommandId, cx: &App) -> bool {
        self.controller
            .read(cx)
            .evaluate_window_command(
                self.window_id,
                command,
                self.confirming || self.editing,
                false,
            )
            .enabled
    }

    fn sync_from_controller(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (close_windows, (quit_done, quit_for_sparkle), has_sparkle_quit_review, dirty_or_busy) =
            self.controller.update(cx, |controller, _| {
                (
                    controller.take_pending_close_windows(),
                    controller.take_quit_complete(),
                    controller.has_pending_sparkle_quit_review(),
                    controller.has_unsaved_or_busy_work(),
                )
            });
        updates_ui::AppSparkleHandle::set_has_unsaved_or_busy_work(dirty_or_busy, cx);
        if quit_done {
            if quit_for_sparkle {
                if updates_ui::AppSparkleHandle::invoke_pending_relaunch_install(cx) {
                    return;
                }
                if dirty_or_busy {
                    // Never fall back to ordinary quit if dirty/busy work raced in; re-arm review.
                    self.controller.update(cx, |controller, cx| {
                        controller.rearm_sparkle_quit_review(cx);
                    });
                    return;
                }
            }
            cx.quit();
            return;
        }
        if has_sparkle_quit_review && !self.confirming && !self.editing {
            let action = self
                .controller
                .update(cx, |controller, cx| controller.request_sparkle_quit(cx));
            if let Some(action) = action {
                window.activate_window();
                self.handle_review_action(action, window, cx);
                return;
            }
        }
        for win_id in close_windows {
            if win_id == self.window_id {
                self.controller.update(cx, |controller, _| {
                    controller.unregister_window_handle(self.window_id);
                });
                window.remove_window();
                return;
            } else if let Some(handle) = self.controller.read(cx).window_handle(win_id) {
                self.controller.update(cx, |controller, _| {
                    controller.unregister_window_handle(win_id);
                });
                let _ = handle.update(cx, |_, other_window, _| other_window.remove_window());
            }
        }

        if let Some(info) = self.snapshot(cx) {
            let doc_key = (info.document_id, info.instance_id);
            let doc_changed = self.last_synced_doc != Some(doc_key);
            let row_gutter_anchor = info
                .section
                .as_deref()
                .and_then(|s| s.first_global_data_row);
            let gutter_width = px(self.table.read(cx).delegate().gutter_width_px(cx));
            let gutter_width_changed = self.table.read(cx).col_width(0) != Some(gutter_width);
            let columns_layout_changed = doc_changed
                || self.last_shown_columns != info.shown_columns
                || self.last_pinned_columns != info.pinned_columns;
            let schema_changed = columns_layout_changed
                || self.last_headers != info.headers
                || self.last_row_gutter_anchor != row_gutter_anchor
                || gutter_width_changed;
            window.set_window_title(&window_chrome::format_window_title(
                Some(&info.filename),
                info.dirty,
            ));
            self.panels
                .update(cx, |panels, cx| panels.sync_document(&info, window, cx));
            self.query_bar
                .update(cx, |bar, cx| bar.sync_document(&info, window, cx));
            let wrap_active = info.word_wrap.is_active();
            let wrap_changed = !doc_changed && self.last_word_wrap_active != wrap_active;
            if schema_changed {
                self.last_synced_doc = Some(doc_key);
                self.last_headers = info.headers.clone();
                self.last_shown_columns = info.shown_columns.clone();
                self.last_pinned_columns = info.pinned_columns.clone();
                self.last_row_gutter_anchor = row_gutter_anchor;
                self.last_word_wrap_active = wrap_active;
                if doc_changed {
                    self.pending_display_cursor = None;
                    self.cancel_vim_pending(cx);
                    self.close_grid_context_menu_and_restore_focus(window, cx);
                }
                let incoming_pos = columns_layout_changed
                    .then(|| {
                        let selection =
                            self.controller.read(cx).active_selection(self.window_id)?;
                        match selection {
                            quarry_workbench::GridSelection::Cell { row, column } => self
                                .table
                                .read(cx)
                                .delegate()
                                .display_position_for_source(row, column, cx),
                            quarry_workbench::GridSelection::Row { row } => self
                                .table
                                .read(cx)
                                .delegate()
                                .display_row_for_source(row, cx)
                                .map(|table_row| (table_row, 0)),
                        }
                    })
                    .flatten();
                self.with_suppressed_table_selection(cx, |this, cx| {
                    this.table.update(cx, |table, cx| {
                        let top_row = wrap_changed.then(|| table.delegate().visible_rows().start);
                        if doc_changed {
                            table.delegate_mut().reset_widths();
                            table.scroll_to_row(0, cx);
                            table.scroll_to_col(0, cx);
                        }
                        if wrap_changed {
                            table.delegate_mut().clear_wrap_cache();
                        }
                        refresh_grid_table(table, !doc_changed, cx);
                        if let Some(top_row) = top_row {
                            table.scroll_to_row(top_row, cx);
                        }
                        if columns_layout_changed {
                            if let Some((row, col)) = incoming_pos {
                                table.set_selected_cell(row, col, cx);
                            } else {
                                table.clear_selection(cx);
                            }
                        }
                        cx.notify();
                    });
                });
                if doc_changed {
                    let visible_rows = self.table.read(cx).delegate().visible_rows_count();
                    let start_row = incoming_pos.map_or(0, |(row, _)| row);
                    self.controller.update(cx, |controller, cx| {
                        controller.request_viewport_rows(
                            self.window_id,
                            start_row as u64,
                            visible_rows,
                            cx,
                        );
                    });
                    self.row_input.update(cx, |state, cx| {
                        state.set_value((start_row + 1).to_string(), window, cx);
                    });
                }
            } else if wrap_changed {
                self.last_word_wrap_active = wrap_active;
                let top_row = self.table.read(cx).delegate().visible_rows().start;
                self.table.update(cx, |table, cx| {
                    table.delegate_mut().clear_wrap_cache();
                    table.scroll_to_row(top_row, cx);
                    cx.notify();
                });
            } else {
                self.table.update(cx, |_, cx| cx.notify());
            }
            if let Some(pending) = self.pending_display_cursor {
                let current_view_rev = self
                    .controller
                    .read(cx)
                    .active_view_revision(self.window_id);
                let current_selection_rev = self
                    .controller
                    .read(cx)
                    .active_selection_revision(self.window_id);
                if pending.doc_id != info.document_id
                    || current_view_rev != Some(pending.view_revision)
                    || current_selection_rev != Some(pending.selection_revision)
                {
                    self.pending_display_cursor = None;
                } else if let Some(display_col_idx) = info
                    .shown_columns
                    .iter()
                    .position(|&col| col == pending.source_col)
                {
                    let resolved = if let Some(anchor) = pending.range_anchor {
                        self.controller.update(cx, |controller, cx| {
                            controller.extend_display_selection_active(
                                self.window_id,
                                anchor,
                                DisplayCellCoord::new(pending.display_row as u64, display_col_idx),
                                cx,
                            )
                        })
                    } else {
                        self.controller.update(cx, |controller, cx| {
                            controller.select_display_cell_active(
                                self.window_id,
                                pending.display_row,
                                display_col_idx,
                                cx,
                            )
                        })
                    };
                    if resolved.is_some() {
                        self.pending_display_cursor = None;
                        let table_col = display_col_idx + 1;
                        self.with_suppressed_table_selection(cx, |this, cx| {
                            this.table.update(cx, |table, cx| {
                                table.set_selected_cell(pending.display_row, table_col, cx);
                                cx.notify();
                            });
                        });
                    }
                } else {
                    self.pending_display_cursor = None;
                }
            }
            if let Some(pending) = self.pending_tab_advance_after_filter {
                if pending.doc_id != info.document_id {
                    self.pending_tab_advance_after_filter = None;
                } else {
                    let filter_settling = info.filter_active
                        && (!info.filter_done
                            || self
                                .controller
                                .read(cx)
                                .active_document(self.window_id)
                                .is_some_and(|doc| {
                                    doc.filter_refresh_pending || doc.filter_job.is_some()
                                }));
                    if !filter_settling {
                        self.pending_tab_advance_after_filter = None;
                        if let Some((total_rows, shown_cols)) = self.grid_dimensions(cx)
                            && total_rows > 0
                            && shown_cols > 0
                            && let Some(cur_col_idx) = info
                                .shown_columns
                                .iter()
                                .position(|&col| col == pending.source_col)
                        {
                            let target = if let Some(cur_row) = self
                                .table
                                .read(cx)
                                .delegate()
                                .display_row_for_source(pending.source_row, cx)
                            {
                                step_adjacent_cell(
                                    cur_row,
                                    cur_col_idx,
                                    pending.forward,
                                    total_rows,
                                    shown_cols,
                                )
                            } else {
                                let clamped_row = pending
                                    .fallback_display_row
                                    .min(total_rows.saturating_sub(1));
                                let target_col = if pending.forward {
                                    (cur_col_idx + 1).min(shown_cols.saturating_sub(1))
                                } else {
                                    cur_col_idx.saturating_sub(1)
                                };
                                Some((clamped_row, target_col))
                            };
                            if let Some((next_row, next_col_idx)) = target {
                                self.apply_display_cursor(
                                    next_row,
                                    next_col_idx,
                                    false,
                                    window,
                                    cx,
                                );
                            }
                        }
                    }
                }
            }
            if info.live_watch.active {
                // The window can bring an open Find bar over from another tab.
                if self.find_bar.read(cx).is_open() {
                    self.find_bar.update(cx, |bar, cx| bar.close(cx));
                }
                let row_key = (info.document_id, info.available_rows);
                let rows_changed = self.last_live_watch_rows != Some(row_key);
                let follow_resumed =
                    info.live_watch.tail_follow && !self.last_live_watch_tail_follow;
                self.last_live_watch_rows = Some(row_key);
                self.last_live_watch_tail_follow = info.live_watch.tail_follow;
                if rows_changed || follow_resumed {
                    let tail_row = info.available_rows.saturating_sub(1) as usize;
                    let follow = info.live_watch.tail_follow;
                    self.table.update(cx, |table, cx| {
                        refresh_grid_table(table, true, cx);
                        if follow && info.available_rows > 0 {
                            table.scroll_to_row(tail_row, cx);
                        }
                        cx.notify();
                    });
                }
            } else {
                self.last_live_watch_rows = None;
                self.last_live_watch_tail_follow = false;
            }
            if info.word_wrap.is_auto_disabled() {
                if self.last_word_wrap_auto_disabled_doc != Some(doc_key) {
                    self.last_word_wrap_auto_disabled_doc = Some(doc_key);
                    let announcement = info.word_wrap.transition_announcement();
                    let win_id = self.window_id;
                    self.controller.update(cx, |controller, cx| {
                        controller.push_hud_announcement(win_id, announcement, false, cx);
                    });
                }
            } else if self.last_word_wrap_auto_disabled_doc == Some(doc_key) {
                self.last_word_wrap_auto_disabled_doc = None;
            }
        } else {
            self.pending_display_cursor = None;
            self.pending_tab_advance_after_filter = None;
            self.cancel_vim_pending(cx);
            self.close_grid_context_menu_and_restore_focus(window, cx);
            if self.last_synced_doc.is_some() {
                self.last_synced_doc = None;
                self.last_headers.clear();
                self.last_shown_columns.clear();
                self.last_pinned_columns.clear();
                self.last_row_gutter_anchor = None;
                self.panels
                    .update(cx, |panels, cx| panels.clear_document(window, cx));
                self.query_bar
                    .update(cx, |bar, cx| bar.clear_document(window, cx));
                self.cell_inspector
                    .update(cx, |inspector, cx| inspector.clear_document(cx));
                self.with_suppressed_table_selection(cx, |this, cx| {
                    this.table.update(cx, |table, cx| {
                        table.delegate_mut().reset_widths();
                        table.clear_selection(cx);
                        refresh_grid_table(table, false, cx);
                        cx.notify();
                    });
                });
            }
            window.set_window_title("Quarry");
        }
        self.sync_app_menus(window, cx);
        let pending_reveal = self.controller.update(cx, |controller, _| {
            controller.take_pending_reveal_cell(self.window_id)
        });
        if let Some((source_row, source_col)) = pending_reveal
            && let Some((table_row, table_col)) = self
                .table
                .read(cx)
                .delegate()
                .display_position_for_source(source_row, source_col, cx)
        {
            self.table.update(cx, |table, cx| {
                table.scroll_to_row(table_row, cx);
                table.scroll_to_col(table_col, cx);
                table.set_selected_cell(table_row, table_col, cx);
                cx.notify();
            });
            self.row_input.update(cx, |state, cx| {
                state.set_value((table_row + 1).to_string(), window, cx);
            });
        }
        let pending_action = self.controller.update(cx, |controller, _| {
            controller.take_pending_review_action(self.window_id)
        });
        if let Some(action) = pending_action {
            self.handle_review_action(action, window, cx);
        }
        cx.notify();
    }

    pub fn open_paths_direct(
        &mut self,
        paths: Vec<PathBuf>,
        options: OpenOptions,
        encoding: Option<Encoding>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.controller.update(cx, |controller, cx| {
            controller.open_paths(self.window_id, paths, options, encoding, cx)
        });
        if let Err(message) = result {
            self.set_message(message, cx);
        } else {
            self.sync_from_controller(window, cx);
        }
    }

    fn choose_open_with_encoding(
        &mut self,
        encoding: Option<Encoding>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming || self.editing {
            return;
        }
        self.confirming = true;
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open in Quarry".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let selection = selection.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.confirming = false;
                match selection {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        this.open_paths_direct(paths, OpenOptions::default(), encoding, window, cx);
                    }
                    Ok(Err(error)) => {
                        this.set_message(AppMessage::error(error.to_string()), cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn choose_save_destination(
        &mut self,
        encoding: Option<Encoding>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming || self.editing {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if let Some(warning) = info
            .section
            .as_deref()
            .and_then(|s| s.speculative_save_warning)
        {
            self.set_message(AppMessage::warning(warning), cx);
        }
        let target_doc_id = info.document_id;
        let suggested_base = uncompressed_name(&info.path);
        let directory = suggested_base
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf();
        let suffix = if info.section.is_some() {
            if encoding == Some(Encoding::Utf8) {
                "-section-utf8"
            } else {
                "-section"
            }
        } else if encoding == Some(Encoding::Utf8) {
            "-utf8"
        } else {
            "-copy"
        };
        let name = format!(
            "{}{}.{}",
            suggested_base
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy(),
            suffix,
            suggested_base
                .extension()
                .unwrap_or_else(|| std::ffi::OsStr::new("csv"))
                .to_string_lossy()
        );
        let selection = cx.prompt_for_new_path(&directory, Some(&name));
        self.confirming = true;
        cx.spawn_in(window, async move |this, cx| {
            let selection = selection.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.confirming = false;
                match selection {
                    Ok(Ok(Some(path))) => {
                        let res = this.controller.update(cx, |controller, cx| {
                            controller.start_save_active(
                                this.window_id,
                                Some(target_doc_id),
                                Some(path),
                                encoding,
                                cx,
                            )
                        });
                        if let Err(error) = res {
                            this.set_message(error, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        this.set_message(AppMessage::error(error.to_string()), cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn save_in_place(&mut self, cx: &mut Context<Self>) {
        if !self.command_enabled(CommandId::Save, cx) {
            return;
        }
        let res = self.controller.update(cx, |controller, cx| {
            controller.start_save_active(self.window_id, None, None, None, cx)
        });
        if let Err(error) = res {
            self.set_message(error, cx);
        }
    }

    fn handle_review_action(
        &mut self,
        action: CloseReviewAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CloseReviewAction::Proceed => {
                self.sync_from_controller(window, cx);
            }
            CloseReviewAction::Wait { message } => {
                self.set_message(AppMessage::warning(message), cx);
            }
            CloseReviewAction::ConfirmTab {
                review_token,
                window_id,
                document_id,
                filename,
            } => {
                if window_id != self.window_id
                    && self.controller.read(cx).window_handle(window_id).is_some()
                {
                    self.controller.update(cx, |controller, cx| {
                        controller.queue_review_action(
                            CloseReviewAction::ConfirmTab {
                                review_token,
                                window_id,
                                document_id,
                                filename,
                            },
                            cx,
                        );
                    });
                    return;
                }
                self.show_unsaved_close_dialog(review_token, document_id, filename, window, cx);
            }
        }
    }

    fn show_unsaved_close_dialog(
        &mut self,
        review_token: u64,
        document_id: DocumentId,
        filename: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming {
            return;
        }
        self.confirming = true;
        self.panels
            .update(cx, |panels, cx| panels.close(window, cx));
        let controller = self.controller.clone();
        let is_section = controller.read(cx).document_is_section(document_id);
        let section_requires_save_as =
            is_section && !controller.read(cx).document_can_splice_save(document_id);
        let save_as_info = if section_requires_save_as {
            controller.read(cx).document_save_as_info(document_id)
        } else {
            None
        };
        let status = cx.new(|_| CellEditStatus::default());
        let prompting_save_as = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let this_weak = cx.weak_entity();
        let keep_weak = cx.weak_entity();
        let discard_weak = cx.weak_entity();
        let save_weak = cx.weak_entity();
        let close_weak = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let filename_msg = filename.clone();
            let controller_keep = controller.clone();
            let controller_discard = controller.clone();
            let controller_save = controller.clone();
            let controller_cancel = controller.clone();
            let keep_weak = keep_weak.clone();
            let discard_weak = discard_weak.clone();
            let save_weak = save_weak.clone();
            let close_weak = close_weak.clone();
            let save_status = status.clone();
            let save_as_info = save_as_info.clone();
            let speculative_warning = save_as_info.as_ref().and_then(|(_, warning)| *warning);
            let prompting_save = std::sync::Arc::clone(&prompting_save_as);
            let prompting_close = std::sync::Arc::clone(&prompting_save_as);
            let error = status.read(cx).error.clone();
            let _ = &this_weak;
            dialog
                .title(format!("Save changes to {filename}?"))
                .w(px(460.))
                .overlay_closable(false)
                .close_button(true)
                .keyboard(true)
                .content(move |content, _, cx| {
                    let prompt_copy = if section_requires_save_as {
                        format!(
                            "{filename_msg} has unsaved section edits with unverified boundaries. Save the section as a new file, discard edits, or keep editing."
                        )
                    } else if is_section {
                        format!(
                            "{filename_msg} has unsaved section edits. Save changes back to the parent file, discard edits, or keep editing."
                        )
                    } else {
                        format!(
                            "{filename_msg} has unsaved edits. Save your changes, discard them, or keep editing."
                        )
                    };
                    content
                        .child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(prompt_copy),
                        )
                        .when_some(speculative_warning, |content, warning| {
                            content.child(
                                div()
                                    .id("close-review-speculative-warning")
                                    .role(Role::Alert)
                                    .mt_2()
                                    .px_2p5()
                                    .py_1p5()
                                    .rounded(px(6.))
                                    .bg(cx.theme().warning.opacity(0.14))
                                    .border_1()
                                    .border_color(cx.theme().warning.opacity(0.45))
                                    .text_size(px(12.))
                                    .text_color(cx.theme().warning_foreground)
                                    .child(warning),
                            )
                        })
                        .when_some(error.clone(), |content, error| {
                            content.child(
                                div()
                                    .id("close-review-error")
                                    .role(Role::Alert)
                                    .text_color(cx.theme().danger)
                                    .child(error),
                            )
                        })
                })
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("close-keep-editing")
                                .label("Keep Editing")
                                .small()
                                .on_click(move |_, window, cx| {
                                    controller_keep.update(cx, |c, cx| {
                                        c.cancel_close_review(Some(review_token), cx)
                                    });
                                    let _ = keep_weak.update(cx, |this, _| {
                                        this.confirming = false;
                                    });
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("close-discard")
                                .label("Discard")
                                .danger()
                                .small()
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let next = controller_discard.update(cx, |c, cx| {
                                        c.approve_discard_in_review(review_token, cx)
                                    });
                                    let _ = discard_weak.update(cx, |this, cx| {
                                        this.confirming = false;
                                        this.handle_review_action(next, window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("close-save")
                                .label(if section_requires_save_as {
                                    "Save As…"
                                } else {
                                    "Save"
                                })
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| {
                                    if section_requires_save_as {
                                        let Some((source_path, warning)) = save_as_info.clone()
                                        else {
                                            return;
                                        };
                                        if let Some(warning) = warning {
                                            let _ = save_weak.update(cx, |this, cx| {
                                                this.set_message(AppMessage::warning(warning), cx);
                                            });
                                        }
                                        prompting_save
                                            .store(true, std::sync::atomic::Ordering::SeqCst);
                                        window.close_dialog(cx);
                                        let suggested_base = uncompressed_name(&source_path);
                                        let directory = suggested_base
                                            .parent()
                                            .unwrap_or_else(|| std::path::Path::new("."))
                                            .to_path_buf();
                                        let name = format!(
                                            "{}-section.{}",
                                            suggested_base
                                                .file_stem()
                                                .unwrap_or_default()
                                                .to_string_lossy(),
                                            suggested_base
                                                .extension()
                                                .unwrap_or_else(|| std::ffi::OsStr::new("csv"))
                                                .to_string_lossy()
                                        );
                                        let selection =
                                            cx.prompt_for_new_path(&directory, Some(&name));
                                        let save_weak = save_weak.clone();
                                        let controller_save = controller_save.clone();
                                        cx.spawn(async move |cx| {
                                            let selection = selection.await;
                                            let _ = save_weak.update(cx, |this, cx| {
                                                this.confirming = false;
                                                match selection {
                                                    Ok(Ok(Some(path))) => {
                                                        let res =
                                                            controller_save.update(cx, |c, cx| {
                                                                c.save_as_in_review(
                                                                    review_token,
                                                                    document_id,
                                                                    path,
                                                                    cx,
                                                                )
                                                            });
                                                        if let Err(error) = res {
                                                            controller_save.update(cx, |c, cx| {
                                                                c.cancel_close_review(
                                                                    Some(review_token),
                                                                    cx,
                                                                );
                                                            });
                                                            this.set_message(error, cx);
                                                        }
                                                    }
                                                    Ok(Ok(None)) => {
                                                        controller_save.update(cx, |c, cx| {
                                                            c.cancel_close_review(
                                                                Some(review_token),
                                                                cx,
                                                            );
                                                        });
                                                    }
                                                    Ok(Err(error)) => {
                                                        controller_save.update(cx, |c, cx| {
                                                            c.cancel_close_review(
                                                                Some(review_token),
                                                                cx,
                                                            );
                                                        });
                                                        this.set_message(
                                                            AppMessage::error(format!(
                                                                "Could not open save dialog: {error}"
                                                            )),
                                                            cx,
                                                        );
                                                    }
                                                    Err(_) => {
                                                        controller_save.update(cx, |c, cx| {
                                                            c.cancel_close_review(
                                                                Some(review_token),
                                                                cx,
                                                            );
                                                        });
                                                    }
                                                }
                                            });
                                        })
                                        .detach();
                                        return;
                                    }
                                    let res = controller_save.update(cx, |c, cx| {
                                        c.save_in_review(review_token, document_id, cx)
                                    });
                                    match res {
                                        Ok(()) => {
                                            window.close_dialog(cx);
                                            let _ = save_weak.update(cx, |this, _| {
                                                this.confirming = false;
                                            });
                                        }
                                        Err(error) => {
                                            save_status.update(cx, |st, cx| {
                                                st.error = Some(error.text.clone());
                                                cx.notify();
                                            });
                                            let _ = save_weak.update(cx, |this, cx| {
                                                this.set_message(error, cx);
                                            });
                                            window.refresh();
                                        }
                                    }
                                }),
                        ),
                )
                .on_cancel(move |_, _, cx| {
                    controller_cancel
                        .update(cx, |c, cx| c.cancel_close_review(Some(review_token), cx));
                    true
                })
                .on_close(move |_, _, cx| {
                    if !prompting_close.load(std::sync::atomic::Ordering::SeqCst) {
                        let _ = close_weak.update(cx, |this, cx| {
                            this.confirming = false;
                            cx.notify();
                        });
                    }
                })
        });
    }

    fn close_tab_by_id(
        &mut self,
        id: DocumentId,
        close_window_if_last: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming || self.editing {
            return;
        }
        let action = self.controller.update(cx, |controller, cx| {
            controller.request_close_tab(self.window_id, id, close_window_if_last, cx)
        });
        self.handle_review_action(action, window, cx);
    }

    fn close_window_requested(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming || self.editing {
            return;
        }
        let action = self.controller.update(cx, |controller, cx| {
            controller.request_close_window(self.window_id, cx)
        });
        self.handle_review_action(action, window, cx);
    }

    fn quit_requested(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming || self.editing {
            return;
        }
        let action = self
            .controller
            .update(cx, |controller, cx| controller.request_quit(cx));
        self.handle_review_action(action, window, cx);
    }

    fn current_row_input_width_px(&self, cx: &App) -> f32 {
        let available_rows = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .map_or(0, |doc| doc.grid_total_rows());
        let typed_chars = self.row_input.read(cx).text().len_chars();
        row_input_width_px(available_rows, typed_chars)
    }

    fn go_to_row(&mut self, cx: &mut Context<Self>) {
        let limit = self.snapshot(cx).map_or(0, |info| info.available_rows);
        match self.row_input.read(cx).value().parse::<u64>() {
            Ok(row) if row > 0 && row <= limit => {
                self.table
                    .update(cx, |table, cx| table.scroll_to_row((row - 1) as usize, cx));
                self.controller.update(cx, |controller, cx| {
                    controller.set_window_message(self.window_id, None, cx);
                });
            }
            _ => self.set_message(
                AppMessage::error(format!("Enter a row from 1 to {limit}.")),
                cx,
            ),
        }
        cx.notify();
    }

    fn edit_cell(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some((source_row, source_col)) =
            self.table.read(cx).delegate().cell_at(row, column, cx)
        else {
            self.set_message(
                AppMessage::warning("Scroll back to the inspected row before editing this cell."),
                cx,
            );
            return;
        };
        let (doc_id, title, initial_value, disabled_reason) = {
            let controller = self.controller.read(cx);
            let Some(doc_id) = controller.scheduler().active_document(self.window_id) else {
                return;
            };
            let Some(doc) = controller.active_document(self.window_id) else {
                return;
            };
            let source = doc.source_cell(source_row, source_col);
            let value_bytes = doc.effective_cell(source_row, source_col).unwrap_or(&[]);
            let disabled = if let Some(reason) = doc.document_cell_edit_disabled_reason() {
                Some(reason)
            } else if value_bytes.len() > cell_inspector::MAX_INLINE_EDIT_BYTES {
                Some("Cells larger than 1 MiB cannot be edited inline.")
            } else {
                doc.cell_edit_disabled_reason(source)
            };
            let value = if disabled.is_some() {
                String::new()
            } else {
                String::from_utf8_lossy(value_bytes).into_owned()
            };
            (doc_id, doc.column_name(source_col), value, disabled)
        };
        if let Some(reason) = disabled_reason {
            self.set_message(AppMessage::warning(reason), cx);
            return;
        }
        self.show_editor(
            doc_id,
            source_row,
            source_col,
            title,
            initial_value,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn show_editor(
        &mut self,
        doc_id: DocumentId,
        row: u64,
        column: usize,
        title: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| TextareaState::new(window, cx).default_value(value));
        self.panels
            .update(cx, |panels, cx| panels.close(window, cx));
        self.set_editing(true, cx);
        let status = cx.new(|_| CellEditStatus::default());
        self.editor_status = Some(status.clone());
        let focus_input = input.clone();
        let apply = cx.weak_entity();
        let tab_owner = cx.weak_entity();
        let close = cx.weak_entity();
        let anchor = operations::DialogAnchor::new(cx);
        self.pending_tab_advance = None;
        self.pending_tab_advance_after_filter = None;
        let pre_edit_display_row = self
            .table
            .read(cx)
            .delegate()
            .display_row_for_source(row, cx)
            .or_else(|| self.table.read(cx).selected_cell().map(|(r, _)| r))
            .unwrap_or(0);
        if self.snapshot(cx).is_some() {
            self.table.focus_handle(cx).focus(window, cx);
        }
        window.open_dialog(cx, move |dialog, _, cx| {
            let input_value = input.clone();
            let input_view = input.clone();
            let apply = apply.clone();
            let tab_owner = tab_owner.clone();
            let close = close.clone();
            let error = status.read(cx).error.clone();
            let apply_status = status.clone();
            let anchor_el = anchor.clone();
            let anchor_cancel = anchor.clone();
            let anchor_ok = anchor.clone();
            let anchor_tab = anchor.clone();
            dialog
                .title(format!("{} · source row {}", title, row + 1))
                .w(px(480.))
                .overlay_closable(false)
                .close_button(true)
                .keyboard(true)
                .footer(
                    div()
                        .relative()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(anchor_el.element())
                        .child(
                            Button::new("cancel-cell-edit")
                                .label("Cancel")
                                .small()
                                .on_click(move |_, window, cx| anchor_cancel.cancel(window, cx)),
                        )
                        .child(
                            Button::new("apply-cell-edit")
                                .label("Apply edit")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| anchor_ok.confirm(window, cx)),
                        ),
                )
                .content(move |content, _, cx| {
                    let too_large = input_view.read(cx).value().len() > MAX_EDIT_BYTES;
                    let anchor_tab_fwd = anchor_tab.clone();
                    let tab_owner_fwd = tab_owner.clone();
                    let anchor_tab_back = anchor_tab.clone();
                    let tab_owner_back = tab_owner.clone();
                    let anchor_tab_key = anchor_tab.clone();
                    let tab_owner_key = tab_owner.clone();
                    content
                        .child(
                            div()
                                .capture_action(move |_: &IndentInline, window, cx| {
                                    cx.stop_propagation();
                                    let _ = tab_owner_fwd.update(cx, |this, _| {
                                        this.pending_tab_advance = Some(true);
                                    });
                                    anchor_tab_fwd.confirm(window, cx);
                                })
                                .capture_action(move |_: &OutdentInline, window, cx| {
                                    cx.stop_propagation();
                                    let _ = tab_owner_back.update(cx, |this, _| {
                                        this.pending_tab_advance = Some(false);
                                    });
                                    anchor_tab_back.confirm(window, cx);
                                })
                                .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                                    let mods = event.keystroke.modifiers;
                                    if event.keystroke.key == "tab"
                                        && !mods.control
                                        && !mods.alt
                                        && !mods.platform
                                    {
                                        cx.stop_propagation();
                                        let forward = !mods.shift;
                                        let _ = tab_owner_key.update(cx, |this, _| {
                                            this.pending_tab_advance = Some(forward);
                                        });
                                        anchor_tab_key.confirm(window, cx);
                                    }
                                })
                                .child(
                                    Textarea::new(&input_view)
                                        .aria_label("Cell value")
                                        .h(px(116.)),
                                ),
                        )
                        .when(too_large, |content| {
                            content.child(
                                div()
                                    .id("cell-edit-error")
                                    .role(Role::Alert)
                                    .test_support()
                                    .text_color(cx.theme().danger)
                                    .child(
                                        "Cell values must be 1 MiB or smaller. Shorten the value to apply it.",
                                    ),
                            )
                        })
                        .when_some(error.clone().filter(|_| !too_large), |content, error| {
                            content.child(
                                div()
                                    .id("cell-edit-error")
                                    .role(Role::Alert)
                                    .test_support()
                                    .text_color(cx.theme().danger)
                                    .child(error),
                            )
                        })
                })
                .on_ok(move |_, window, cx| {
                    let value = input_value.read(cx).value().to_string();
                    if value.len() > MAX_EDIT_BYTES {
                        let _ = apply.update(cx, |this, _| {
                            this.pending_tab_advance = None;
                        });
                        window.refresh();
                        return false;
                    }
                    let outcome = apply.update(cx, |this, cx| {
                        this.controller.update(cx, |controller, cx| {
                            controller.apply_cell_edit(this.window_id, doc_id, row, column, value, cx)
                        })
                    });
                    match outcome {
                        Ok(Ok(())) => true,
                        Ok(Err(err)) => {
                            let _ = apply.update(cx, |this, _| {
                                this.pending_tab_advance = None;
                            });
                            apply_status.update(cx, |status, cx| {
                                status.error = Some(err);
                                cx.notify();
                            });
                            window.refresh();
                            false
                        }
                        Err(_) => true,
                    }
                })
                .on_close(move |_, window, cx| {
                    let _ = close.update(cx, |this, cx| {
                        this.editor_status = None;
                        this.set_editing(false, cx);
                        let tab_advance = this.pending_tab_advance.take();
                        if let Some(forward) = tab_advance {
                            this.advance_cell_after_edit(
                                doc_id,
                                row,
                                column,
                                pre_edit_display_row,
                                forward,
                                window,
                                cx,
                            );
                        }
                        let table_focus = this
                            .snapshot(cx)
                            .is_some()
                            .then(|| this.table.focus_handle(cx));
                        let root_focus = this.focus_handle.clone();
                        window.defer(cx, move |window, cx| {
                            if let Some(table_focus) = table_focus {
                                table_focus.focus(window, cx);
                            } else {
                                root_focus.focus(window, cx);
                            }
                        });
                        cx.notify();
                    });
                })
        });
        focus_input.update(cx, |input, cx| input.focus(window, cx));
        #[cfg(target_os = "linux")]
        operations::retain_dialog_focus(window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn advance_cell_after_edit(
        &mut self,
        doc_id: DocumentId,
        source_row: u64,
        source_col: usize,
        fallback_display_row: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let filter_refreshing = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .is_some_and(|doc| {
                self.controller
                    .read(cx)
                    .scheduler()
                    .active_document(self.window_id)
                    == Some(doc_id)
                    && doc.filter_active()
                    && (doc.filter_refresh_pending
                        || doc.filter_job.is_some()
                        || doc.grid_total_rows() == 0)
            });
        if filter_refreshing {
            self.pending_tab_advance_after_filter = Some(PendingTabAdvance {
                doc_id,
                source_row,
                source_col,
                forward,
                fallback_display_row,
            });
            return;
        }
        let Some((total_rows, shown_cols)) = self.grid_dimensions(cx) else {
            return;
        };
        let current = self
            .table
            .read(cx)
            .delegate()
            .display_position_for_source(source_row, source_col, cx)
            .and_then(|(r, c)| c.checked_sub(1).map(|dc| (r, dc)))
            .or_else(|| {
                self.table
                    .read(cx)
                    .selected_cell()
                    .and_then(|(r, c)| c.checked_sub(1).map(|dc| (r, dc)))
            });
        let Some((cur_row, cur_col_idx)) = current else {
            return;
        };
        let Some((next_row, next_col_idx)) =
            step_adjacent_cell(cur_row, cur_col_idx, forward, total_rows, shown_cols)
        else {
            return;
        };
        self.apply_display_cursor(next_row, next_col_idx, false, window, cx);
    }

    fn show_header_rename_dialog(
        &mut self,
        explicit_source_col: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let selected_col = explicit_source_col
            .or_else(|| {
                let controller = self.controller.read(cx);
                let doc = controller.active_document(self.window_id)?;
                doc.column_selection_anchor
                    .filter(|col| doc.selected_columns.contains(col))
                    .or_else(|| doc.selected_columns.iter().next().copied())
            })
            .or_else(|| {
                self.table
                    .read(cx)
                    .selected_cell()
                    .and_then(|(_, col)| self.table.read(cx).delegate().source_column_at(col, cx))
            })
            .or_else(|| self.table.read(cx).delegate().columns(cx).first().copied());
        let Some(source_col) = selected_col else {
            return;
        };
        let (doc_id, editable, current_name) = {
            let controller = self.controller.read(cx);
            let Some(doc_id) = controller.scheduler().active_document(self.window_id) else {
                return;
            };
            let Some(doc) = controller.active_document(self.window_id) else {
                return;
            };
            (
                doc_id,
                doc.header_is_editable(source_col),
                doc.column_name(source_col),
            )
        };
        if !editable {
            self.set_message(
                AppMessage::warning("Header renaming is unavailable for this document."),
                cx,
            );
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current_name.clone()));
        self.set_editing(true, cx);
        let focus_input = input.clone();
        let apply = cx.weak_entity();
        let close = cx.weak_entity();
        let status = cx.new(|_| CellEditStatus::default());
        let anchor = operations::DialogAnchor::new(cx);
        self.table.focus_handle(cx).focus(window, cx);
        window.open_dialog(cx, move |dialog, _, cx| {
            let input_value = input.clone();
            let input_view = input.clone();
            let apply = apply.clone();
            let close = close.clone();
            let error = status.read(cx).error.clone();
            let apply_status = status.clone();
            let anchor_el = anchor.clone();
            let anchor_cancel = anchor.clone();
            let anchor_ok = anchor.clone();
            dialog
                .title(format!("Rename column {}", source_col + 1))
                .w(px(400.))
                .overlay_closable(false)
                .close_button(true)
                .keyboard(true)
                .footer(
                    div()
                        .relative()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(anchor_el.element())
                        .child(
                            Button::new("cancel-header-rename")
                                .label("Cancel")
                                .small()
                                .on_click(move |_, window, cx| anchor_cancel.cancel(window, cx)),
                        )
                        .child(
                            Button::new("apply-header-rename")
                                .label("Rename")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| anchor_ok.confirm(window, cx)),
                        ),
                )
                .content(move |content, _, cx| {
                    content
                        .child(Input::new(&input_view).aria_label("Column header name"))
                        .when_some(error.clone(), |content, error| {
                            content.child(
                                div()
                                    .id("header-rename-error")
                                    .role(Role::Alert)
                                    .text_color(cx.theme().danger)
                                    .child(error),
                            )
                        })
                })
                .on_ok(move |_, window, cx| {
                    let name = input_value.read(cx).value().to_string();
                    let outcome = apply.update(cx, |this, cx| {
                        this.controller.update(cx, |controller, cx| {
                            controller.rename_header_active(
                                this.window_id,
                                doc_id,
                                source_col,
                                name,
                                cx,
                            )
                        })
                    });
                    match outcome {
                        Ok(Ok(())) => true,
                        Ok(Err(err)) => {
                            apply_status.update(cx, |status, cx| {
                                status.error = Some(err);
                                cx.notify();
                            });
                            window.refresh();
                            false
                        }
                        Err(_) => true,
                    }
                })
                .on_close(move |_, window, cx| {
                    let _ = close.update(cx, |this, cx| {
                        this.set_editing(false, cx);
                        let table_focus = this
                            .snapshot(cx)
                            .is_some()
                            .then(|| this.table.focus_handle(cx));
                        window.defer(cx, move |window, cx| {
                            if let Some(table_focus) = table_focus {
                                table_focus.focus(window, cx);
                            }
                        });
                        cx.notify();
                    });
                })
        });
        focus_input.update(cx, |input, cx| input.focus(window, cx));
        #[cfg(target_os = "linux")]
        operations::retain_dialog_focus(window, cx);
    }

    fn show_preamble_edit_dialog(
        &mut self,
        preamble_row: u64,
        source_col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let (doc_id, editable, current_value) = {
            let controller = self.controller.read(cx);
            let Some(doc_id) = controller.scheduler().active_document(self.window_id) else {
                return;
            };
            let Some(doc) = controller.active_document(self.window_id) else {
                return;
            };
            let current = doc
                .preamble_cell_bytes(preamble_row, source_col)
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default();
            (
                doc_id,
                doc.preamble_cell_is_editable(preamble_row, source_col),
                current,
            )
        };
        if !editable {
            self.set_message(
                AppMessage::warning("Header band editing is unavailable for this cell."),
                cx,
            );
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current_value));
        self.set_editing(true, cx);
        let focus_input = input.clone();
        let apply = cx.weak_entity();
        let close = cx.weak_entity();
        let status = cx.new(|_| CellEditStatus::default());
        let anchor = operations::DialogAnchor::new(cx);
        self.table.focus_handle(cx).focus(window, cx);
        window.open_dialog(cx, move |dialog, _, cx| {
            let input_value = input.clone();
            let input_view = input.clone();
            let apply = apply.clone();
            let close = close.clone();
            let error = status.read(cx).error.clone();
            let apply_status = status.clone();
            let anchor_el = anchor.clone();
            let anchor_cancel = anchor.clone();
            let anchor_ok = anchor.clone();
            dialog
                .title(format!(
                    "Edit frozen header row H{}, column {}",
                    preamble_row + 1,
                    source_col + 1
                ))
                .w(px(420.))
                .overlay_closable(false)
                .close_button(true)
                .keyboard(true)
                .footer(
                    div()
                        .relative()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(anchor_el.element())
                        .child(
                            Button::new("cancel-preamble-edit")
                                .label("Cancel")
                                .small()
                                .on_click(move |_, window, cx| anchor_cancel.cancel(window, cx)),
                        )
                        .child(
                            Button::new("apply-preamble-edit")
                                .label("Apply")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| anchor_ok.confirm(window, cx)),
                        ),
                )
                .content(move |content, _, cx| {
                    content
                        .child(Input::new(&input_view).aria_label("Frozen header cell value"))
                        .when_some(error.clone(), |content, error| {
                            content.child(
                                div()
                                    .id("preamble-edit-error")
                                    .role(Role::Alert)
                                    .text_color(cx.theme().danger)
                                    .child(error),
                            )
                        })
                })
                .on_ok(move |_, window, cx| {
                    let value = input_value.read(cx).value().to_string();
                    let outcome = apply.update(cx, |this, cx| {
                        this.controller.update(cx, |controller, cx| {
                            controller.edit_preamble_cell_active(
                                this.window_id,
                                doc_id,
                                preamble_row,
                                source_col,
                                value,
                                cx,
                            )
                        })
                    });
                    match outcome {
                        Ok(Ok(())) => true,
                        Ok(Err(err)) => {
                            apply_status.update(cx, |status, cx| {
                                status.error = Some(err);
                                cx.notify();
                            });
                            window.refresh();
                            false
                        }
                        Err(_) => true,
                    }
                })
                .on_close(move |_, window, cx| {
                    let _ = close.update(cx, |this, cx| {
                        this.set_editing(false, cx);
                        let table_focus = this
                            .snapshot(cx)
                            .is_some()
                            .then(|| this.table.focus_handle(cx));
                        window.defer(cx, move |window, cx| {
                            if let Some(table_focus) = table_focus {
                                table_focus.focus(window, cx);
                            }
                        });
                        cx.notify();
                    });
                })
        });
        focus_input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn new_window_action(&mut self, _: &NewWindow, _: &mut Window, cx: &mut Context<Self>) {
        open_quarry_window(self.controller.clone(), Vec::new(), None, cx);
    }

    fn open_action(&mut self, _: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_open_with_encoding(None, window, cx);
    }
    fn open_utf8(&mut self, _: &OpenUtf8, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_open_with_encoding(Some(Encoding::Utf8), window, cx);
    }
    fn open_utf16le(&mut self, _: &OpenUtf16Le, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_open_with_encoding(Some(Encoding::Utf16Le), window, cx);
    }
    fn open_utf16be(&mut self, _: &OpenUtf16Be, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_open_with_encoding(Some(Encoding::Utf16Be), window, cx);
    }
    fn open_win1252(&mut self, _: &OpenWindows1252, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_open_with_encoding(Some(Encoding::Windows1252), window, cx);
    }
    fn open_iso88591(&mut self, _: &OpenIso88591, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_open_with_encoding(Some(Encoding::Latin1), window, cx);
    }

    fn close_tab_action(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active_id) = self
            .controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id)
        {
            self.close_tab_by_id(active_id, true, window, cx);
        } else {
            self.close_window_requested(window, cx);
        }
    }

    fn close_window_action(
        &mut self,
        _: &CloseWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_window_requested(window, cx);
    }

    fn move_tab_to_new_window_action(
        &mut self,
        _: &MoveTabToNewWindow,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::MoveTabToNewWindow, cx) {
            return;
        }
        let Some(active_id) = self
            .controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id)
        else {
            return;
        };
        open_quarry_window(self.controller.clone(), Vec::new(), Some(active_id), cx);
    }

    fn next_tab_action(&mut self, _: &NextTab, _: &mut Window, cx: &mut Context<Self>) {
        if self.command_enabled(CommandId::NextTab, cx) {
            self.controller.update(cx, |controller, cx| {
                controller.cycle_tab(self.window_id, 1, cx);
            });
        }
    }

    fn previous_tab_action(&mut self, _: &PreviousTab, _: &mut Window, cx: &mut Context<Self>) {
        if self.command_enabled(CommandId::PreviousTab, cx) {
            self.controller.update(cx, |controller, cx| {
                controller.cycle_tab(self.window_id, -1, cx);
            });
        }
    }

    fn reload_action(&mut self, _: &ReloadFromDisk, _: &mut Window, cx: &mut Context<Self>) {
        if !self.command_enabled(CommandId::ReloadFromDisk, cx) {
            return;
        }
        let res = self.controller.update(cx, |controller, cx| {
            controller.reload_active_tab(self.window_id, cx)
        });
        if let Err(error) = res {
            self.set_message(AppMessage::warning(error), cx);
        }
    }

    fn save_action(&mut self, _: &SaveFile, _: &mut Window, cx: &mut Context<Self>) {
        self.save_in_place(cx);
    }

    fn save_as_action(&mut self, _: &SaveAsFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_enabled(CommandId::SaveAs, cx) {
            self.choose_save_destination(None, window, cx);
        }
    }

    fn save_as_utf8_action(&mut self, _: &SaveAsUtf8, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_enabled(CommandId::SaveAsUtf8, cx) {
            self.choose_save_destination(Some(Encoding::Utf8), window, cx);
        }
    }

    fn discard_action(&mut self, _: &DiscardChanges, _: &mut Window, cx: &mut Context<Self>) {
        if !self.command_enabled(CommandId::DiscardChanges, cx) {
            return;
        }
        let res = self.controller.update(cx, |controller, cx| {
            controller.discard_active_edits(self.window_id, cx)
        });
        if let Err(error) = res {
            self.set_message(error, cx);
        }
    }

    fn undo_action(&mut self, _: &UndoEdit, _: &mut Window, cx: &mut Context<Self>) {
        if !self.editing && self.command_enabled(CommandId::Undo, cx) {
            let res = self.controller.update(cx, |controller, cx| {
                controller.undo_redo_active(self.window_id, false, cx)
            });
            if let Err(error) = res {
                self.set_message(error, cx);
            }
        }
    }

    fn redo_action(&mut self, _: &RedoEdit, _: &mut Window, cx: &mut Context<Self>) {
        if !self.editing && self.command_enabled(CommandId::Redo, cx) {
            let res = self.controller.update(cx, |controller, cx| {
                controller.undo_redo_active(self.window_id, true, cx)
            });
            if let Err(error) = res {
                self.set_message(error, cx);
            }
        }
    }

    /// Window-local cancellation used by Escape and Drop; never touches the process-wide
    /// clipboard generation so unrelated windows cannot invalidate another window's active copy.
    fn cancel_active_copy(&mut self) -> bool {
        let had = self.active_copy_cancel.is_some();
        if let Some(cancel) = self.active_copy_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.active_copy_task = None;
        self.copy_generation = self.copy_generation.wrapping_add(1);
        had
    }

    /// Cancels any window-local copy and bumps the app-wide clipboard generation for an
    /// explicit clipboard write so older background copies in any window cannot overwrite it.
    fn claim_clipboard_generation(&mut self, cx: &mut App) -> (u64, u64) {
        self.cancel_active_copy();
        let global_gen = bump_clipboard_generation(cx);
        (self.copy_generation, global_gen)
    }

    fn effective_smart_copy_limit(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.smart_copy_limit_override {
            return limit;
        }
        MAX_COPY_BYTES
    }

    fn start_smart_copy(
        &mut self,
        format: SmartCopyFormat,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing {
            return;
        }
        // Only block on pending single-cell loads when there is no display-space range;
        // multi-cell ranges stream directly from Session / FilterIndex regardless of buffer.
        let has_range = self
            .controller
            .read(cx)
            .active_cell_range(self.window_id)
            .is_some();
        if !has_range && self.has_pending_cursor_for_active_doc(cx) {
            self.set_message(
                AppMessage::status("Waiting for the selected row to finish loading…"),
                cx,
            );
            return;
        }
        self.cancel_active_copy();

        // Sync table selection if controller selection was unset on a single focused cell.
        if !has_range
            && self
                .controller
                .read(cx)
                .active_selection(self.window_id)
                .is_none()
            && let Some((row, col)) = self.table.read(cx).selected_cell()
            && col > 0
        {
            let target = self.table.read(cx).delegate().cell_at(row, col, cx);
            self.controller.update(cx, |controller, _| {
                controller.set_active_selection(
                    self.window_id,
                    target.map(|(r, c)| GridSelection::Cell { row: r, column: c }),
                );
            });
        }

        let limit_bytes = self.effective_smart_copy_limit();
        let plan = match self.controller.read(cx).prepare_smart_copy_active(
            self.window_id,
            format,
            limit_bytes,
        ) {
            Ok(plan) => plan,
            Err(error) => {
                self.set_message(AppMessage::warning(error.to_string()), cx);
                return;
            }
        };

        if plan.is_fast_in_memory() {
            let cancel = AtomicBool::new(false);
            match plan.execute(&cancel) {
                Ok(output) => {
                    let status = output.status_message();
                    bump_clipboard_generation(cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(output.text));
                    self.set_message(AppMessage::status(status), cx);
                }
                Err(error) => {
                    // Never touch the system clipboard on failure.
                    self.set_message(AppMessage::warning(error.to_string()), cx);
                }
            }
            return;
        }

        let (local_gen, global_gen) = self.claim_clipboard_generation(cx);
        let initial_clipboard = clipboard_fingerprint(cx);

        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        self.active_copy_cancel = Some(cancel);
        let doc_id = plan.doc_id;
        let instance_id = plan.instance_id;
        let view_revision = plan.view_revision;
        let edit_revision = plan.edit_revision;
        let header_revision = plan.header_revision;
        let rows = plan.row_count();
        let cols = plan.col_count();
        self.set_message(
            AppMessage::status(format!(
                "Copying {rows}×{cols} cells as {}…",
                format.label()
            )),
            cx,
        );

        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { plan.execute(&worker_cancel) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.copy_generation != local_gen {
                    return;
                }
                this.active_copy_cancel = None;
                this.active_copy_task = None;
                if current_clipboard_generation(cx) != global_gen
                    || clipboard_fingerprint(cx) != initial_clipboard
                {
                    // Superseded by a newer copy in Quarry or another application; clear our
                    // stale "Copying…" status without overwriting the newer system clipboard.
                    this.controller.update(cx, |controller, cx| {
                        controller.set_window_message(this.window_id, None, cx);
                    });
                    return;
                }
                let fresh = this.controller.read(cx).verify_smart_copy_fresh(
                    this.window_id,
                    doc_id,
                    instance_id,
                    view_revision,
                    edit_revision,
                    header_revision,
                );
                if !fresh {
                    this.set_message(
                        AppMessage::warning("Copy cancelled because the view changed."),
                        cx,
                    );
                    return;
                }
                match result {
                    Ok(output) => {
                        let status = output.status_message();
                        cx.write_to_clipboard(ClipboardItem::new_string(output.text));
                        this.set_message(AppMessage::status(status), cx);
                    }
                    Err(SmartCopyError::Cancelled) => {
                        this.set_message(AppMessage::status("Copy cancelled."), cx);
                    }
                    Err(error) => {
                        // Never touch the system clipboard on failure.
                        this.set_message(AppMessage::warning(error.to_string()), cx);
                    }
                }
            });
        });
        self.active_copy_task = Some(task);
    }

    fn copy_as_tsv_action(&mut self, _: &CopyAsTsv, window: &mut Window, cx: &mut Context<Self>) {
        self.start_smart_copy(SmartCopyFormat::Tsv, window, cx);
    }

    fn copy_as_csv_action(&mut self, _: &CopyAsCsv, window: &mut Window, cx: &mut Context<Self>) {
        self.start_smart_copy(SmartCopyFormat::Csv, window, cx);
    }

    fn copy_as_json_action(&mut self, _: &CopyAsJson, window: &mut Window, cx: &mut Context<Self>) {
        self.start_smart_copy(SmartCopyFormat::Json, window, cx);
    }

    fn copy_as_sql_in_action(
        &mut self,
        _: &CopyAsSqlIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_smart_copy(SmartCopyFormat::SqlIn, window, cx);
    }

    fn copy_as_markdown_action(
        &mut self,
        _: &CopyAsMarkdown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_smart_copy(SmartCopyFormat::Markdown, window, cx);
    }

    fn copy_action(&mut self, _: &CopySelection, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing {
            return;
        }
        // Display-space rectangular ranges use the Copy Range / Smart Copy contract (TSV,
        // visible rows in display order × shown columns in display order, never hidden columns).
        if self
            .controller
            .read(cx)
            .active_cell_range(self.window_id)
            .is_some_and(|range| range.is_multi_cell())
        {
            self.start_smart_copy(SmartCopyFormat::Tsv, window, cx);
            return;
        }
        if self.has_pending_cursor_for_active_doc(cx) {
            self.set_message(
                AppMessage::status("Waiting for the selected row to finish loading…"),
                cx,
            );
            return;
        }
        self.cancel_active_copy();
        let existing_selection = self.controller.read(cx).active_selection(self.window_id);
        if existing_selection.is_none()
            && let Some((row, col)) = self.table.read(cx).selected_cell()
            && col > 0
        {
            let target = self.table.read(cx).delegate().cell_at(row, col, cx);
            self.controller.update(cx, |controller, _| {
                controller.set_active_selection(
                    self.window_id,
                    target.map(|(r, c)| GridSelection::Cell { row: r, column: c }),
                );
            });
        }
        let is_row = matches!(
            self.controller.read(cx).active_selection(self.window_id),
            Some(GridSelection::Row { .. })
        );
        match self
            .controller
            .read(cx)
            .copy_active_selection(self.window_id)
        {
            Ok(text) => {
                bump_clipboard_generation(cx);
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.set_message(
                    AppMessage::status(if is_row {
                        "Copied row."
                    } else {
                        "Copied selection."
                    }),
                    cx,
                );
            }
            Err(error) => {
                self.set_message(AppMessage::warning(error), cx);
            }
        }
    }

    fn edit_action(&mut self, _: &EditCell, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((row, column)) = self.table.read(cx).selected_cell() {
            self.edit_cell(row, column, window, cx);
        }
    }

    fn rename_header_action(
        &mut self,
        _: &RenameHeader,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_header_rename_dialog(None, window, cx);
    }

    fn toggle_whitespace_action(
        &mut self,
        _: &ShowAllWhitespace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let warning = self.controller.update(cx, |controller, cx| {
            controller.toggle_show_all_whitespace(cx)
        });
        if let Some(warning) = warning {
            self.set_message(AppMessage::warning(warning), cx);
        }
        self.sync_app_menus_force(cx);
        self.table.update(cx, |table, cx| {
            table.delegate_mut().clear_wrap_cache();
            cx.notify();
        });
    }

    fn toggle_word_wrap_action(
        &mut self,
        _: &ToggleWordWrap,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let top_row = self.table.read(cx).delegate().visible_rows().start;
        let outcome = self.controller.update(cx, |controller, cx| {
            controller.toggle_word_wrap(self.window_id, cx)
        });
        self.last_word_wrap_active = outcome.effective.is_active();
        if let Some(warning) = outcome.persist_warning {
            self.set_message(AppMessage::warning(warning), cx);
        } else if let Some(notice) = outcome.status_notice {
            self.set_message(AppMessage::status(notice), cx);
        }
        self.sync_app_menus_force(cx);
        self.table.update(cx, |table, cx| {
            table.delegate_mut().clear_wrap_cache();
            table.scroll_to_row(top_row, cx);
            cx.notify();
        });
    }

    fn toggle_vim_motions_action(
        &mut self,
        _: &ToggleVimMotions,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (enabled, warning) = self.controller.update(cx, |controller, cx| {
            controller.toggle_vim_motions(self.window_id, cx)
        });
        if !enabled {
            self.cancel_vim_pending(cx);
        }
        if let Some(warning) = warning {
            self.set_message(AppMessage::warning(warning), cx);
        } else {
            self.set_message(
                AppMessage::status(if enabled {
                    "Vim motions enabled (hjkl, gg, G, 0, $, n/N)."
                } else {
                    "Vim motions disabled."
                }),
                cx,
            );
        }
        self.sync_app_menus_force(cx);
        cx.notify();
    }

    fn toggle_semantic_tinting_action(
        &mut self,
        _: &ToggleSemanticTinting,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (enabled, warning) = self.controller.update(cx, |controller, cx| {
            controller.toggle_semantic_tinting(self.window_id, cx)
        });
        if let Some(warning) = warning {
            self.set_message(AppMessage::warning(warning), cx);
        } else {
            self.set_message(
                AppMessage::status(if enabled {
                    "Semantic value tinting enabled."
                } else {
                    "Semantic value tinting disabled."
                }),
                cx,
            );
        }
        self.sync_app_menus_force(cx);
        self.table.update(cx, |table, cx| {
            table.delegate_mut().clear_semantic_cache();
            cx.notify();
        });
    }

    fn toggle_focus_mode_action(
        &mut self,
        _: &ToggleFocusMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_mode = !self.focus_mode;
        if self.focus_mode {
            self.panels
                .update(cx, |panels, cx| panels.close(window, cx));
            self.find_bar.update(cx, |bar, cx| bar.close_silent(cx));
            self.query_bar.update(cx, |bar, cx| bar.close_silent(cx));
            self.cell_inspector
                .update(cx, |inspector, cx| inspector.close(cx));
            self.close_grid_context_menu(cx);
        }
        let announcement = if self.focus_mode {
            let is_macos = cfg!(target_os = "macos");
            let exit_hint = self
                .controller
                .read(cx)
                .resolved_keymap()
                .entry(quarry_workbench::KeymapAction::ToggleFocusMode)
                .and_then(|e| e.active_display(is_macos));
            match exit_hint {
                Some(shortcut) => format!("Focus Mode on — press {shortcut} to exit."),
                None => "Focus Mode on — choose View → Focus Mode to exit.".to_owned(),
            }
        } else {
            "Focus Mode off.".to_owned()
        };
        let win_id = self.window_id;
        self.controller.update(cx, |controller, cx| {
            controller.push_hud_announcement(win_id, announcement, false, cx);
        });
        self.sync_app_menus_force(cx);
        self.restore_grid_focus(window, cx);
        cx.notify();
    }

    fn resolve_target_column_for_pin(&self, cx: &App) -> Option<usize> {
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        doc.active_or_selected_column().or_else(|| {
            self.table
                .read(cx)
                .selected_cell()
                .and_then(|(_, col)| self.table.read(cx).delegate().source_column_at(col, cx))
        })
    }

    fn refresh_table_preserving_source_selection(&mut self, cx: &mut Context<Self>) {
        let target_pos = self
            .controller
            .read(cx)
            .active_selection(self.window_id)
            .and_then(|selection| match selection {
                quarry_workbench::GridSelection::Cell { row, column } => self
                    .table
                    .read(cx)
                    .delegate()
                    .display_position_for_source(row, column, cx),
                quarry_workbench::GridSelection::Row { row } => self
                    .table
                    .read(cx)
                    .delegate()
                    .display_row_for_source(row, cx)
                    .map(|table_row| (table_row, 0)),
            });
        self.with_suppressed_table_selection(cx, |this, cx| {
            this.table.update(cx, |table, cx| {
                refresh_grid_table(table, true, cx);
                if let Some((row, col)) = target_pos {
                    table.set_selected_cell(row, col, cx);
                } else {
                    table.clear_selection(cx);
                }
                cx.notify();
            });
        });
    }

    fn set_column_pinned(&mut self, source_col: usize, pinned: bool, cx: &mut Context<Self>) {
        let col_name = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .map(|doc| doc.column_name(source_col))
            .unwrap_or_else(|| format!("Column {}", source_col + 1));
        let res = self.controller.update(cx, |controller, cx| {
            controller.set_column_pinned_active(self.window_id, source_col, pinned, cx)
        });
        match res {
            Ok(true) => {
                if let Some(info) = self.snapshot(cx) {
                    self.last_pinned_columns = info.pinned_columns;
                    self.last_shown_columns = info.shown_columns;
                }
                self.refresh_table_preserving_source_selection(cx);
                self.set_message(
                    AppMessage::status(if pinned {
                        format!("Pinned column \"{col_name}\" left.")
                    } else {
                        format!("Unpinned column \"{col_name}\".")
                    }),
                    cx,
                );
            }
            Ok(false) => {}
            Err(error) => {
                self.set_message(AppMessage::warning(error), cx);
            }
        }
    }

    fn pin_selected_column_action(
        &mut self,
        _: &PinSelectedColumn,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(source_col) = self.resolve_target_column_for_pin(cx) {
            self.set_column_pinned(source_col, true, cx);
        } else {
            self.set_message(AppMessage::warning("Select a column or cell first."), cx);
        }
    }

    fn unpin_selected_column_action(
        &mut self,
        _: &UnpinSelectedColumn,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(source_col) = self.resolve_target_column_for_pin(cx) {
            self.set_column_pinned(source_col, false, cx);
        } else {
            self.set_message(AppMessage::warning("Select a pinned column first."), cx);
        }
    }

    fn unpin_all_columns_action(
        &mut self,
        _: &UnpinAllColumns,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let res = self.controller.update(cx, |controller, cx| {
            controller.unpin_all_columns_active(self.window_id, cx)
        });
        match res {
            Ok(true) => {
                if let Some(info) = self.snapshot(cx) {
                    self.last_pinned_columns = info.pinned_columns;
                    self.last_shown_columns = info.shown_columns;
                }
                self.refresh_table_preserving_source_selection(cx);
                self.set_message(AppMessage::status("Unpinned all columns."), cx);
            }
            Ok(false) => {}
            Err(error) => {
                self.set_message(AppMessage::warning(error), cx);
            }
        }
    }

    fn open_command_palette_action(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        self.cancel_vim_pending(cx);
        self.close_grid_context_menu(cx);
        let captured_doc = self
            .controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id);
        self.command_palette.update(cx, |palette, cx| {
            palette.open(PaletteOpenMode::Commands, captured_doc, "", window, cx);
        });
        cx.notify();
    }

    fn go_to_row_or_column_action(
        &mut self,
        _: &GoToRowOrColumn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(captured_doc) = self
            .controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id)
        else {
            return;
        };
        self.cancel_vim_pending(cx);
        self.close_grid_context_menu(cx);
        self.command_palette.update(cx, |palette, cx| {
            palette.open(
                PaletteOpenMode::GoToRowOrColumn,
                Some(captured_doc),
                "",
                window,
                cx,
            );
        });
        cx.notify();
    }

    fn open_quick_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming {
            return;
        }
        if self.command_enabled(CommandId::Filters, cx) {
            self.find_bar.update(cx, |bar, cx| bar.close_silent(cx));
            self.query_bar
                .update(cx, |bar, cx| bar.open_and_focus(window, cx));
        }
    }

    fn cancel_vim_pending(&mut self, cx: &mut Context<Self>) -> bool {
        self.vim_timeout_task = None;
        let cleared = self.vim_state.cancel();
        if cleared {
            cx.notify();
        }
        cleared
    }

    fn grid_dimensions(&self, cx: &App) -> Option<(usize, usize)> {
        let controller = self.controller.read(cx);
        let doc = controller.active_document(self.window_id)?;
        let rows = usize::try_from(doc.grid_total_rows()).unwrap_or(usize::MAX);
        let cols = doc.columns.visible.len();
        Some((rows, cols))
    }

    fn with_suppressed_table_selection(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        self.suppress_table_selection_depth += 1;
        f(self, cx);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, _| {
                this.suppress_table_selection_depth =
                    this.suppress_table_selection_depth.saturating_sub(1);
            });
        });
    }

    fn has_pending_cursor_for_active_doc(&self, cx: &App) -> bool {
        let Some(pending) = self.pending_display_cursor else {
            return false;
        };
        self.controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id)
            == Some(pending.doc_id)
    }

    fn current_display_cursor(&self, cx: &App) -> Option<(usize, usize)> {
        let active_doc = self
            .controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id);
        if let Some(pending) = self.pending_display_cursor
            && Some(pending.doc_id) == active_doc
            && let Some(col_idx) = self
                .controller
                .read(cx)
                .active_document(self.window_id)
                .and_then(|doc| {
                    doc.columns
                        .visible
                        .iter()
                        .position(|&c| c == pending.source_col)
                })
        {
            return Some((pending.display_row, col_idx));
        }
        if let Some(coord) = self.controller.read(cx).active_cursor(self.window_id) {
            if let Some((table_row, table_col)) = self
                .table
                .read(cx)
                .delegate()
                .display_position_for_source(coord.row, coord.column, cx)
                && let Some(dc) = table_col.checked_sub(1)
            {
                return Some((table_row, dc));
            }
            if let Some(table_row) = self
                .table
                .read(cx)
                .delegate()
                .display_row_for_source(coord.row, cx)
            {
                return Some((table_row, 0));
            }
            if let Some((row, col)) = self.table.read(cx).selected_cell()
                && col > 0
            {
                return Some((row, col - 1));
            }
        }
        None
    }

    fn apply_display_cursor(
        &mut self,
        target_row: usize,
        target_col_idx: usize,
        center_column: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_tab_advance_after_filter = None;
        let table_col = target_col_idx + 1;
        let visible_rows = self.table.read(cx).delegate().visible_rows_count();
        let active_doc = self
            .controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id);
        let view_revision = self
            .controller
            .read(cx)
            .active_view_revision(self.window_id);
        let source_col = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .and_then(|doc| doc.columns.visible.get(target_col_idx).copied());
        let resolved = self.controller.update(cx, |controller, cx| {
            controller.request_viewport_rows(self.window_id, target_row as u64, visible_rows, cx);
            controller.select_display_cell_active(self.window_id, target_row, target_col_idx, cx)
        });
        if resolved.is_some() {
            self.pending_display_cursor = None;
        } else {
            let selection_revision = self
                .controller
                .read(cx)
                .active_selection_revision(self.window_id);
            self.pending_display_cursor =
                match (active_doc, view_revision, selection_revision, source_col) {
                    (
                        Some(doc_id),
                        Some(view_revision),
                        Some(selection_revision),
                        Some(source_col),
                    ) => Some(PendingDisplayCursor {
                        doc_id,
                        view_revision,
                        selection_revision,
                        display_row: target_row,
                        source_col,
                        range_anchor: None,
                    }),
                    _ => None,
                };
        }
        self.with_suppressed_table_selection(cx, |this, cx| {
            this.table.update(cx, |table, cx| {
                table.set_selected_cell(target_row, table_col, cx);
                if center_column {
                    let viewport_width = table.horizontal_scroll_handle.bounds().size.width;
                    if let Some(centered_x) = table.delegate().horizontal_center_offset_for_col(
                        table_col,
                        viewport_width,
                        cx,
                    ) {
                        let mut offset = table.horizontal_scroll_handle.offset();
                        offset.x = centered_x;
                        table.horizontal_scroll_handle.set_offset(offset);
                    }
                }
                cx.notify();
            });
        });
        if center_column {
            let table = self.table.clone();
            window.defer(cx, move |_, cx| {
                table.update(cx, |table, cx| {
                    let viewport_width = table.horizontal_scroll_handle.bounds().size.width;
                    if let Some(centered_x) = table.delegate().horizontal_center_offset_for_col(
                        table_col,
                        viewport_width,
                        cx,
                    ) {
                        let mut offset = table.horizontal_scroll_handle.offset();
                        offset.x = centered_x;
                        table.horizontal_scroll_handle.set_offset(offset);
                        cx.notify();
                    }
                });
            });
        }
        self.row_input.update(cx, |state, cx| {
            state.set_value((target_row + 1).to_string(), window, cx);
        });
        cx.notify();
    }

    fn apply_display_range(
        &mut self,
        anchor: (usize, usize),
        active: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_tab_advance_after_filter = None;
        let table_col = active.1 + 1;
        let visible_rows = self.table.read(cx).delegate().visible_rows_count();
        let active_doc = self
            .controller
            .read(cx)
            .scheduler()
            .active_document(self.window_id);
        let view_revision = self
            .controller
            .read(cx)
            .active_view_revision(self.window_id);
        let source_col = self
            .controller
            .read(cx)
            .active_document(self.window_id)
            .and_then(|doc| doc.columns.visible.get(active.1).copied());
        let resolved = self.controller.update(cx, |controller, cx| {
            controller.request_viewport_rows(self.window_id, active.0 as u64, visible_rows, cx);
            controller.extend_display_selection_active(
                self.window_id,
                DisplayCellCoord::new(anchor.0 as u64, anchor.1),
                DisplayCellCoord::new(active.0 as u64, active.1),
                cx,
            )
        });
        if resolved.is_some() {
            self.pending_display_cursor = None;
        } else {
            let selection_revision = self
                .controller
                .read(cx)
                .active_selection_revision(self.window_id);
            self.pending_display_cursor =
                match (active_doc, view_revision, selection_revision, source_col) {
                    (
                        Some(doc_id),
                        Some(view_revision),
                        Some(selection_revision),
                        Some(source_col),
                    ) => Some(PendingDisplayCursor {
                        doc_id,
                        view_revision,
                        selection_revision,
                        display_row: active.0,
                        source_col,
                        range_anchor: Some(DisplayCellCoord::new(anchor.0 as u64, anchor.1)),
                    }),
                    _ => None,
                };
        }
        self.with_suppressed_table_selection(cx, |this, cx| {
            this.table.update(cx, |table, cx| {
                table.set_selected_cell(active.0, table_col, cx);
                cx.notify();
            });
        });
        self.row_input.update(cx, |state, cx| {
            state.set_value((active.0 + 1).to_string(), window, cx);
        });
        cx.notify();
    }

    fn extend_grid_selection(
        &mut self,
        motion: CursorMotion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((total_rows, shown_cols)) = self.grid_dimensions(cx) else {
            return;
        };
        if total_rows == 0 || shown_cols == 0 {
            return;
        }
        let (anchor, current) =
            if let Some(range) = self.controller.read(cx).active_cell_range(self.window_id) {
                (
                    (range.anchor.row as usize, range.anchor.col),
                    (range.active.row as usize, range.active.col),
                )
            } else if let Some(cur) = self.current_display_cursor(cx) {
                (cur, cur)
            } else {
                ((0, 0), (0, 0))
            };
        let Some((next_row, next_col)) =
            step_display_cursor(Some(current), motion, total_rows, shown_cols)
        else {
            return;
        };
        self.apply_display_range(anchor, (next_row, next_col), window, cx);
    }

    fn move_grid_cursor(
        &mut self,
        motion: CursorMotion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((total_rows, shown_cols)) = self.grid_dimensions(cx) else {
            return;
        };
        let current = self.current_display_cursor(cx);
        let Some((next_row, next_col_idx)) =
            step_display_cursor(current, motion, total_rows, shown_cols)
        else {
            return;
        };
        self.apply_display_cursor(next_row, next_col_idx, false, window, cx);
    }

    fn handle_grid_table_motion(
        &mut self,
        motion: CursorMotion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.table.focus_handle(cx).is_focused(window)
            || self.editing
            || self.confirming
            || self.command_palette.read(cx).is_open()
            || self.grid_context_menu.is_some()
            || self.snapshot(cx).is_none()
        {
            return;
        }
        self.cancel_vim_pending(cx);
        self.move_grid_cursor(motion, window, cx);
        cx.stop_propagation();
    }

    fn handle_grid_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.table.focus_handle(cx).is_focused(window)
            || self.editing
            || self.confirming
            || self.command_palette.read(cx).is_open()
            || self.grid_context_menu.is_some()
            || self.snapshot(cx).is_none()
        {
            return;
        }
        let ks = &event.keystroke;
        let mods = GridKeyModifiers {
            control: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
            platform: ks.modifiers.platform,
            function: ks.modifiers.function,
        };

        // Explicit Tab contract: outside edit mode, Tab moves focus out of the grid.
        if ks.key == "tab" {
            self.cancel_vim_pending(cx);
            return;
        }

        // Escape cancels pending Vim `g` or an in-flight copy first; otherwise lets DataTable clear selection.
        if ks.key == "escape" {
            if self.cancel_vim_pending(cx) {
                cx.stop_propagation();
                return;
            }
            if self.cancel_active_copy() {
                self.set_message(AppMessage::status("Copy cancelled."), cx);
                cx.stop_propagation();
                return;
            }
            return;
        }

        #[cfg(target_os = "macos")]
        let primary = mods.platform && !mods.control && !mods.alt;
        #[cfg(not(target_os = "macos"))]
        let primary = mods.control && !mods.platform && !mods.alt;
        let primary_plain = primary && !mods.shift;
        let primary_shift = primary && mods.shift;
        let shift_only =
            mods.shift && !mods.control && !mods.alt && !mods.platform && !mods.function;
        let plain = !mods.control && !mods.alt && !mods.platform && !mods.shift && !mods.function;

        // Shift + navigation keys extend the display-space rectangular cell selection.
        let page_step = self.table.read(cx).delegate().visible_rows().len().max(1);
        let extend_motion = match ks.key.as_str() {
            "up" if shift_only => Some(CursorMotion::Up),
            "down" if shift_only => Some(CursorMotion::Down),
            "left" if shift_only => Some(CursorMotion::Left),
            "right" if shift_only => Some(CursorMotion::Right),
            "up" if primary_shift => Some(CursorMotion::DocStart),
            "down" if primary_shift => Some(CursorMotion::DocEnd),
            "left" if primary_shift => Some(CursorMotion::RowStart),
            "right" if primary_shift => Some(CursorMotion::RowEnd),
            "home" if primary_shift => Some(CursorMotion::DocStart),
            "end" if primary_shift => Some(CursorMotion::DocEnd),
            "home" if shift_only => Some(CursorMotion::RowStart),
            "end" if shift_only => Some(CursorMotion::RowEnd),
            "pageup" if shift_only => Some(CursorMotion::PageUp(page_step)),
            "pagedown" if shift_only => Some(CursorMotion::PageDown(page_step)),
            _ => None,
        };
        if let Some(motion) = extend_motion {
            self.cancel_vim_pending(cx);
            self.extend_grid_selection(motion, window, cx);
            cx.stop_propagation();
            return;
        }

        // Native arrow & navigation keys (always active when grid is focused).
        let native_motion = match ks.key.as_str() {
            "up" if plain => Some(CursorMotion::Up),
            "down" if plain => Some(CursorMotion::Down),
            "left" if plain => Some(CursorMotion::Left),
            "right" if plain => Some(CursorMotion::Right),
            "up" if primary_plain => Some(CursorMotion::DocStart),
            "down" if primary_plain => Some(CursorMotion::DocEnd),
            "left" if primary_plain => Some(CursorMotion::RowStart),
            "right" if primary_plain => Some(CursorMotion::RowEnd),
            "home" if primary_plain => Some(CursorMotion::DocStart),
            "end" if primary_plain => Some(CursorMotion::DocEnd),
            "home" if plain => Some(CursorMotion::RowStart),
            "end" if plain => Some(CursorMotion::RowEnd),
            "pageup" if plain => Some(CursorMotion::PageUp(page_step)),
            "pagedown" if plain => Some(CursorMotion::PageDown(page_step)),
            _ => None,
        };
        if let Some(motion) = native_motion {
            self.cancel_vim_pending(cx);
            self.move_grid_cursor(motion, window, cx);
            cx.stop_propagation();
            return;
        }

        if ks.key == "enter" && plain {
            self.cancel_vim_pending(cx);
            self.edit_action(&EditCell, window, cx);
            cx.stop_propagation();
            return;
        }

        // `/` opens Quick Filter (Query Bar) from focused grid outside text inputs & IME.
        if !event.prefer_character_input
            && (ks.key == "/" || ks.key_char.as_deref() == Some("/"))
            && !mods.shift
            && !conflicts_with_voiceover_or_shortcut(mods)
        {
            self.cancel_vim_pending(cx);
            self.open_quick_filter(window, cx);
            cx.stop_propagation();
            return;
        }

        // Opt-in Vim motions (strictly off by default, never firing under IME or VoiceOver chords).
        let vim_enabled = self.controller.read(cx).vim_motions_enabled();
        match self.vim_state.handle_key_at(
            vim_enabled,
            &ks.key,
            ks.key_char.as_deref(),
            mods,
            event.prefer_character_input,
            Instant::now(),
        ) {
            VimAction::Move(motion) => {
                self.vim_timeout_task = None;
                self.move_grid_cursor(motion, window, cx);
                cx.stop_propagation();
            }
            VimAction::FindNext => {
                self.vim_timeout_task = None;
                self.find_next_action(&FindNext, window, cx);
                cx.stop_propagation();
            }
            VimAction::FindPrevious => {
                self.vim_timeout_task = None;
                self.find_previous_action(&FindPrevious, window, cx);
                cx.stop_propagation();
            }
            VimAction::PendingKey(_) => {
                let pending_gen = self.vim_state.pending_generation();
                self.vim_timeout_task = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(VIM_GG_TIMEOUT).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.vim_state.expire_generation(pending_gen) {
                            this.vim_timeout_task = None;
                            cx.notify();
                        }
                    });
                }));
                cx.notify();
                cx.stop_propagation();
            }
            VimAction::ClearedPending => {
                self.vim_timeout_task = None;
                cx.notify();
            }
            VimAction::Ignored => {}
        }
    }

    fn jump_to_column_from_palette(
        &mut self,
        window_id: WindowId,
        doc_id: DocumentId,
        source_col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window_id != self.window_id {
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.jump_to_source_column_active(window_id, doc_id, source_col, cx)
        });
        match result {
            Ok((table_col, was_hidden, col_name)) => {
                if was_hidden {
                    self.table.update(cx, |table, cx| {
                        refresh_grid_table(table, true, cx);
                        cx.notify();
                    });
                }
                let target_row = self.current_display_cursor(cx).map_or(0, |(row, _)| row);
                let display_col_idx = table_col.saturating_sub(1);
                self.apply_display_cursor(target_row, display_col_idx, true, window, cx);
                if was_hidden {
                    self.set_message(
                        AppMessage::status(format!(
                            "Shown and jumped to column #{} ({col_name}).",
                            source_col + 1
                        )),
                        cx,
                    );
                } else {
                    self.controller.update(cx, |controller, cx| {
                        controller.set_window_message(self.window_id, None, cx);
                    });
                }
                self.restore_grid_focus(window, cx);
            }
            Err(error) => {
                self.set_message(AppMessage::warning(error), cx);
                self.restore_grid_focus(window, cx);
            }
        }
    }

    fn jump_to_row_from_palette(
        &mut self,
        window_id: WindowId,
        doc_id: DocumentId,
        row_1based: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window_id != self.window_id {
            return;
        }
        let result = self
            .controller
            .read(cx)
            .jump_to_display_row_active(window_id, doc_id, row_1based);
        match result {
            Ok(table_row) => {
                let target_col_idx = self.current_display_cursor(cx).map_or(0, |(_, col)| col);
                self.apply_display_cursor(table_row, target_col_idx, false, window, cx);
                self.controller.update(cx, |controller, cx| {
                    controller.set_window_message(self.window_id, None, cx);
                });
                self.restore_grid_focus(window, cx);
            }
            Err(error) => {
                self.set_message(AppMessage::error(error), cx);
                self.restore_grid_focus(window, cx);
            }
        }
    }

    fn execute_palette_command(
        &mut self,
        window_id: WindowId,
        doc_id: Option<DocumentId>,
        command: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window_id != self.window_id {
            return;
        }
        let (enabled, reason) = self
            .controller
            .read(cx)
            .evaluate_command_for_captured_document(window_id, doc_id, command);
        if !enabled {
            if let Some(reason) = reason {
                self.set_message(AppMessage::warning(reason), cx);
            }
            self.restore_grid_focus(window, cx);
            return;
        }
        let mut restore_focus = true;
        match command {
            CommandId::GoToRowOrColumn => {
                restore_focus = false;
                self.go_to_row_or_column_action(&GoToRowOrColumn, window, cx);
            }
            CommandId::Find => {
                restore_focus = false;
                self.find_action(&FindText, window, cx);
            }
            CommandId::FindNext => {
                let will_open =
                    !self.find_bar.read(cx).is_open() && !self.find_bar.read(cx).has_query(cx);
                restore_focus = !will_open;
                self.find_next_action(&FindNext, window, cx);
            }
            CommandId::FindPrevious => {
                let will_open =
                    !self.find_bar.read(cx).is_open() && !self.find_bar.read(cx).has_query(cx);
                restore_focus = !will_open;
                self.find_previous_action(&FindPrevious, window, cx);
            }
            CommandId::Replace => {
                restore_focus = false;
                self.replace_action(&ReplaceText, window, cx);
            }
            CommandId::ToggleQueryBar => {
                let will_open = !self.query_bar.read(cx).is_open();
                restore_focus = !will_open;
                self.toggle_query_bar_action(&ToggleQueryBar, window, cx);
            }
            CommandId::ToggleCellInspector => {
                let will_open = !self.cell_inspector.read(cx).is_open();
                restore_focus = !will_open;
                self.toggle_cell_inspector_action(&ToggleCellInspector, window, cx);
            }
            CommandId::Filters => {
                restore_focus = false;
                self.toggle_filters_action(&ToggleFilters, window, cx);
            }
            CommandId::Columns => {
                restore_focus = false;
                self.toggle_columns_action(&ToggleColumns, window, cx);
            }
            CommandId::ToggleVimMotions => {
                self.toggle_vim_motions_action(&ToggleVimMotions, window, cx);
            }
            CommandId::ToggleWordWrap => self.toggle_word_wrap_action(&ToggleWordWrap, window, cx),
            CommandId::ShowAllWhitespace => {
                self.toggle_whitespace_action(&ShowAllWhitespace, window, cx);
            }
            CommandId::ToggleSemanticTinting => {
                self.toggle_semantic_tinting_action(&ToggleSemanticTinting, window, cx);
            }
            CommandId::ToggleFocusMode => {
                self.toggle_focus_mode_action(&ToggleFocusMode, window, cx);
            }
            CommandId::PinSelectedColumn => {
                self.pin_selected_column_action(&PinSelectedColumn, window, cx);
            }
            CommandId::UnpinSelectedColumn => {
                self.unpin_selected_column_action(&UnpinSelectedColumn, window, cx);
            }
            CommandId::UnpinAllColumns => {
                self.unpin_all_columns_action(&UnpinAllColumns, window, cx);
            }
            CommandId::ToggleBookmark => {
                self.toggle_bookmark_action(&ToggleBookmark, window, cx);
            }
            CommandId::NextBookmark => self.next_bookmark_action(&NextBookmark, window, cx),
            CommandId::PreviousBookmark => {
                self.previous_bookmark_action(&PreviousBookmark, window, cx);
            }
            CommandId::ClearBookmarks => self.clear_bookmarks_action(&ClearBookmarks, window, cx),
            CommandId::ToggleBookmarksPanel => {
                restore_focus = false;
                self.toggle_bookmarks_action(&ToggleBookmarks, window, cx);
            }
            CommandId::EditCell => {
                restore_focus = false;
                self.edit_action(&EditCell, window, cx);
            }
            CommandId::RenameHeader => {
                restore_focus = false;
                self.rename_header_action(&RenameHeader, window, cx);
            }
            CommandId::Copy => self.copy_action(&CopySelection, window, cx),
            CommandId::CopyAsTsv => self.copy_as_tsv_action(&CopyAsTsv, window, cx),
            CommandId::CopyAsCsv => self.copy_as_csv_action(&CopyAsCsv, window, cx),
            CommandId::CopyAsJson => self.copy_as_json_action(&CopyAsJson, window, cx),
            CommandId::CopyAsSqlIn => self.copy_as_sql_in_action(&CopyAsSqlIn, window, cx),
            CommandId::CopyAsMarkdown => {
                self.copy_as_markdown_action(&CopyAsMarkdown, window, cx);
            }
            CommandId::Undo => self.undo_action(&UndoEdit, window, cx),
            CommandId::Redo => self.redo_action(&RedoEdit, window, cx),
            CommandId::SortRows => {
                restore_focus = false;
                self.sort_rows_action(&SortRows, window, cx);
            }
            CommandId::FindDuplicates => {
                restore_focus = false;
                self.find_duplicates_action(&FindDuplicates, window, cx);
            }
            CommandId::CleanupColumns => {
                restore_focus = false;
                self.cleanup_columns_action(&CleanupColumns, window, cx);
            }
            CommandId::InsertRows => {
                restore_focus = false;
                self.insert_rows_action(&InsertRows, window, cx);
            }
            CommandId::InsertColumns => {
                restore_focus = false;
                self.insert_columns_action(&InsertColumns, window, cx);
            }
            CommandId::DeleteSelectedRows => {
                self.delete_selected_rows_action(&DeleteSelectedRows, window, cx);
            }
            CommandId::DeleteSelectedColumns => {
                self.delete_selected_columns_action(&DeleteSelectedColumns, window, cx);
            }
            CommandId::MoveColumns => {
                restore_focus = false;
                self.move_columns_action(&MoveColumns, window, cx);
            }
            CommandId::SplitColumn => {
                restore_focus = false;
                self.split_column_action(&SplitColumn, window, cx);
            }
            CommandId::CombineColumns => {
                restore_focus = false;
                self.combine_columns_action(&CombineColumns, window, cx);
            }
            CommandId::ToggleLiveWatch => {
                self.toggle_live_watch_action(&ToggleLiveWatch, window, cx);
            }
            CommandId::PauseResumeIndexing => {
                self.pause_resume_indexing_action(&PauseResumeIndexing, window, cx);
            }
            CommandId::VerifySectionBoundary => {
                self.verify_section_boundary_action(&VerifySectionBoundary, window, cx);
            }
            CommandId::Open => {
                restore_focus = false;
                self.open_action(&OpenFile, window, cx);
            }
            CommandId::OpenSection => {
                restore_focus = false;
                self.open_section_action(&OpenSection, window, cx);
            }
            CommandId::Save => self.save_action(&SaveFile, window, cx),
            CommandId::SaveAs => {
                restore_focus = false;
                self.save_as_action(&SaveAsFile, window, cx);
            }
            CommandId::SaveAsUtf8 => {
                restore_focus = false;
                self.save_as_utf8_action(&SaveAsUtf8, window, cx);
            }
            CommandId::ExportJson => {
                restore_focus = false;
                self.export_json_action(&ExportJson, window, cx);
            }
            CommandId::ExportFiltered => {
                restore_focus = false;
                self.export_filtered_action(&ExportFiltered, window, cx);
            }
            CommandId::ReloadFromDisk => self.reload_action(&ReloadFromDisk, window, cx),
            CommandId::DiscardChanges => self.discard_action(&DiscardChanges, window, cx),
            CommandId::SplitFile => {
                restore_focus = false;
                self.split_file_action(&SplitFile, window, cx);
            }
            CommandId::CombineFiles => {
                restore_focus = false;
                self.combine_files_action(&CombineFiles, window, cx);
            }
            CommandId::JoinFiles => {
                restore_focus = false;
                self.join_files_action(&JoinFiles, window, cx);
            }
            CommandId::InspectFile => {
                restore_focus = false;
                self.inspect_file_action(&InspectFile, window, cx);
            }
            CommandId::TemporaryStorage => {
                restore_focus = false;
                self.temporary_storage_action(&TemporaryStorage, window, cx);
            }
            CommandId::ThemeSystem => self.theme_system_action(&ThemeSystem, window, cx),
            CommandId::ThemeLight => self.theme_light_action(&ThemeLight, window, cx),
            CommandId::ThemeDark => self.theme_dark_action(&ThemeDark, window, cx),
            CommandId::ThemeOmarchy => self.theme_omarchy_action(&ThemeOmarchy, window, cx),
            CommandId::ThemeCustom => {
                restore_focus = false;
                self.theme_custom_action(&ThemeCustom, window, cx);
            }
            CommandId::Keybindings => {
                restore_focus = false;
                self.open_keybindings_action(&OpenKeybindings, window, cx);
            }
            CommandId::NewWindow => {
                restore_focus = false;
                self.new_window_action(&NewWindow, window, cx);
            }
            CommandId::CloseTab => self.close_tab_action(&CloseTab, window, cx),
            CommandId::MoveTabToNewWindow => {
                self.move_tab_to_new_window_action(&MoveTabToNewWindow, window, cx);
            }
            CommandId::NextTab => self.next_tab_action(&NextTab, window, cx),
            CommandId::PreviousTab => self.previous_tab_action(&PreviousTab, window, cx),
            CommandId::CheckForUpdates => {
                restore_focus = false;
                self.check_for_updates_action(&CheckForUpdates, window, cx);
            }
            CommandId::UpdateSettings => {
                restore_focus = false;
                self.update_settings_action(&UpdateSettings, window, cx);
            }
            _ => {}
        }
        if restore_focus {
            self.restore_grid_focus(window, cx);
        }
    }

    fn restore_grid_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming {
            return;
        }
        // Closing a workflow can open the first document in this window.
        // Choose the focus target after the result button has finished.
        let weak = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(view) = weak.upgrade() else { return };
            let view = view.read(cx);
            if view.editing || view.confirming || view.command_palette.read(cx).is_open() {
                return;
            }
            let focus = if view
                .controller
                .read(cx)
                .active_document(view.window_id)
                .is_some()
            {
                view.table.focus_handle(cx)
            } else {
                view.focus_handle.clone()
            };
            focus.focus(window, cx);
        });
    }

    fn close_grid_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.grid_context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn close_grid_context_menu_and_restore_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.grid_context_menu.take().is_some() {
            self.restore_grid_focus(window, cx);
            cx.notify();
        }
    }

    fn install_grid_context_menu(
        &mut self,
        menu: Entity<PopupMenu>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dismiss_sub =
            cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
                this.grid_context_menu = None;
                this.restore_grid_focus(window, cx);
                cx.notify();
            });
        menu.focus_handle(cx).focus(window, cx);
        self.grid_context_menu = Some(ActiveGridContextMenu {
            menu,
            position,
            _dismiss_sub: dismiss_sub,
        });
        cx.notify();
    }

    fn handle_grid_action(
        &mut self,
        action: GridAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        self.panels.update(cx, |p, cx| p.close(window, cx));
        match action {
            GridAction::ColumnContextMenu {
                source_col,
                position,
            } => self.open_column_context_menu(source_col, position, window, cx),
            GridAction::RowContextMenu {
                table_row,
                source_row,
                position,
            } => self.open_row_context_menu(Some(table_row), source_row, position, window, cx),
            GridAction::CellContextMenu {
                table_row,
                table_col,
                source_row,
                source_col,
                position,
            } => self.open_cell_context_menu(
                table_row, table_col, source_row, source_col, position, window, cx,
            ),
            GridAction::ShiftSelectCell {
                table_row,
                table_col,
            } => {
                if table_col == 0 {
                    return;
                }
                let target = (table_row, table_col - 1);
                let anchor = self
                    .controller
                    .read(cx)
                    .active_cell_range(self.window_id)
                    .map(|range| (range.anchor.row as usize, range.anchor.col))
                    .or_else(|| self.current_display_cursor(cx))
                    .unwrap_or(target);
                self.apply_display_range(anchor, target, window, cx);
            }
            GridAction::RenameHeader { source_col } => {
                self.close_grid_context_menu(cx);
                self.show_header_rename_dialog(Some(source_col), window, cx);
            }
        }
    }

    fn open_context_menu_action(
        &mut self,
        _: &OpenContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let default_pos = Point::new(px(140.), px(140.));
        let target_col = {
            let controller = self.controller.read(cx);
            controller.active_document(self.window_id).and_then(|doc| {
                doc.column_selection_anchor
                    .filter(|c| doc.selected_columns.contains(c))
                    .or_else(|| doc.selected_columns.iter().next().copied())
            })
        };
        if let Some(source_col) = target_col {
            self.open_column_context_menu(source_col, default_pos, window, cx);
            return;
        }
        let target_row = {
            let controller = self.controller.read(cx);
            controller
                .active_document(self.window_id)
                .and_then(|doc| match doc.selection {
                    Some(GridSelection::Row { row }) => Some(row),
                    _ => doc.selected_rows.first(),
                })
        };
        if let Some(source_row) = target_row {
            let table_row = self
                .table
                .read(cx)
                .delegate()
                .display_row_for_source(source_row, cx);
            self.open_row_context_menu(table_row, source_row, default_pos, window, cx);
            return;
        }
        if let Some((table_row, table_col)) = self.table.read(cx).selected_cell()
            && table_col > 0
            && let Some((source_row, source_col)) = self
                .table
                .read(cx)
                .delegate()
                .cell_at(table_row, table_col, cx)
        {
            self.open_cell_context_menu(
                table_row,
                table_col,
                source_row,
                source_col,
                default_pos,
                window,
                cx,
            );
        }
    }

    fn open_column_context_menu(
        &mut self,
        source_col: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |controller, cx| {
            controller.ensure_column_selected_for_context_menu(self.window_id, source_col, cx);
        });
        let Some((
            can_insert_col,
            can_rename,
            can_structural,
            selected_count,
            total_columns,
            is_pinned,
            pinned_count,
        )) = ({
            let controller = self.controller.read(cx);
            controller.active_document(self.window_id).map(|doc| {
                let structural_ok = doc.structural_edit_disabled_reason().is_none()
                    && doc.structural_job.is_none()
                    && doc.pending_materialization.is_none();
                (
                    doc.insertion_disabled_reason(false).is_none() && structural_ok,
                    doc.header_is_editable(source_col),
                    structural_ok,
                    doc.selected_columns.len(),
                    doc.known_width(),
                    doc.columns.is_pinned(source_col),
                    doc.columns.pinned_count(),
                )
            })
        })
        else {
            return;
        };

        let weak = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            let w_before = weak.clone();
            let w_after = weak.clone();
            let w_rename = weak.clone();
            let w_pin = weak.clone();
            let w_unpin_all = weak.clone();
            let w_clean = weak.clone();
            let w_split = weak.clone();
            let w_combine = weak.clone();
            let w_move = weak.clone();
            let w_delete = weak.clone();
            let w_dups = weak.clone();
            let w_sort = weak.clone();
            let before_pos = (source_col as u64).saturating_add(1);
            let after_pos = (source_col as u64).saturating_add(2);

            let menu = menu
                .item(
                    PopupMenuItem::new("Insert Columns Before…")
                        .disabled(!can_insert_col)
                        .on_click(move |_, window, cx| {
                            let _ = w_before.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.open_insert_columns_at(before_pos, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("Insert Columns After…")
                        .disabled(!can_insert_col)
                        .on_click(move |_, window, cx| {
                            let _ = w_after.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.open_insert_columns_at(after_pos, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("Rename Column Header…")
                        .disabled(!can_rename)
                        .on_click(move |_, window, cx| {
                            let _ = w_rename.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.show_header_rename_dialog(Some(source_col), window, cx);
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(if is_pinned {
                        "Unpin Column"
                    } else {
                        "Pin Column Left"
                    })
                    .disabled(!is_pinned && pinned_count >= quarry_workbench::MAX_PINNED_COLUMNS)
                    .on_click(move |_, window, cx| {
                        let _ = w_pin.update(cx, |this, cx| {
                            this.close_grid_context_menu_and_restore_focus(window, cx);
                            this.set_column_pinned(source_col, !is_pinned, cx);
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new("Unpin All Columns")
                        .disabled(pinned_count == 0)
                        .on_click(move |_, window, cx| {
                            let _ = w_unpin_all.update(cx, |this, cx| {
                                this.close_grid_context_menu_and_restore_focus(window, cx);
                                this.unpin_all_columns_action(&UnpinAllColumns, window, cx);
                            });
                        }),
                );

            menu.separator()
                .item(
                    PopupMenuItem::new("Clean Up Columns…")
                        .disabled(!(can_structural && selected_count >= 1))
                        .on_click(move |_, window, cx| {
                            let _ = w_clean.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.cleanup_columns_action(&CleanupColumns, window, cx);
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Split Selected Column…")
                        .disabled(!(can_structural && selected_count == 1))
                        .on_click(move |_, window, cx| {
                            let _ = w_split.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.split_column_action(&SplitColumn, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("Combine Selected Columns…")
                        .disabled(!(can_structural && selected_count >= 2))
                        .on_click(move |_, window, cx| {
                            let _ = w_combine.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.combine_columns_action(&CombineColumns, window, cx);
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Move Selected Columns…")
                        .disabled(!(can_structural && selected_count >= 1))
                        .on_click(move |_, window, cx| {
                            let _ = w_move.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.move_columns_action(&MoveColumns, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("Delete Selected Columns")
                        .disabled(
                            !(can_structural
                                && selected_count >= 1
                                && selected_count < total_columns),
                        )
                        .on_click(move |_, window, cx| {
                            let _ = w_delete.update(cx, |this, cx| {
                                this.close_grid_context_menu_and_restore_focus(window, cx);
                                this.delete_selected_columns_action(
                                    &DeleteSelectedColumns,
                                    window,
                                    cx,
                                );
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Find Duplicates…")
                        .disabled(!(can_structural && selected_count >= 1))
                        .on_click(move |_, window, cx| {
                            let _ = w_dups.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.find_duplicates_action(&FindDuplicates, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("Sort Rows…")
                        .disabled(!(can_structural && selected_count == 1))
                        .on_click(move |_, window, cx| {
                            let _ = w_sort.update(cx, |this, cx| {
                                this.close_grid_context_menu(cx);
                                this.sort_rows_action(&SortRows, window, cx);
                            });
                        }),
                )
        });
        self.install_grid_context_menu(menu, position, window, cx);
    }

    fn open_row_context_menu(
        &mut self,
        table_row: Option<usize>,
        source_row: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |controller, cx| {
            controller.ensure_row_selected_for_context_menu(self.window_id, source_row, cx);
        });
        if let Some(table_row) = table_row {
            self.table.update(cx, |table, cx| {
                table.delegate().record_gutter_mouse_selection(table_row);
                table.set_selected_cell(table_row, 0, cx);
            });
        }
        let Some((bookmarked, can_insert_rows, can_delete_rows, display_row)) = ({
            let controller = self.controller.read(cx);
            controller.active_document(self.window_id).map(|doc| {
                let row_structural_ok = doc.row_structural_edit_disabled_reason().is_none()
                    && doc.structural_job.is_none()
                    && doc.pending_materialization.is_none();
                let data_row_1based = source_row.saturating_sub(doc.data_start).saturating_add(1);
                (
                    doc.bookmarks.contains_row(source_row),
                    doc.insertion_disabled_reason(true).is_none() && row_structural_ok,
                    row_structural_ok && !doc.selected_rows.is_empty(),
                    data_row_1based,
                )
            })
        }) else {
            return;
        };

        let weak = cx.weak_entity();
        let bookmark_label = if bookmarked {
            "Remove Bookmark"
        } else {
            "Add Bookmark"
        };
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            let w_bm = weak.clone();
            let w_above = weak.clone();
            let w_below = weak.clone();
            let w_copy = weak.clone();
            let w_del = weak.clone();

            menu.item(
                PopupMenuItem::new(bookmark_label).on_click(move |_, window, cx| {
                    let _ = w_bm.update(cx, |this, cx| {
                        this.close_grid_context_menu_and_restore_focus(window, cx);
                        let res = this.controller.update(cx, |controller, cx| {
                            controller.toggle_bookmark_row_active(this.window_id, source_row, cx)
                        });
                        if let Err(error) = res {
                            this.set_message(AppMessage::warning(error), cx);
                        }
                        this.table.update(cx, |_, cx| cx.notify());
                    });
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Insert Rows Above…")
                    .disabled(!can_insert_rows)
                    .on_click(move |_, window, cx| {
                        let _ = w_above.update(cx, |this, cx| {
                            this.close_grid_context_menu(cx);
                            this.open_insert_rows_at(display_row, window, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("Insert Rows Below…")
                    .disabled(!can_insert_rows)
                    .on_click(move |_, window, cx| {
                        let _ = w_below.update(cx, |this, cx| {
                            this.close_grid_context_menu(cx);
                            this.open_insert_rows_at(display_row.saturating_add(1), window, cx);
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Copy Row").on_click(move |_, window, cx| {
                    let _ = w_copy.update(cx, |this, cx| {
                        this.close_grid_context_menu_and_restore_focus(window, cx);
                        match this
                            .controller
                            .update(cx, |c, _| c.copy_row_active(this.window_id, source_row))
                        {
                            Ok(text) => {
                                this.claim_clipboard_generation(cx);
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                                this.set_message(AppMessage::status("Copied row."), cx);
                            }
                            Err(error) => this.set_message(AppMessage::warning(error), cx),
                        }
                    });
                }),
            )
            .item(
                PopupMenuItem::new("Delete Selected Rows")
                    .disabled(!can_delete_rows)
                    .on_click(move |_, window, cx| {
                        let _ = w_del.update(cx, |this, cx| {
                            this.close_grid_context_menu_and_restore_focus(window, cx);
                            this.delete_selected_rows_action(&DeleteSelectedRows, window, cx);
                        });
                    }),
            )
        });
        self.install_grid_context_menu(menu, position, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_cell_context_menu(
        &mut self,
        table_row: usize,
        table_col: usize,
        source_row: u64,
        source_col: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_range = self
            .controller
            .read(cx)
            .active_cell_range(self.window_id)
            .filter(|range| {
                range.is_multi_cell()
                    && table_col > 0
                    && range.contains(table_row as u64, table_col - 1)
            });
        if active_range.is_none() {
            self.controller.update(cx, |controller, cx| {
                controller.select_cell_active(self.window_id, Some((source_row, source_col)), cx);
            });
            self.with_suppressed_table_selection(cx, |this, cx| {
                this.table.update(cx, |table, cx| {
                    table.set_selected_cell(table_row, table_col, cx);
                });
            });
        }
        let raw_opt = self
            .table
            .read(cx)
            .delegate()
            .cell_raw_value(table_row, table_col, cx)
            .and_then(|(_, _, raw)| raw);
        let Some((can_filter, can_edit, filter_case)) = ({
            let controller = self.controller.read(cx);
            controller.active_document(self.window_id).map(|doc| {
                let filter_ok = raw_opt.is_some()
                    && doc.is_filter_ready()
                    && doc.search_job.is_none()
                    && doc.filter_job.is_none()
                    && doc.export_job.is_none()
                    && doc.structural_job.is_none();
                let edit_ok = raw_opt
                    .as_deref()
                    .is_some_and(|raw| doc.cell_edit_disabled_reason(Some(raw)).is_none());
                let case = doc
                    .filter_query
                    .as_ref()
                    .map_or(CaseSensitivity::Insensitive, |q| q.case_sensitivity);
                (filter_ok, edit_ok, case)
            })
        }) else {
            return;
        };

        let weak = cx.weak_entity();
        let raw_shared = raw_opt.map(std::sync::Arc::new);
        let raw_for_eq = raw_shared.clone();
        let raw_for_neq = raw_shared.clone();
        let can_export_json = self.command_enabled(CommandId::ExportJson, cx);
        let has_value = raw_shared.is_some();

        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            let w_inspect = weak.clone();
            let w_eq = weak.clone();
            let w_neq = weak.clone();
            let w_copy = weak.clone();
            let w_tsv = weak.clone();
            let w_csv = weak.clone();
            let w_json = weak.clone();
            let w_export_json = weak.clone();
            let w_sql = weak.clone();
            let w_md = weak.clone();
            let w_edit = weak.clone();

            let copy_primary = if let Some(range) = active_range {
                PopupMenuItem::new(format!("Copy Range ({})", range.summary_label())).on_click(
                    move |_, window, cx| {
                        let _ = w_copy.update(cx, |this, cx| {
                            this.close_grid_context_menu_and_restore_focus(window, cx);
                            this.start_smart_copy(SmartCopyFormat::Tsv, window, cx);
                        });
                    },
                )
            } else {
                PopupMenuItem::new("Copy Cell")
                    .disabled(!has_value)
                    .on_click(move |_, window, cx| {
                        let _ = w_copy.update(cx, |this, cx| {
                            this.close_grid_context_menu_and_restore_focus(window, cx);
                            match this.controller.update(cx, |c, _| {
                                c.copy_cell_active(this.window_id, source_row, source_col)
                            }) {
                                Ok(text) => {
                                    this.claim_clipboard_generation(cx);
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    this.set_message(AppMessage::status("Copied cell."), cx);
                                }
                                Err(error) => this.set_message(AppMessage::warning(error), cx),
                            }
                        });
                    })
            };

            let mut menu = menu
                .item(
                    PopupMenuItem::new("Inspect Cell").on_click(move |_, window, cx| {
                        let _ = w_inspect.update(cx, |this, cx| {
                            this.close_grid_context_menu(cx);
                            this.controller.update(cx, |controller, cx| {
                                controller.set_cell_selection_preserving_range(
                                    this.window_id,
                                    source_row,
                                    source_col,
                                    cx,
                                );
                            });
                            this.cell_inspector
                                .update(cx, |inspector, cx| inspector.open_and_focus(window, cx));
                        });
                    }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Filter to This Value")
                        .disabled(!can_filter)
                        .on_click(move |_, window, cx| {
                            let Some(bytes) = raw_for_eq.as_deref() else {
                                return;
                            };
                            let value = bytes.clone();
                            let _ = w_eq.update(cx, |this, cx| {
                                this.close_grid_context_menu_and_restore_focus(window, cx);
                                this.apply_quick_cell_filter(
                                    source_col,
                                    value,
                                    true,
                                    filter_case,
                                    window,
                                    cx,
                                );
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("Filter Out This Value")
                        .disabled(!can_filter)
                        .on_click(move |_, window, cx| {
                            let Some(bytes) = raw_for_neq.as_deref() else {
                                return;
                            };
                            let value = bytes.clone();
                            let _ = w_neq.update(cx, |this, cx| {
                                this.close_grid_context_menu_and_restore_focus(window, cx);
                                this.apply_quick_cell_filter(
                                    source_col,
                                    value,
                                    false,
                                    filter_case,
                                    window,
                                    cx,
                                );
                            });
                        }),
                )
                .separator()
                .item(copy_primary);

            if active_range.is_none() {
                menu = menu.item(PopupMenuItem::new("Copy as TSV").on_click(
                    move |_, window, cx| {
                        let _ = w_tsv.update(cx, |this, cx| {
                            this.close_grid_context_menu_and_restore_focus(window, cx);
                            this.start_smart_copy(SmartCopyFormat::Tsv, window, cx);
                        });
                    },
                ));
            }

            menu.item(
                PopupMenuItem::new("Copy as CSV").on_click(move |_, window, cx| {
                    let _ = w_csv.update(cx, |this, cx| {
                        this.close_grid_context_menu_and_restore_focus(window, cx);
                        this.start_smart_copy(SmartCopyFormat::Csv, window, cx);
                    });
                }),
            )
            .item(
                PopupMenuItem::new("Copy as JSON").on_click(move |_, window, cx| {
                    let _ = w_json.update(cx, |this, cx| {
                        this.close_grid_context_menu_and_restore_focus(window, cx);
                        this.start_smart_copy(SmartCopyFormat::Json, window, cx);
                    });
                }),
            )
            .item(
                PopupMenuItem::new("Copy as SQL IN (…)").on_click(move |_, window, cx| {
                    let _ = w_sql.update(cx, |this, cx| {
                        this.close_grid_context_menu_and_restore_focus(window, cx);
                        this.start_smart_copy(SmartCopyFormat::SqlIn, window, cx);
                    });
                }),
            )
            .item(
                PopupMenuItem::new("Copy as Markdown").on_click(move |_, window, cx| {
                    let _ = w_md.update(cx, |this, cx| {
                        this.close_grid_context_menu_and_restore_focus(window, cx);
                        this.start_smart_copy(SmartCopyFormat::Markdown, window, cx);
                    });
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Export Selection to JSON…")
                    .disabled(!can_export_json)
                    .on_click(move |_, window, cx| {
                        let _ = w_export_json.update(cx, |this, cx| {
                            this.close_grid_context_menu(cx);
                            this.open_json_export(true, window, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("Edit Cell…")
                    .disabled(!can_edit)
                    .on_click(move |_, window, cx| {
                        let _ = w_edit.update(cx, |this, cx| {
                            this.close_grid_context_menu(cx);
                            let current = this
                                .table
                                .read(cx)
                                .delegate()
                                .cell_at(table_row, table_col, cx);
                            if current != Some((source_row, source_col)) {
                                this.restore_grid_focus(window, cx);
                                return;
                            }
                            this.edit_cell(table_row, table_col, window, cx);
                        });
                    }),
            )
        });
        self.install_grid_context_menu(menu, position, window, cx);
    }

    fn apply_quick_cell_filter(
        &mut self,
        source_col: usize,
        value: Vec<u8>,
        equals: bool,
        case_sensitivity: CaseSensitivity,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.table
            .update(cx, |table, cx| table.scroll_to_row(0, cx));
        self.row_input
            .update(cx, |state, cx| state.set_value("1", window, cx));
        let res = self.controller.update(cx, |controller, cx| {
            controller.filter_by_cell_value_active(
                self.window_id,
                source_col,
                value,
                equals,
                case_sensitivity,
                cx,
            )
        });
        if let Err(error) = res {
            self.set_message(AppMessage::error(error), cx);
        }
    }

    fn handle_dropped_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        if self.editing || self.confirming {
            self.set_message(
                AppMessage::warning(
                    "Apply or cancel the open dialog before dropping files onto this window.",
                ),
                cx,
            );
            return;
        }
        let files: Vec<PathBuf> = paths.into_iter().filter(|path| !path.is_dir()).collect();
        if files.is_empty() {
            self.set_message(
                AppMessage::warning(
                    "Drop one or more delimited files (folders cannot be opened directly).",
                ),
                cx,
            );
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.open_paths(self.window_id, files, OpenOptions::default(), None, cx)
        });
        if let Err(error) = result {
            self.set_message(error, cx);
        }
    }

    fn toggle_columns_action(
        &mut self,
        _: &ToggleColumns,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_enabled(CommandId::Columns, cx) {
            self.panels
                .update(cx, |panels, cx| panels.open_tool(Tool::Columns, window, cx));
        }
    }

    fn toggle_filters_action(
        &mut self,
        _: &ToggleFilters,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_enabled(CommandId::Filters, cx) {
            self.panels
                .update(cx, |panels, cx| panels.open_tool(Tool::Filters, window, cx));
        }
    }

    fn toggle_query_bar_action(
        &mut self,
        _: &ToggleQueryBar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_enabled(CommandId::Filters, cx) {
            self.query_bar.update(cx, |bar, cx| bar.toggle(window, cx));
        }
    }

    fn toggle_cell_inspector_action(
        &mut self,
        _: &ToggleCellInspector,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming || self.command_palette.read(cx).is_open() {
            return;
        }
        if self.command_enabled(CommandId::ToggleCellInspector, cx) {
            self.cell_inspector
                .update(cx, |inspector, cx| inspector.toggle(window, cx));
        }
    }

    fn toggle_bookmarks_action(
        &mut self,
        _: &ToggleBookmarks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_enabled(CommandId::ToggleBookmarksPanel, cx) {
            self.panels.update(cx, |panels, cx| {
                panels.open_tool(Tool::Bookmarks, window, cx)
            });
        }
    }

    fn toggle_bookmark_action(
        &mut self,
        _: &ToggleBookmark,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::ToggleBookmark, cx) {
            return;
        }
        if self.has_pending_cursor_for_active_doc(cx) {
            self.set_message(
                AppMessage::status("Waiting for the selected row to finish loading…"),
                cx,
            );
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.toggle_bookmark_active(self.window_id, cx)
        });
        if let Err(error) = result {
            self.set_message(AppMessage::warning(error), cx);
        } else {
            self.table.update(cx, |_, cx| cx.notify());
        }
    }

    fn next_bookmark_action(&mut self, _: &NextBookmark, _: &mut Window, cx: &mut Context<Self>) {
        if !self.command_enabled(CommandId::NextBookmark, cx) {
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.step_bookmark_active(self.window_id, true, cx)
        });
        match result {
            Ok((table_row, _)) => {
                self.table.update(cx, |table, cx| {
                    table.scroll_to_row(table_row, cx);
                    cx.notify();
                });
            }
            Err(error) => self.set_message(AppMessage::warning(error), cx),
        }
    }

    fn previous_bookmark_action(
        &mut self,
        _: &PreviousBookmark,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::PreviousBookmark, cx) {
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.step_bookmark_active(self.window_id, false, cx)
        });
        match result {
            Ok((table_row, _)) => {
                self.table.update(cx, |table, cx| {
                    table.scroll_to_row(table_row, cx);
                    cx.notify();
                });
            }
            Err(error) => self.set_message(AppMessage::warning(error), cx),
        }
    }

    fn clear_bookmarks_action(
        &mut self,
        _: &ClearBookmarks,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::ClearBookmarks, cx) {
            return;
        }
        self.controller.update(cx, |controller, cx| {
            controller.clear_bookmarks_active(self.window_id, cx);
        });
        self.table.update(cx, |_, cx| cx.notify());
    }

    fn pause_resume_indexing_action(
        &mut self,
        _: &PauseResumeIndexing,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::PauseResumeIndexing, cx) {
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.toggle_active_indexing_pause(self.window_id, cx)
        });
        if let Err(error) = result {
            self.set_message(AppMessage::warning(error), cx);
        }
    }

    fn toggle_live_watch_action(
        &mut self,
        _: &ToggleLiveWatch,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::ToggleLiveWatch, cx) {
            if let Some(reason) = self
                .snapshot(cx)
                .and_then(|snap| snap.live_watch.unavailable_reason)
            {
                self.set_message(AppMessage::warning(reason), cx);
            }
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.toggle_live_watch_active(self.window_id, cx)
        });
        match result {
            Ok(status) => self.set_message(AppMessage::status(status), cx),
            Err(message) => self.set_message(message, cx),
        }
    }

    fn open_section_dialog_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let initial_target = self
            .snapshot(cx)
            .map(|snap| section_modal::InitialSectionTarget {
                path: snap.path,
                delimiter: snap.applied_delimiter,
                header_mode: snap.applied_header_mode,
                header_offset_rows: snap.applied_header_offset_rows,
                encoding: snap.applied_encoding,
            });
        let weak = cx.weak_entity();
        let on_open_section = move |path: PathBuf,
                                    byte_window: quarry_core::ByteWindow,
                                    options: quarry_core::SectionOpenOptions,
                                    window: &mut Window,
                                    cx: &mut App|
              -> Result<(), String> {
            let mut outcome = Ok(());
            let _ = weak.update(cx, |this, cx| {
                let was_editing = this.editing;
                if was_editing {
                    this.set_editing(false, cx);
                }
                let res = this.controller.update(cx, |controller, cx| {
                    controller.open_section(this.window_id, path, byte_window, options, cx)
                });
                match res {
                    Ok(_) => {
                        this.sync_from_controller(window, cx);
                    }
                    Err(message) => {
                        if was_editing {
                            this.set_editing(true, cx);
                        }
                        outcome = Err(message.text);
                    }
                }
            });
            outcome
        };
        let on_closed = self.restore_grid_focus_callback(cx);
        section_modal::open_section_dialog(initial_target, on_open_section, on_closed, window, cx);
    }

    fn open_section_action(
        &mut self,
        _: &OpenSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::OpenSection, cx) {
            return;
        }
        self.open_section_dialog_now(window, cx);
    }

    fn confirm_reopen_verified_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming || self.editing {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !info.dirty {
            let res = self.controller.update(cx, |c, cx| {
                c.reopen_verified_section_active(self.window_id, false, cx)
            });
            match res {
                Ok(_) => self.sync_from_controller(window, cx),
                Err(err) => self.set_message(err, cx),
            }
            return;
        }

        self.confirming = true;
        self.set_editing(true, cx);
        self.panels
            .update(cx, |panels, cx| panels.close(window, cx));
        let target_doc_id = info.document_id;
        let target_instance_id = info.instance_id;
        let filename = info.filename;
        let save_weak = cx.weak_entity();
        let discard_weak = cx.weak_entity();
        let close_weak = cx.weak_entity();
        let handled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let save_handled = std::sync::Arc::clone(&handled);
        let discard_handled = std::sync::Arc::clone(&handled);
        let close_handled = std::sync::Arc::clone(&handled);
        let anchor = operations::DialogAnchor::new(cx);
        window.open_dialog(cx, move |dialog, _, _| {
            let filename_msg = filename.clone();
            let save_weak = save_weak.clone();
            let discard_weak = discard_weak.clone();
            let close_weak = close_weak.clone();
            let save_handled = std::sync::Arc::clone(&save_handled);
            let discard_handled = std::sync::Arc::clone(&discard_handled);
            let close_handled = std::sync::Arc::clone(&close_handled);
            let anchor_el = anchor.clone();
            let anchor_cancel = anchor.clone();
            let anchor_save = anchor.clone();
            let anchor_discard = anchor.clone();
            dialog
                .title(format!("Discard unsaved edits to {filename}?"))
                .w(px(480.))
                .overlay_closable(false)
                .close_button(true)
                .keyboard(true)
                .content(move |content, _, _| {
                    content.child(div().text_size(px(13.)).child(format!(
                        "Boundary verification shifted the start of {filename_msg}. Reopening at the verified boundaries will discard your unsaved section edits. Save your draft as a new file first, or discard edits to reopen."
                    )))
                })
                .footer(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(anchor_el.element())
                        .child(
                            Button::new("section-reopen-cancel")
                                .label("Keep Editing")
                                .small()
                                .on_click(move |_, window, cx| {
                                    anchor_cancel.cancel(window, cx);
                                }),
                        )
                        .child(
                            Button::new("section-reopen-save-as")
                                .label("Save Section As New…")
                                .small()
                                .on_click(move |_, window, cx| {
                                    save_handled.store(true, std::sync::atomic::Ordering::SeqCst);
                                    anchor_save.cancel(window, cx);
                                    let _ = save_weak.update(cx, |this, cx| {
                                        this.confirming = false;
                                        this.set_editing(false, cx);
                                        let still_same = this.snapshot(cx).is_some_and(|s| {
                                            s.document_id == target_doc_id
                                                && s.instance_id == target_instance_id
                                        });
                                        if still_same {
                                            this.choose_save_destination(None, window, cx);
                                        }
                                    });
                                }),
                        )
                        .child(
                            Button::new("section-reopen-discard")
                                .label("Discard & Reopen")
                                .danger()
                                .small()
                                .on_click(move |_, window, cx| {
                                    discard_handled
                                        .store(true, std::sync::atomic::Ordering::SeqCst);
                                    anchor_discard.cancel(window, cx);
                                    let _ = discard_weak.update(cx, |this, cx| {
                                        this.confirming = false;
                                        this.set_editing(false, cx);
                                        let still_same = this.snapshot(cx).is_some_and(|s| {
                                            s.document_id == target_doc_id
                                                && s.instance_id == target_instance_id
                                        });
                                        if !still_same {
                                            return;
                                        }
                                        let res = this.controller.update(cx, |c, cx| {
                                            c.reopen_verified_section_active(
                                                this.window_id,
                                                true,
                                                cx,
                                            )
                                        });
                                        match res {
                                            Ok(_) => this.sync_from_controller(window, cx),
                                            Err(err) => this.set_message(err, cx),
                                        }
                                    });
                                }),
                        ),
                )
                .on_close(move |_, _, cx| {
                    if !close_handled.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        let _ = close_weak.update(cx, |this, cx| {
                            this.confirming = false;
                            this.set_editing(false, cx);
                            cx.notify();
                        });
                    }
                })
        });
    }

    fn verify_section_boundary_action(
        &mut self,
        _: &VerifySectionBoundary,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_enabled(CommandId::VerifySectionBoundary, cx) {
            return;
        }
        let result = self.controller.update(cx, |controller, cx| {
            controller.start_verify_section_boundary_active(self.window_id, cx)
        });
        if let Err(error) = result {
            self.set_message(error, cx);
        }
    }

    fn quit_action(&mut self, _: &QuitApp, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_requested(window, cx);
    }

    fn choose_export_filtered_destination(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming || self.editing {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !info.can_export_filtered {
            self.set_message(
                AppMessage::warning("Wait for filtering to complete before exporting."),
                cx,
            );
            return;
        }
        let target_doc_id = info.document_id;
        let suggested_base = uncompressed_name(&info.path);
        let directory = suggested_base
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf();
        let name = format!(
            "{}-filtered.{}",
            suggested_base
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy(),
            suggested_base
                .extension()
                .unwrap_or_else(|| std::ffi::OsStr::new("csv"))
                .to_string_lossy()
        );
        let selection = cx.prompt_for_new_path(&directory, Some(&name));
        self.confirming = true;
        cx.spawn_in(window, async move |this, cx| {
            let selection = selection.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.confirming = false;
                match selection {
                    Ok(Ok(Some(path))) => {
                        let res = this.controller.update(cx, |c, cx| {
                            c.start_filtered_export_active(this.window_id, target_doc_id, path, cx)
                        });
                        if let Err(error) = res {
                            this.set_message(error, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        this.set_message(AppMessage::error(error.to_string()), cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn active_selected_column(&self, cx: &App) -> usize {
        self.snapshot(cx)
            .and_then(|i| i.selected_columns.first().copied())
            .or_else(|| {
                self.table
                    .read(cx)
                    .selected_cell()
                    .and_then(|(_, col)| self.table.read(cx).delegate().source_column_at(col, cx))
            })
            .unwrap_or(0)
    }

    fn active_selected_columns_or_current(&self, cx: &App) -> Vec<usize> {
        let mut cols = self
            .snapshot(cx)
            .map(|i| i.selected_columns)
            .unwrap_or_default();
        if cols.is_empty()
            && let Some((_, col)) = self.table.read(cx).selected_cell()
            && let Some(src) = self.table.read(cx).delegate().source_column_at(col, cx)
        {
            cols.push(src);
        }
        cols
    }

    fn restore_grid_focus_callback(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let weak = cx.weak_entity();
        move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.set_editing(false, cx);
                this.restore_grid_focus(window, cx);
                cx.notify();
            });
        }
    }

    fn can_use_find_bar(&self, cx: &App) -> bool {
        !self.confirming
            && !self.editing
            && self
                .controller
                .read(cx)
                .active_document(self.window_id)
                .is_some_and(|doc| !doc.is_live_watching())
    }

    fn find_action(&mut self, _: &FindText, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_use_find_bar(cx) {
            self.find_bar
                .update(cx, |bar, cx| bar.open_find(false, window, cx));
        }
    }

    fn replace_action(&mut self, _: &ReplaceText, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_use_find_bar(cx) {
            self.find_bar
                .update(cx, |bar, cx| bar.open_find(true, window, cx));
        }
    }

    fn find_next_action(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_use_find_bar(cx) {
            return;
        }
        if !self.find_bar.read(cx).is_open() && !self.find_bar.read(cx).has_query(cx) {
            self.find_bar
                .update(cx, |bar, cx| bar.open_find(false, window, cx));
        } else {
            self.find_bar.update(cx, |bar, cx| bar.find_next(cx));
        }
    }

    fn find_previous_action(
        &mut self,
        _: &FindPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_use_find_bar(cx) {
            return;
        }
        if !self.find_bar.read(cx).is_open() && !self.find_bar.read(cx).has_query(cx) {
            self.find_bar
                .update(cx, |bar, cx| bar.open_find(false, window, cx));
        } else {
            self.find_bar.update(cx, |bar, cx| bar.find_previous(cx));
        }
    }

    fn export_filtered_action(
        &mut self,
        _: &ExportFiltered,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_export_filtered_destination(window, cx);
    }

    fn dialog_target(&self, doc_id: DocumentId) -> operations::DialogTarget {
        operations::DialogTarget {
            controller: self.controller.clone(),
            window_id: self.window_id,
            doc_id,
        }
    }

    fn can_open_schema_dialog(&mut self, info: &DocumentSnapshot, cx: &mut Context<Self>) -> bool {
        if info.live_watch.active {
            return false;
        }
        if info.structural_running {
            self.set_message(
                AppMessage::warning("Wait for the active file operation to finish."),
                cx,
            );
            return false;
        }
        if info.pending_split_confirm_bytes.is_some() {
            self.set_message(
                AppMessage::warning("Confirm or cancel the pending split first."),
                cx,
            );
            return false;
        }
        true
    }

    fn sort_rows_action(&mut self, _: &SortRows, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let initial_col = self.active_selected_column(cx);
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_sort_dialog(
            self.dialog_target(info.document_id),
            info.headers,
            initial_col,
            on_closed,
            window,
            cx,
        );
    }

    fn find_duplicates_action(
        &mut self,
        _: &FindDuplicates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let selected = info.selected_columns;
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_duplicates_dialog(
            self.dialog_target(info.document_id),
            info.headers,
            selected,
            on_closed,
            window,
            cx,
        );
    }

    fn cleanup_columns_action(
        &mut self,
        _: &CleanupColumns,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let selected = self.active_selected_columns_or_current(cx);
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_cleanup_dialog(
            self.dialog_target(info.document_id),
            info.headers,
            selected,
            on_closed,
            window,
            cx,
        );
    }

    fn open_insert_rows_at(
        &mut self,
        default_pos: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_insert_dialog(
            self.dialog_target(info.document_id),
            true,
            default_pos.max(1),
            on_closed,
            window,
            cx,
        );
    }

    fn insert_rows_action(&mut self, _: &InsertRows, window: &mut Window, cx: &mut Context<Self>) {
        let default_pos = self
            .table
            .read(cx)
            .selected_cell()
            .map_or(1, |(row, _)| (row as u64).saturating_add(1));
        self.open_insert_rows_at(default_pos, window, cx);
    }

    fn open_insert_columns_at(
        &mut self,
        default_pos: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_insert_dialog(
            self.dialog_target(info.document_id),
            false,
            default_pos.max(1),
            on_closed,
            window,
            cx,
        );
    }

    fn insert_columns_action(
        &mut self,
        _: &InsertColumns,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default_pos = (self.active_selected_column(cx) as u64).saturating_add(1);
        self.open_insert_columns_at(default_pos, window, cx);
    }

    fn delete_selected_rows_action(
        &mut self,
        _: &DeleteSelectedRows,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let res = self.controller.update(cx, |c, cx| {
            c.start_delete_selected_rows_active(self.window_id, cx)
        });
        if let Err(error) = res {
            self.set_message(error, cx);
        }
    }

    fn delete_selected_columns_action(
        &mut self,
        _: &DeleteSelectedColumns,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let cols = self.active_selected_columns_or_current(cx);
        let res = self.controller.update(cx, |c, cx| {
            c.start_delete_selected_columns_active(self.window_id, cols, cx)
        });
        if let Err(error) = res {
            self.set_message(error, cx);
        }
    }

    fn move_columns_action(
        &mut self,
        _: &MoveColumns,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let selected = self.active_selected_columns_or_current(cx);
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_move_columns_dialog(
            self.dialog_target(info.document_id),
            info.headers,
            selected,
            on_closed,
            window,
            cx,
        );
    }

    fn split_column_action(
        &mut self,
        _: &SplitColumn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let initial_col = self.active_selected_column(cx);
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_split_column_dialog(
            self.dialog_target(info.document_id),
            info.headers,
            initial_col,
            on_closed,
            window,
            cx,
        );
    }

    fn combine_columns_action(
        &mut self,
        _: &CombineColumns,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.can_open_schema_dialog(&info, cx) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let selected = self.active_selected_columns_or_current(cx);
        let on_closed = self.restore_grid_focus_callback(cx);
        operations::open_combine_columns_dialog(
            self.dialog_target(info.document_id),
            info.headers,
            selected,
            on_closed,
            window,
            cx,
        );
    }

    // Result buttons dismiss through DialogAnchor first, so the normal close
    // callback has already released the workflow and restored window commands.
    fn open_output_path_callback(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PathBuf, &mut Window, &mut App) + 'static {
        let weak = cx.weak_entity();
        move |path, window, cx| {
            let _ = weak.update(cx, |this, cx| {
                debug_assert!(
                    !this.editing,
                    "dismiss the workflow before opening its output"
                );
                this.open_paths_direct(vec![path], OpenOptions::default(), None, window, cx);
            });
        }
    }

    fn workflow_dialog_closed_callback(
        &self,
        kind: WorkflowDialogKind,
        cx: &mut Context<Self>,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let controller = self.controller.clone();
        let window_id = self.window_id;
        let restore = self.restore_grid_focus_callback(cx);
        move |window, cx| {
            controller.update(cx, |c, _| c.release_workflow_dialog(kind, window_id));
            restore(window, cx);
        }
    }

    fn export_json_action(&mut self, _: &ExportJson, window: &mut Window, cx: &mut Context<Self>) {
        self.open_json_export(false, window, cx);
    }

    fn open_json_export(
        &mut self,
        use_selection: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming || !self.command_enabled(CommandId::ExportJson, cx) {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.controller.update(cx, |c, cx| {
            c.claim_workflow_dialog(WorkflowDialogKind::Json, self.window_id, cx)
        }) {
            return;
        }
        let input = self
            .controller
            .read(cx)
            .json_input(self.window_id, info.document_id)
            .and_then(|input| {
                // A filtered row can leave the buffer while its menu is open.
                // Fail before entering edit mode or installing a close callback.
                let scope = if use_selection {
                    input
                        .scopes
                        .iter()
                        .position(|s| s.scope == quarry_workbench::json_export::Scope::Selection)
                        .ok_or("Select the cells to export again.")?
                } else {
                    0
                };
                Ok((input, scope))
            });
        let (input, scope) = match input {
            Ok(target) => target,
            Err(message) => {
                self.controller.update(cx, |c, _| {
                    c.release_workflow_dialog(WorkflowDialogKind::Json, self.window_id)
                });
                self.set_message(AppMessage::error(message), cx);
                self.restore_grid_focus(window, cx);
                return;
            }
        };
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |p, cx| p.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let target = self.dialog_target(info.document_id);
        let closed = self.workflow_dialog_closed_callback(WorkflowDialogKind::Json, cx);
        json_dialog::open(target, input, scope, closed, window, cx);
    }

    fn split_file_action(&mut self, _: &SplitFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming || !self.command_enabled(CommandId::SplitFile, cx) {
            return;
        }
        let Some(info) = self.snapshot(cx) else {
            return;
        };
        if !self.controller.update(cx, |c, cx| {
            c.claim_workflow_dialog(WorkflowDialogKind::Split, self.window_id, cx)
        }) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |p, cx| p.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let target = self.dialog_target(info.document_id);
        let closed = self.workflow_dialog_closed_callback(WorkflowDialogKind::Split, cx);
        split_dialog::open(target, info, closed, window, cx);
    }

    fn open_combine_dialog_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming {
            return;
        }
        if !self.controller.update(cx, |c, cx| {
            c.claim_workflow_dialog(WorkflowDialogKind::Combine, self.window_id, cx)
        }) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_open = self.open_output_path_callback(cx);
        let on_closed = self.workflow_dialog_closed_callback(WorkflowDialogKind::Combine, cx);
        workflows_ui::open_combine_dialog(self.controller.clone(), on_open, on_closed, window, cx);
    }

    fn open_join_dialog_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming {
            return;
        }
        if !self.controller.update(cx, |c, cx| {
            c.claim_workflow_dialog(WorkflowDialogKind::Join, self.window_id, cx)
        }) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_open = self.open_output_path_callback(cx);
        let on_closed = self.workflow_dialog_closed_callback(WorkflowDialogKind::Join, cx);
        workflows_ui::open_join_dialog(self.controller.clone(), on_open, on_closed, window, cx);
    }

    fn open_inspect_dialog_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_inspect_dialog_for_target(None, window, cx);
    }

    fn open_inspect_dialog_for_target(
        &mut self,
        failed_target: Option<Box<FailedOpen>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        if !self.controller.update(cx, |c, cx| {
            c.claim_workflow_dialog(WorkflowDialogKind::Inspect, self.window_id, cx)
        }) {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        self.controller.update(cx, |c, cx| {
            if let Some(failed) = failed_target {
                c.inspect_configure_failed_open(&failed, cx);
            } else {
                c.inspect_configure_for_active(self.window_id, cx);
            }
        });
        let on_open = self.open_output_path_callback(cx);
        let on_closed = self.workflow_dialog_closed_callback(WorkflowDialogKind::Inspect, cx);
        workflows_ui::open_inspect_dialog(
            self.controller.clone(),
            self.window_id,
            on_open,
            on_closed,
            window,
            cx,
        );
    }

    fn combine_files_action(
        &mut self,
        _: &CombineFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_combine_dialog_now(window, cx);
    }

    fn join_files_action(&mut self, _: &JoinFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.open_join_dialog_now(window, cx);
    }

    fn inspect_file_action(
        &mut self,
        _: &InspectFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_inspect_dialog_now(window, cx);
    }

    fn temporary_storage_action(
        &mut self,
        _: &TemporaryStorage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        workflows_ui::open_temporary_storage_dialog(self.controller.clone(), on_closed, window, cx);
    }

    fn set_theme_preference(&mut self, preference: ThemePreference, cx: &mut Context<Self>) {
        if let Ok(resolved) = self
            .controller
            .update(cx, |c, cx| c.set_theme_preference(preference, cx))
        {
            apply_resolved_theme(&resolved, cx);
            cx.refresh_windows();
        }
    }

    #[inline(never)]
    fn render_theme_banner(
        &self,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let text = self.controller.read(cx).theme_warning()?.to_owned();
        let can_dismiss = self.controller.read(cx).resolved_theme().warning.is_none();
        Some(
            div()
                .id("theme-warning-banner")
                .role(Role::Status)
                .aria_label(text.clone())
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .bg(rgb(tokens.warning_fill.to_rgb_hex()))
                .text_color(rgb(tokens.warning_text.to_rgb_hex()))
                .child(div().flex_1().min_w_0().child(text))
                .when(can_dismiss, |bar| {
                    bar.child(
                        Button::new("dismiss-theme-warning")
                            .label("×")
                            .accessibility_label("Dismiss theme notice")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller.update(cx, |c, cx| c.clear_theme_error(cx));
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    fn theme_system_action(&mut self, _: &ThemeSystem, _: &mut Window, cx: &mut Context<Self>) {
        self.set_theme_preference(ThemePreference::System, cx);
    }

    fn theme_light_action(&mut self, _: &ThemeLight, _: &mut Window, cx: &mut Context<Self>) {
        self.set_theme_preference(ThemePreference::Light, cx);
    }

    fn theme_dark_action(&mut self, _: &ThemeDark, _: &mut Window, cx: &mut Context<Self>) {
        self.set_theme_preference(ThemePreference::Dark, cx);
    }

    fn theme_omarchy_action(&mut self, _: &ThemeOmarchy, _: &mut Window, cx: &mut Context<Self>) {
        self.set_theme_preference(ThemePreference::Omarchy, cx);
    }

    fn theme_custom_action(
        &mut self,
        _: &ThemeCustom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        workflows_ui::open_custom_themes_dialog(self.controller.clone(), on_closed, window, cx);
    }

    #[inline(never)]
    fn render_keymap_banner(
        &self,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let text = self.controller.read(cx).keymap_warning()?.to_owned();
        let can_dismiss = self.controller.read(cx).resolved_keymap().warning.is_none();
        Some(
            div()
                .id("keymap-warning-banner")
                .role(Role::Status)
                .aria_label(text.clone())
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .bg(rgb(tokens.warning_fill.to_rgb_hex()))
                .text_color(rgb(tokens.warning_text.to_rgb_hex()))
                .child(div().flex_1().min_w_0().child(text))
                .when(can_dismiss, |bar| {
                    bar.child(
                        Button::new("dismiss-keymap-warning")
                            .label("×")
                            .accessibility_label("Dismiss keymap notice")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller.update(cx, |c, cx| c.clear_keymap_error(cx));
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    fn open_keybindings_action(
        &mut self,
        _: &OpenKeybindings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let initial = self.controller.update(cx, |c, cx| c.reload_keymap(cx));
        apply_keymap_or_fallback(&self.controller, &initial, cx);
        self.sync_app_menus_force(cx);
        let view = cx.entity().downgrade();
        let ctrl_for_apply = self.controller.clone();
        let on_keymap_applied = move |resolved: &quarry_workbench::ResolvedKeymap, cx: &mut App| {
            apply_keymap_or_fallback(&ctrl_for_apply, resolved, cx);
            let view = view.clone();
            cx.defer(move |cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |this, cx| this.sync_app_menus_force(cx));
                }
            });
        };
        let on_closed = self.restore_grid_focus_callback(cx);
        workflows_ui::open_keybindings_dialog(
            self.controller.clone(),
            on_keymap_applied,
            on_closed,
            window,
            cx,
        );
    }

    fn about_quarry_action(
        &mut self,
        _: &AboutQuarry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        workflows_ui::open_about_dialog(on_closed, window, cx);
    }

    fn maybe_open_update_opt_in_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.confirming {
            return;
        }
        let should_open = self
            .controller
            .update(cx, |c, _| c.take_update_opt_in_prompt_pending());
        if !should_open {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        updates_ui::open_update_opt_in_dialog(self.controller.clone(), on_closed, window, cx);
    }

    fn check_for_updates_action(
        &mut self,
        _: &CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if updates_ui::AppSparkleHandle::is_active(cx) {
            updates_ui::trigger_update_check(self.controller.clone(), true, cx);
            return;
        }
        if self.editing || self.confirming {
            return;
        }
        updates_ui::trigger_update_check(self.controller.clone(), true, cx);
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        updates_ui::open_update_settings_dialog(self.controller.clone(), on_closed, window, cx);
    }

    fn update_settings_action(
        &mut self,
        _: &UpdateSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing || self.confirming {
            return;
        }
        self.set_editing(true, cx);
        self.command_palette
            .update(cx, |palette, cx| palette.close_without_focus_event(cx));
        self.panels.update(cx, |p, cx| p.close(window, cx));
        let on_closed = self.restore_grid_focus_callback(cx);
        updates_ui::open_update_settings_dialog(self.controller.clone(), on_closed, window, cx);
    }
    #[inline(never)]
    fn render_encoding_banner(
        &self,
        snap: &DocumentSnapshot,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let suggestion = snap.encoding_suggestion.as_ref()?;
        if snap.encoding_suggestion_dismissed || snap.live_watch.active {
            return None;
        }
        let text = format!(
            "This file {}. Suggested from sample: {}.",
            suggestion.reason(),
            suggestion.names()
        );
        Some(
            div()
                .id("encoding-suggestion-banner")
                .role(Role::Status)
                .aria_label(text.clone())
                .test_support()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(rgb(tokens.warning_fill.to_rgb_hex()))
                .text_size(px(12.))
                .text_color(rgb(tokens.warning_text.to_rgb_hex()))
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    Button::new("encoding-suggestion-preview")
                        .label("Preview and reopen…")
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.panels.update(cx, |panels, cx| {
                                panels.preview_encoding_suggestion(window, cx);
                            });
                        })),
                )
                .child(
                    Button::new("encoding-suggestion-dismiss")
                        .label("Dismiss")
                        .accessibility_label("Dismiss encoding suggestion")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller.update(cx, |controller, cx| {
                                controller.dismiss_encoding_suggestion_active(this.window_id, cx);
                            });
                        })),
                )
                .into_any_element(),
        )
    }

    #[inline(never)]
    fn render_gzip_banner(
        &self,
        snap: &DocumentSnapshot,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if snap.compressed_pending {
            Some(
                div()
                    .id("gzip-pending-banner")
                    .role(Role::Alert)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .bg(rgb(tokens.warning_fill.to_rgb_hex()))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().min_w_0().child(
                        "Showing initial preview rows of this compressed file. Decompress the full file into temporary storage to inspect all rows, search, filter, or save an uncompressed copy.",
                    ))
                    .child(
                        Button::new("gzip-start-decompress")
                            .label("Decompress Full File")
                            .primary()
                            .small()
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.controller.update(cx, |c, cx| {
                                    c.start_pending_decompression_active(this.window_id, cx)
                                });
                                if let Err(error) = res {
                                    this.set_message(AppMessage::warning(error), cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("gzip-preview-only")
                            .label("Preview Only")
                            .small()
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.controller.update(cx, |c, cx| {
                                    c.stay_in_compressed_preview_active(this.window_id, cx)
                                });
                                if let Err(error) = res {
                                    this.set_message(AppMessage::warning(error), cx);
                                }
                            })),
                    )
                    .into_any_element(),
            )
        } else if let Some(ref decomp) = snap.decompression_status {
            Some(
                div()
                    .id("gzip-decompressing-banner")
                    .role(Role::Status)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(cx.theme().secondary)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(decomp.label.clone()),
                    )
                    .when(decomp.cancel_enabled, |bar| {
                        bar.child(
                            Button::new("gzip-cancel-decompress")
                                .label("Cancel")
                                .danger()
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.controller.update(cx, |c, cx| {
                                        c.cancel_decompression_active(this.window_id, cx);
                                    });
                                })),
                        )
                    })
                    .into_any_element(),
            )
        } else if snap.compressed_preview {
            let unreadable = snap.compressed_unreadable_text;
            let preview_msg = if unreadable {
                "Showing initial preview rows only because later rows contain unreadable delimited text."
            } else {
                "Showing initial preview rows only (read-only). Reload from Disk to decompress the full file."
            };
            Some(
                div()
                    .id("gzip-preview-banner")
                    .role(Role::Status)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(cx.theme().secondary)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(preview_msg),
                    )
                    .when(unreadable, |bar| {
                        bar.child(
                            Button::new("gzip-preview-inspect")
                                .label("Inspect File…")
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_inspect_dialog_now(window, cx);
                                })),
                        )
                    })
                    .when(!unreadable, |bar| {
                        bar.child(
                            Button::new("gzip-preview-reload")
                                .label("Reload from Disk")
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reload_action(&ReloadFromDisk, window, cx);
                                })),
                        )
                    })
                    .into_any_element(),
            )
        } else {
            None
        }
    }

    #[inline(never)]
    fn render_live_watch_banner(
        &self,
        snap: &DocumentSnapshot,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let lw = &snap.live_watch;
        if let Some(alert) = lw.alert.as_ref() {
            let summary = alert.summary();
            let is_rotated = matches!(alert, WatchAlert::Rotated);
            let show_reload = matches!(alert, WatchAlert::Truncated { .. } | WatchAlert::Rewritten);
            let mut bar = div()
                .id("live-watch-alert-banner")
                .role(Role::Alert)
                .aria_label(summary.clone())
                .min_h(px(34.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(rgb(tokens.warning_fill.to_rgb_hex()))
                .text_size(px(12.))
                .text_color(rgb(tokens.warning_text.to_rgb_hex()))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Live Watch"))
                .child(div().flex_1().min_w_0().child(summary));

            if is_rotated {
                bar = bar.child(
                    Button::new("live-watch-open-new-file")
                        .label("Open New File")
                        .accessibility_label("Open new rotated file")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reload_action(&ReloadFromDisk, window, cx);
                        })),
                );
            } else if show_reload {
                bar = bar.child(
                    Button::new("live-watch-reload")
                        .label("Reload from Disk")
                        .accessibility_label("Reload changed file from disk")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reload_action(&ReloadFromDisk, window, cx);
                        })),
                );
            }
            bar = bar.child(
                Button::new("live-watch-dismiss-alert")
                    .label("Dismiss")
                    .accessibility_label("Dismiss Live Watch alert")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |controller, cx| {
                            controller.dismiss_live_watch_alert_active(this.window_id, cx);
                        });
                    })),
            );
            return Some(bar.into_any_element());
        }

        if !lw.active {
            return None;
        }

        let mode_label = if lw.following_unlinked {
            "Following unlinked file"
        } else if lw.tail_follow {
            "Following tail"
        } else {
            "Scroll paused (still reading)"
        };
        let backend = lw.backend_label.unwrap_or("poll");
        let tail_note = lw
            .provisional_tail_bytes
            .map(|b| format!(" · +1 incomplete tail ({})", format_bytes(b)))
            .unwrap_or_default();
        let summary = format!(
            "Live Watch · {mode_label} · +{} rows ({backend}){tail_note} · Read-only while watching",
            number(lw.appended_rows),
        );

        let mut bar = div()
            .id("live-watch-banner")
            .role(Role::Group)
            .aria_label(summary.clone())
            .min_h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(rgb(tokens.chrome.to_rgb_hex()))
            .text_size(px(12.))
            .font_features(grid::tabular_font_features())
            .text_color(rgb(tokens.text.to_rgb_hex()))
            .child(
                div()
                    .w(px(7.))
                    .h(px(7.))
                    .rounded_full()
                    .bg(if lw.tail_follow {
                        cx.theme().primary
                    } else {
                        rgb(tokens.warning_text.to_rgb_hex()).into()
                    }),
            )
            .child(div().flex_1().min_w_0().child(summary));

        if !lw.tail_follow {
            bar = bar.child(
                Button::new("live-watch-follow-tail")
                    .label("Follow Tail")
                    .accessibility_label("Resume following live tail")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.controller.update(cx, |controller, cx| {
                            controller.set_live_watch_tail_follow_active(this.window_id, true, cx)
                        });
                    })),
            );
        }

        bar = bar.child(
            Button::new("live-watch-stop")
                .label("Stop Watch")
                .accessibility_label("Stop Live Watch")
                .ghost()
                .xsmall()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_live_watch_action(&ToggleLiveWatch, window, cx);
                })),
        );

        Some(bar.into_any_element())
    }

    #[inline(never)]
    fn render_section_banner(
        &self,
        snap: &DocumentSnapshot,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let section = snap.section.as_deref()?;
        let bounds = section.bounds;
        let is_verified = bounds.trust == BoundaryTrust::Verified;
        let trust_label = if is_verified {
            "Verified"
        } else {
            "Speculative"
        };
        let row_label = match section.first_global_data_row {
            Some(first) => format!("Starts at row {}", number(first)),
            None => "Global row unknown".into(),
        };
        let snapped_start = format_bytes(bounds.snapped.base);
        let snapped_end = format_bytes(bounds.snapped_end());
        let req_end_bytes = bounds.requested.end().unwrap_or(snap.file_size);
        let range_text = if bounds.was_snapped() {
            let req_start = format_bytes(bounds.requested.base);
            let req_end = format_bytes(req_end_bytes);
            if req_start == snapped_start && req_end == snapped_end {
                let start_delta = bounds.requested.base.saturating_sub(bounds.snapped.base);
                let end_delta = bounds.snapped_end().saturating_sub(req_end_bytes);
                let delta_note = match (start_delta, end_delta) {
                    (s, 0) if s > 0 => format!("snapped -{s} B"),
                    (0, e) if e > 0 => format!("snapped +{e} B"),
                    (s, e) => format!("snapped -{s} B / +{e} B"),
                };
                format!("Section [{snapped_start} – {snapped_end}] ({delta_note}) · {row_label}")
            } else {
                format!(
                    "Section [{snapped_start} – {snapped_end}] (snapped from [{req_start} – {req_end}]) · {row_label}"
                )
            }
        } else {
            format!("Section [{snapped_start} – {snapped_end}] · {row_label}")
        };

        let verify_detail = section.verify_progress.map(|vp| {
            let pct = if vp.total_bytes == 0 {
                100.0
            } else {
                (vp.bytes_scanned as f64 / vp.total_bytes as f64 * 100.0).clamp(0.0, 100.0)
            };
            let eta = vp
                .estimated_remaining
                .map(|rem| format!(" · ~{}s left", rem.as_secs().max(1)))
                .unwrap_or_default();
            if vp.paused {
                format!(
                    "Verification paused · {:.0}% ({} / {})",
                    pct,
                    format_bytes(vp.bytes_scanned),
                    format_bytes(vp.total_bytes)
                )
            } else {
                format!(
                    "Verifying {:.0}% · {} rows{}",
                    pct,
                    number(vp.rows_counted),
                    eta
                )
            }
        });

        let pending_reopen = section.pending_verified_reopen;
        let warn_bg = !is_verified || pending_reopen.is_some();

        let mut bar = div()
            .id("section-banner")
            .role(if warn_bg { Role::Alert } else { Role::Status })
            .aria_label(format!("{trust_label} {range_text}"))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(if warn_bg {
                rgb(tokens.warning_fill.to_rgb_hex())
            } else {
                rgb(tokens.chrome.to_rgb_hex())
            })
            .text_size(px(12.))
            .child(
                div()
                    .id("section-trust-badge")
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if is_verified {
                        cx.theme().primary
                    } else {
                        rgb(tokens.warning_text.to_rgb_hex()).into()
                    })
                    .text_color(rgb(0xFFFFFF))
                    .child(trust_label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if warn_bg {
                        rgb(tokens.warning_text.to_rgb_hex()).into()
                    } else {
                        cx.theme().foreground
                    })
                    .child(if let Some(detail) = verify_detail {
                        format!("{range_text} · {detail}")
                    } else if pending_reopen.is_some() {
                        format!(
                            "{range_text} · Verified boundaries shifted — save edits as a new file before reopening."
                        )
                    } else if let Some(warning) = section.speculative_save_warning {
                        format!("{range_text} · {warning}")
                    } else {
                        range_text
                    }),
            );

        if section.verify_running {
            let paused = section.verify_paused;
            let pausing = section.verify_pausing;
            bar = bar
                .child(
                    Button::new("section-verify-pause-resume")
                        .label(if paused {
                            "Resume"
                        } else if pausing {
                            "Pausing…"
                        } else {
                            "Pause"
                        })
                        .small()
                        .disabled(pausing)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let res = this.controller.update(cx, |c, cx| {
                                if paused {
                                    c.resume_verify_section_boundary_active(this.window_id, cx)
                                } else {
                                    c.pause_verify_section_boundary_active(this.window_id, cx)
                                }
                            });
                            if let Err(err) = res {
                                this.set_message(AppMessage::warning(err), cx);
                            }
                        })),
                )
                .child(
                    Button::new("section-verify-cancel")
                        .label("Cancel")
                        .danger()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller.update(cx, |c, cx| {
                                c.cancel_verify_section_boundary_active(this.window_id, cx);
                            });
                        })),
                );
        } else if pending_reopen.is_some() {
            bar = bar
                .child(
                    Button::new("section-save-draft-as")
                        .label("Save Section As New…")
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choose_save_destination(None, window, cx);
                        })),
                )
                .child(
                    Button::new("section-reopen-verified")
                        .label("Reopen Verified")
                        .primary()
                        .small()
                        .disabled(snap.busy || snap.saving || snap.export_running)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_reopen_verified_section(window, cx);
                        })),
                );
        } else if section.can_verify_boundary {
            bar = bar.child(
                Button::new("section-verify-boundary")
                    .label("Verify Boundary")
                    .primary()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.verify_section_boundary_action(&VerifySectionBoundary, window, cx);
                    })),
            );
        }

        Some(bar.into_any_element())
    }

    #[inline(never)]
    fn render_operation_banner(
        &self,
        snap: &DocumentSnapshot,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(preview) = &snap.duplicate_preview {
            let banner_text = format_duplicate_preview_banner(preview);
            Some(
                div()
                    .id("duplicate-preview-banner")
                    .role(Role::Alert)
                    .aria_label(banner_text.clone())
                    .test_support()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .bg(rgb(tokens.warning_fill.to_rgb_hex()))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().child(banner_text))
                    .child(
                        Button::new("confirm-remove-duplicates")
                            .label("Remove Duplicates")
                            .primary()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.controller.update(cx, |c, cx| {
                                    c.confirm_duplicate_removal_active(this.window_id, cx)
                                });
                                match res {
                                    Ok(notice) => {
                                        this.set_message(AppMessage::status(notice), cx);
                                    }
                                    Err(error) => this.set_message(error, cx),
                                }
                            })),
                    )
                    .child(
                        Button::new("cancel-duplicate-preview")
                            .label("Cancel")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller.update(cx, |c, cx| {
                                    c.cancel_structural_edit_active(this.window_id, cx);
                                });
                            })),
                    )
                    .into_any_element(),
            )
        } else if let Some(bytes) = snap.pending_split_confirm_bytes {
            Some(
                div()
                    .id("split-confirm-banner")
                    .role(Role::Alert)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .bg(rgb(tokens.warning_fill.to_rgb_hex()))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().child(format!(
                        "Split will create a temporary working copy (~{}). Continue?",
                        format_bytes(bytes)
                    )))
                    .child(
                        Button::new("confirm-split-materialization")
                            .label("Continue Split")
                            .primary()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.controller.update(cx, |c, cx| {
                                    c.confirm_pending_materialization_active(this.window_id, cx)
                                });
                                if let Err(error) = res {
                                    this.set_message(error, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("cancel-split-materialization")
                            .label("Cancel")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller.update(cx, |c, cx| {
                                    c.cancel_pending_materialization_active(this.window_id, cx);
                                });
                            })),
                    )
                    .into_any_element(),
            )
        } else if snap.structural_running || snap.export_running || snap.filter_running {
            let op_label = if snap.structural_running {
                let base = snap
                    .structural_status
                    .clone()
                    .unwrap_or_else(|| "Applying operation…".into());
                match snap.structural_progress {
                    Some(frac) => format!("{base} ({:.0}%)", (frac * 100.0).clamp(0.0, 100.0)),
                    None => base,
                }
            } else if snap.export_running {
                snap.export_status
                    .clone()
                    .unwrap_or_else(|| "Exporting filtered rows…".into())
            } else {
                snap.filter_status
                    .clone()
                    .unwrap_or_else(|| "Filtering rows…".into())
            };
            let is_structural = snap.structural_running;
            Some(
                div()
                    .id("operation-progress-banner")
                    .role(Role::Status)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(cx.theme().secondary)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(op_label),
                    )
                    .child(
                        Button::new("cancel-operation")
                            .label("Cancel")
                            .small()
                            .danger()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.controller.update(cx, |c, cx| {
                                    if is_structural {
                                        c.cancel_structural_edit_active(this.window_id, cx);
                                    } else {
                                        c.cancel_filter_or_export_active(this.window_id, cx);
                                    }
                                });
                            })),
                    )
                    .into_any_element(),
            )
        } else {
            None
        }
    }

    #[inline(never)]
    fn render_tab_bar(
        &self,
        tabs: &[workbench::TabBarEntry],
        loaded: bool,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("window-tab-bar")
            .role(Role::TabList)
            .aria_label("Open documents")
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(rgb(tokens.chrome.to_rgb_hex()))
            .child(
                div()
                    .id("window-tabs-scroll")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs.iter().map(|entry| {
                        let doc_id = entry.id;
                        let is_dormant = !matches!(entry.residency, ResidencyState::Hydrated);
                        let label =
                            format!("{}{}", entry.title, if entry.dirty { " •" } else { "" });
                        div()
                            .id(("tab-item", doc_id.raw()))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .h(px(24.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if entry.active {
                                rgb(tokens.selection_strong.to_rgb_hex())
                            } else {
                                rgb(tokens.separator.to_rgb_hex())
                            })
                            .bg(if entry.active {
                                rgb(tokens.canvas.to_rgb_hex())
                            } else {
                                rgb(tokens.chrome.to_rgb_hex())
                            })
                            .child(
                                Button::new(("select-tab", doc_id.raw()))
                                    .label(label)
                                    .ghost()
                                    .xsmall()
                                    .text_color(if is_dormant && !entry.active {
                                        rgb(tokens.text_secondary.to_rgb_hex())
                                    } else {
                                        rgb(tokens.text.to_rgb_hex())
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let res = this.controller.update(cx, |controller, cx| {
                                            controller.activate_tab(this.window_id, doc_id, cx)
                                        });
                                        if let Err(error) = res {
                                            this.set_message(AppMessage::warning(error), cx);
                                        } else {
                                            this.sync_from_controller(window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("close-tab", doc_id.raw()))
                                    .label("×")
                                    .accessibility_label(format!("Close {}", entry.title))
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.close_tab_by_id(doc_id, true, window, cx);
                                    })),
                            )
                    })),
            )
            .child(
                Button::new("move-tab-new-window")
                    .label("Move to Window")
                    .ghost()
                    .xsmall()
                    .disabled(!loaded)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.move_tab_to_new_window_action(&MoveTabToNewWindow, window, cx);
                    })),
            )
            .child(
                Button::new("new-window-btn")
                    .label("+ Window")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.new_window_action(&NewWindow, window, cx);
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn render_toolbar(
        &mut self,
        filename: String,
        loaded: bool,
        available_rows: u64,
        busy: bool,
        show_whitespace: bool,
        semantic_tinting: bool,
        word_wrap: EffectiveWordWrap,
        live_watch: &LiveWatchUiSnapshot,
        can_undo: bool,
        can_redo: bool,
        can_save: bool,
        can_save_as: bool,
        tokens: &quarry_workbench::theme::Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_input_width =
            row_input_width_px(available_rows, self.row_input.read(cx).text().len_chars());
        let structural_disabled = !loaded || busy || live_watch.active;
        self.last_row_input_width_px = row_input_width;
        let format = self
            .panels
            .update(cx, |panels, cx| panels.render_format(window, cx));
        let columns = self
            .panels
            .update(cx, |panels, cx| panels.render_columns(window, cx));
        let filters = self
            .panels
            .update(cx, |panels, cx| panels.render_filters(window, cx));
        let bookmarks = self
            .panels
            .update(cx, |panels, cx| panels.render_bookmarks(window, cx));
        div()
            .id("document-toolbar")
            .role(Role::Toolbar)
            .aria_label("Document toolbar")
            .min_h(px(42.))
            .py_1()
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_0p5()
            .px_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(rgb(tokens.chrome.to_rgb_hex()))
            .child(
                Button::new("open-file")
                    .label(filename)
                    .ghost()
                    .small()
                    .max_w(px(160.))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.choose_open_with_encoding(None, window, cx)
                    })),
            )
            .child(format)
            .child(div().w(px(1.)).h(px(18.)).mx_1().bg(cx.theme().border))
            .child(div().text_color(cx.theme().muted_foreground).child("Row"))
            .child(
                Input::new(&self.row_input)
                    .id("row-input")
                    .aria_label("Go to row")
                    .small()
                    .px(px(6.))
                    .w(px(row_input_width))
                    .flex_shrink_0()
                    .font_features(grid::tabular_font_features())
                    .disabled(!loaded),
            )
            .child(
                Button::new("go-row")
                    .label("Go")
                    .ghost()
                    .small()
                    .disabled(!loaded)
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_row(cx))),
            )
            .child(
                Button::new("undo")
                    .label("Undo")
                    .ghost()
                    .small()
                    .disabled(!can_undo)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.undo_action(&UndoEdit, window, cx);
                    })),
            )
            .child(
                Button::new("redo")
                    .label("Redo")
                    .ghost()
                    .small()
                    .disabled(!can_redo)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.redo_action(&RedoEdit, window, cx);
                    })),
            )
            .child(columns)
            .child(filters)
            .child(
                Button::new("toolbar-query")
                    .label(if self.query_bar.read(cx).is_open() {
                        "Query: On"
                    } else {
                        "Query"
                    })
                    .ghost()
                    .small()
                    .disabled(!loaded)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_query_bar_action(&ToggleQueryBar, window, cx);
                    })),
            )
            .child(
                Button::new("toolbar-inspector")
                    .label(if self.cell_inspector.read(cx).is_open() {
                        "Inspect: On"
                    } else {
                        "Inspect"
                    })
                    .accessibility_label("Toggle Cell Inspector")
                    .ghost()
                    .small()
                    .disabled(!loaded)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_cell_inspector_action(&ToggleCellInspector, window, cx);
                    })),
            )
            .child(bookmarks)
            .child(
                Button::new("toolbar-find")
                    .label("Find")
                    .ghost()
                    .small()
                    .disabled(!loaded || live_watch.active)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.find_action(&FindText, window, cx);
                    })),
            )
            .child(
                Button::new("toolbar-sort")
                    .label("Sort")
                    .ghost()
                    .small()
                    .disabled(structural_disabled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sort_rows_action(&SortRows, window, cx);
                    })),
            )
            .child(
                Button::new("toolbar-duplicates")
                    .label("Duplicates")
                    .ghost()
                    .small()
                    .disabled(structural_disabled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.find_duplicates_action(&FindDuplicates, window, cx);
                    })),
            )
            .child(
                Button::new("toolbar-cleanup")
                    .label("Clean")
                    .ghost()
                    .small()
                    .disabled(structural_disabled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cleanup_columns_action(&CleanupColumns, window, cx);
                    })),
            )
            .child(
                Button::new("toggle-whitespace")
                    .label(if show_whitespace {
                        "Whitespace: On"
                    } else {
                        "Whitespace"
                    })
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_whitespace_action(&ShowAllWhitespace, window, cx);
                    })),
            )
            .child(
                Button::new("toggle-semantic-tinting")
                    .label(if semantic_tinting {
                        "Tint: On"
                    } else {
                        "Tint"
                    })
                    .accessibility_label(if semantic_tinting {
                        "Disable Semantic Value Tinting"
                    } else {
                        "Enable Semantic Value Tinting"
                    })
                    .tooltip("Toggle subtle semantic value tinting (numbers, booleans, timestamps, NULL)")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_semantic_tinting_action(&ToggleSemanticTinting, window, cx);
                    })),
            )
            .child(
                Button::new("toggle-word-wrap")
                    .label(word_wrap.toolbar_label())
                    .accessibility_label(word_wrap.accessible_label())
                    .tooltip(word_wrap.tooltip())
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_word_wrap_action(&ToggleWordWrap, window, cx);
                    })),
            )
            .child(
                Button::new("toggle-focus-mode")
                    .label("Focus")
                    .accessibility_label("Enter Focus Mode")
                    .tooltip("Focus Mode — hide chrome for maximum data viewport (F11)")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_focus_mode_action(&ToggleFocusMode, window, cx);
                    })),
            )
            .child(
                Button::new("toggle-live-watch")
                    .label(if live_watch.active {
                        "Watching"
                    } else {
                        "Watch"
                    })
                    .accessibility_label(if live_watch.active {
                        "Stop Live Watch"
                    } else {
                        "Start Live Watch"
                    })
                    .tooltip(if live_watch.active {
                        "Live Watch active — click to stop watching".to_owned()
                    } else if let Some(reason) = live_watch.unavailable_reason {
                        reason.to_owned()
                    } else {
                        "Live Watch Mode — stream newly appended rows live".to_owned()
                    })
                    .ghost()
                    .small()
                    .disabled(!loaded || (!live_watch.active && !live_watch.can_start))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_live_watch_action(&ToggleLiveWatch, window, cx);
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("save-file")
                    .label("Save")
                    .ghost()
                    .small()
                    .disabled(!can_save)
                    .on_click(cx.listener(|this, _, _, cx| this.save_in_place(cx))),
            )
            .child(
                Button::new("save-copy")
                    .label("Save As…")
                    .ghost()
                    .small()
                    .disabled(!can_save_as)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.choose_save_destination(None, window, cx);
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn render_welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .text_size(px(27.))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Quarry"),
            )
            .child(div().text_color(cx.theme().muted_foreground).child(
                "Drop CSV, TSV, .gz, or .zst files here, or open a delimited file to begin.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("open-empty")
                            .label("Open file…")
                            .primary()
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.choose_open_with_encoding(None, window, cx)
                            })),
                    )
                    .child(
                        Button::new("welcome-open-section")
                            .label("Open Section…")
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_section_dialog_now(window, cx);
                            })),
                    )
                    .child(
                        Button::new("welcome-combine")
                            .label("Combine Files…")
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_combine_dialog_now(window, cx);
                            })),
                    )
                    .child(
                        Button::new("welcome-join")
                            .label("Join Files…")
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_join_dialog_now(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    /// Starts the grid at the top after the tab was read again with another format.
    fn show_reopened(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(error) = result {
            self.set_message(AppMessage::warning(error), cx);
            return;
        }
        self.table.update(cx, |table, cx| {
            table.delegate_mut().reset_widths();
            refresh_grid_table(table, false, cx);
            table.scroll_to_row(0, cx);
            table.scroll_to_col(0, cx);
            cx.notify();
        });
    }

    fn render_status_banner(
        &self,
        msg: AppMessage,
        info: Option<&DocumentSnapshot>,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_error = msg.severity == MessageSeverity::Error;
        let is_warning = msg.severity == MessageSeverity::Warning;
        let inspect_target = msg.inspection_target.clone();
        let matches_tab_diagnostic = info
            .and_then(|info| info.pending_diagnostic_message.as_deref())
            == Some(msg.text.as_str());
        // Some notices add advice after the text of the diagnostic.
        let encoding_problem = match msg.diagnostic.as_ref() {
            Some(diagnostic) => diagnostic.kind == quarry_core::DiagnosticKind::Encoding,
            None => info.is_some_and(|info| {
                info.pending_encoding_problem
                    && info
                        .pending_diagnostic_message
                        .as_ref()
                        .is_some_and(|text| msg.text.starts_with(text))
            }),
        };
        let go_back_to = info
            .filter(|info| encoding_problem && !info.dirty && !info.busy)
            .and_then(|info| info.previous_encoding);
        let can_inspect_banner = inspect_target.is_some()
            || ((is_error || is_warning) && (msg.diagnostic.is_some() || matches_tab_diagnostic));
        div()
            .id("status-banner")
            .role(if is_error || is_warning {
                Role::Alert
            } else {
                Role::Status
            })
            .aria_label(msg.text.clone())
            .test_support()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(if is_error {
                rgb(tokens.error_fill.to_rgb_hex())
            } else if is_warning {
                rgb(tokens.warning_fill.to_rgb_hex())
            } else {
                rgb(tokens.chrome.to_rgb_hex())
            })
            .text_color(if is_error {
                rgb(tokens.error_text.to_rgb_hex()).into()
            } else if is_warning {
                rgb(tokens.warning_text.to_rgb_hex()).into()
            } else {
                cx.theme().foreground
            })
            .child(div().flex_1().min_w_0().child(msg.text))
            .when_some(go_back_to, |bar, encoding| {
                bar.child(
                    Button::new("banner-previous-encoding")
                        .label(format!(
                            "Go back to {}",
                            encoding.map_or("Auto", quarry_core::Encoding::label)
                        ))
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let result = this.controller.update(cx, |controller, cx| {
                                controller.go_back_to_previous_encoding_active(this.window_id, cx)
                            });
                            this.show_reopened(result, cx);
                        })),
                )
            })
            .when(can_inspect_banner, |bar| {
                let target = inspect_target.clone();
                bar.child(
                    Button::new("banner-inspect")
                        .label("Inspect…")
                        .small()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_inspect_dialog_for_target(target.clone(), window, cx);
                        })),
                )
            })
            .child(
                Button::new("dismiss-message")
                    .label("×")
                    .accessibility_label("Dismiss message")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |controller, cx| {
                            controller.set_window_message(this.window_id, None, cx);
                        });
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn render_status_bar(
        &self,
        info: Option<&DocumentSnapshot>,
        total_open_tabs: usize,
        tokens: &quarry_workbench::theme::Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visible_rows = self.table.read(cx).delegate().visible_rows();
        let status = info
            .map(|info| {
                let rows = if info.available_rows == 0 {
                    if info.filter_active {
                        format!("0 of {} rows", number(info.total_rows))
                    } else {
                        "0 rows".into()
                    }
                } else {
                    let first = (visible_rows.start as u64)
                        .min(info.available_rows.saturating_sub(1))
                        .saturating_add(1);
                    let last = (visible_rows.end as u64).clamp(first, info.available_rows);
                    if info.filter_active {
                        format!(
                            "Rows {}–{} of {} matches ({} total)",
                            number(first),
                            number(last),
                            number(info.available_rows),
                            number(info.total_rows)
                        )
                    } else {
                        format!(
                            "Rows {}–{} of {}",
                            number(first),
                            number(last),
                            number(info.total_rows)
                        )
                    }
                };
                let selection_suffix =
                    if let Some(range) = info.cell_range.filter(|r| r.is_multi_cell()) {
                        format!(
                            "   ·   {}×{} cells selected",
                            number(range.row_count()),
                            number(range.col_count() as u64)
                        )
                    } else if info.selected_rows_count > 0 {
                        format!(
                            "   ·   {} {} selected",
                            number(info.selected_rows_count),
                            if info.selected_rows_count == 1 {
                                "row"
                            } else {
                                "rows"
                            }
                        )
                    } else if !info.selected_columns.is_empty() {
                        let count = info.selected_columns.len();
                        format!(
                            "   ·   {} {} selected",
                            number(count as u64),
                            if count == 1 { "column" } else { "columns" }
                        )
                    } else {
                        String::new()
                    };
                let size_text = if info.section.is_some() {
                    format!(
                        "Section {} of {}",
                        format_bytes(info.active_byte_len),
                        format_bytes(info.file_size),
                    )
                } else {
                    format!("{:.2} MiB", info.file_size as f64 / 1_048_576.)
                };
                let section_suffix = if let Some(section) = info.section.as_deref() {
                    let trust = match section.bounds.trust {
                        BoundaryTrust::Verified => "Verified",
                        BoundaryTrust::Speculative => "Speculative",
                    };
                    match section.first_global_data_row {
                        Some(first) => {
                            format!("   ·   {trust} · Global row {}+", number(first))
                        }
                        None => format!("   ·   {trust} · Global row unknown"),
                    }
                } else {
                    String::new()
                };
                let compressed_suffix = info
                    .compressed_label
                    .as_ref()
                    .map(|l| format!("   ·   {l}"))
                    .unwrap_or_default();
                let join_suffix = if info.join_reserved {
                    "   ·   Reserved for file operation"
                } else {
                    ""
                };
                format!(
                    "{}{}   ·   {}   ·   {} of {} columns   ·   {}{}{}{}{}",
                    rows,
                    selection_suffix,
                    size_text,
                    info.shown_columns.len(),
                    info.headers.len(),
                    encoding_label(info.encoding),
                    section_suffix,
                    compressed_suffix,
                    join_suffix,
                    if info.dirty {
                        "   ·   Unsaved edits"
                    } else {
                        ""
                    }
                )
            })
            .unwrap_or_else(|| "Ready".into());

        let (progress, index_control, save_cancel_state, can_cancel_index) =
            if let Some(info) = info {
                if let Some(ref decomp) = info.decompression_status {
                    (decomp.label.clone(), None, None, false)
                } else if info.saving {
                    let save_label = info.save_status.clone().unwrap_or_else(|| "Saving…".into());
                    (save_label, None, Some(info.save_cancel_requested), false)
                } else if info.filter_active {
                    let label = if info.filter_done {
                        if info.index_paused {
                            "Filter complete (indexing paused)".into()
                        } else if info.index_cancelled {
                            "Filter complete (index cancelled)".into()
                        } else {
                            "Filter complete".into()
                        }
                    } else {
                        "Filtering…".into()
                    };
                    let control =
                        if info.index_paused || info.can_pause_indexing || info.index_pausing {
                            Some((
                                info.index_paused,
                                info.index_pausing,
                                info.can_pause_indexing,
                                info.can_resume_indexing,
                            ))
                        } else {
                            None
                        };
                    (label, control, None, info.can_cancel_indexing)
                } else if info.live_watch.active {
                    let label = if info.live_watch.tail_follow {
                        format!(
                            "Live Watch (+{} rows)",
                            number(info.live_watch.appended_rows)
                        )
                    } else {
                        format!(
                            "Live Watch · scroll paused (+{} rows)",
                            number(info.live_watch.appended_rows)
                        )
                    };
                    (label, None, None, false)
                } else if info.live_watch.alert.is_some() {
                    let label = if info.source_changed {
                        "Live Watch stopped · Reload from disk"
                    } else {
                        "Live Watch stopped"
                    };
                    (label.into(), None, None, false)
                } else if info.source_changed {
                    ("Source changed on disk".into(), None, None, false)
                } else if info.index_done {
                    ("Index complete".into(), None, None, false)
                } else if info.index_cancelled {
                    (
                        format!(
                            "Index cancelled ({} rows) · Reload from disk to re-index",
                            number(info.index_committed_rows)
                        ),
                        None,
                        None,
                        false,
                    )
                } else if info.index_paused {
                    (
                        format!(
                            "Paused · {} / {} ({} rows)",
                            format_bytes(info.index_committed_bytes),
                            format_bytes(info.active_byte_len),
                            number(info.index_committed_rows)
                        ),
                        Some((true, false, false, info.can_resume_indexing)),
                        None,
                        info.can_cancel_indexing,
                    )
                } else if info.index_pausing {
                    (
                        "Pausing indexing…".into(),
                        Some((false, true, false, false)),
                        None,
                        info.can_cancel_indexing,
                    )
                } else {
                    let text = if info.index_bytes_read > info.index_committed_bytes {
                        format!(
                            "Indexing {:.0}% · {} committed ({} read)",
                            info.index_fraction * 100.0,
                            format_bytes(info.index_committed_bytes),
                            format_bytes(info.index_bytes_read)
                        )
                    } else {
                        format!(
                            "Indexing {:.0}% · {}",
                            info.index_fraction * 100.0,
                            format_bytes(info.index_committed_bytes)
                        )
                    };
                    (
                        text,
                        Some((false, false, info.can_pause_indexing, false)),
                        None,
                        info.can_cancel_indexing,
                    )
                }
            } else {
                let is_macos = cfg!(target_os = "macos");
                let keymap = self.controller.read(cx).resolved_keymap();
                let open_hint = match keymap
                    .entry(quarry_workbench::KeymapAction::OpenFile)
                    .and_then(|e| e.active_display(is_macos))
                {
                    Some(sc) => format!("{sc} to open"),
                    None => "File → Open…".to_owned(),
                };
                let new_win_hint = match keymap
                    .entry(quarry_workbench::KeymapAction::NewWindow)
                    .and_then(|e| e.active_display(is_macos))
                {
                    Some(sc) => format!("{sc} new window"),
                    None => "Window → New Window".to_owned(),
                };
                (format!("{open_hint} · {new_win_hint}"), None, None, false)
            };

        let (hud_memory, hud_volumes) = self
            .controller
            .read(cx)
            .resource_hud_for_window(self.window_id);
        let hud_text = format_resource_hud(hud_memory, &hud_volumes);
        let hud_low_disk = hud_volumes.iter().any(|v| v.low_disk);
        let hud_announcement = self
            .controller
            .read(cx)
            .hud_announcement(self.window_id)
            .cloned();

        let tabs_badge = if total_open_tabs > 1 {
            format!(
                "{} tabs ({} active)",
                total_open_tabs,
                self.controller.read(cx).scheduler().hydrated_count()
            )
        } else {
            "Quarry".into()
        };

        let corner_radii = gpui_kit::component::window_corner_radii(window, cx);
        let mut status_bar = div()
            .id("document-status")
            .role(Role::Group)
            .aria_label(format!("{status} · {progress}"))
            .relative()
            .flex()
            .items_center()
            .h(px(30.))
            .flex_shrink_0()
            .px_3()
            .gap_3()
            .rounded_bl(corner_radii.bottom_left)
            .rounded_br(corner_radii.bottom_right)
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(rgb(tokens.chrome.to_rgb_hex()))
            .text_size(px(12.))
            .font_features(grid::tabular_font_features())
            .text_color(cx.theme().muted_foreground)
            .child(status)
            .child(div().flex_1())
            .child(progress);

        if let Some(cancel_requested) = save_cancel_state {
            status_bar = status_bar.child(
                Button::new("save-cancel")
                    .label(if cancel_requested {
                        "Cancelling…"
                    } else {
                        "Cancel"
                    })
                    .accessibility_label("Cancel save")
                    .ghost()
                    .xsmall()
                    .disabled(cancel_requested)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |controller, cx| {
                            controller.cancel_save_active(this.window_id, cx);
                        });
                    })),
            );
        }

        if let Some((paused, pausing, can_pause, can_resume)) = index_control {
            let (label, aria_label, enabled) = if paused {
                ("Resume", "Resume indexing", can_resume)
            } else if pausing {
                ("Pausing…", "Pausing indexing", false)
            } else {
                ("Pause", "Pause indexing", can_pause)
            };
            status_bar = status_bar.child(
                Button::new("index-pause-resume")
                    .label(label)
                    .accessibility_label(aria_label)
                    .ghost()
                    .xsmall()
                    .disabled(!enabled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.pause_resume_indexing_action(&PauseResumeIndexing, window, cx);
                    })),
            );
        }

        if can_cancel_index {
            status_bar = status_bar.child(
                Button::new("index-cancel")
                    .label("Cancel")
                    .accessibility_label("Cancel indexing")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |controller, cx| {
                            controller.cancel_indexing_active(this.window_id, cx);
                        });
                    })),
            );
        }

        if !hud_text.is_empty() {
            status_bar = status_bar.child(
                div()
                    .id("resource-hud")
                    .role(Role::Group)
                    .aria_label(hud_text.clone())
                    .text_color(if hud_low_disk {
                        rgb(tokens.warning_text.to_rgb_hex()).into()
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(hud_text),
            );
        }

        if let Some(announcement) = hud_announcement {
            status_bar = status_bar.child(
                div()
                    .id("hud-announcement")
                    .role(if announcement.is_alert {
                        Role::Alert
                    } else {
                        Role::Status
                    })
                    .aria_label(announcement.text)
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(1.))
                    .h(px(1.))
                    .overflow_hidden(),
            );
        }

        if let Some(pending) = self.vim_state.pending_indicator() {
            status_bar = status_bar.child(
                div()
                    .id("vim-pending-key")
                    .role(Role::Status)
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(cx.theme().primary)
                    .text_color(cx.theme().primary_foreground)
                    .text_size(px(11.))
                    .child(pending),
            );
        }

        if self.controller.read(cx).vim_motions_enabled() {
            status_bar = status_bar.child(
                div()
                    .id("vim-mode-indicator")
                    .role(Role::Status)
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(cx.theme().border)
                    .text_size(px(11.))
                    .text_color(cx.theme().foreground)
                    .child("VIM"),
            );
        }

        status_bar.child(div().child(tabs_badge)).into_any_element()
    }

    fn render_frozen_preamble_band(
        &self,
        info: &DocumentSnapshot,
        tokens: &quarry_workbench::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if info.preamble_row_count == 0 {
            return None;
        }
        let table = self.table.read(cx);
        let delegate = table.delegate();
        let gutter_w = table
            .col_width(0)
            .map(f32::from)
            .unwrap_or_else(|| delegate.gutter_width_px(cx));
        let offset_x = table.horizontal_scroll_handle.offset().x;
        let viewport_w = table.horizontal_scroll_handle.bounds().size.width;
        let pinned_count = info.pinned_columns.len();
        let shown = &info.shown_columns;
        let pinned_slice = &shown[..pinned_count.min(shown.len())];
        let scroll_slice = &shown[pinned_count.min(shown.len())..];
        let scroll_range = delegate.scrolling_columns_for_viewport(offset_x, viewport_w, cx);
        let left_spacer_px: f32 = scroll_slice
            .iter()
            .take(scroll_range.start)
            .map(|&col| delegate.width_for_source_col(col))
            .sum();

        let controller = self.controller.read(cx);
        let pad_x = if controller.effective_word_wrap(self.window_id).is_active() {
            grid::GRID_CELL_PAD_X_WRAP_PX
        } else {
            grid::GRID_CELL_PAD_X_SINGLE_PX
        };
        let doc = controller.active_document(self.window_id)?;

        let mut rows_col = div()
            .id("frozen-header-preamble-band")
            .role(Role::Region)
            .aria_label(format!(
                "Frozen header preamble ({} row{})",
                info.preamble_row_count,
                if info.preamble_row_count == 1 {
                    ""
                } else {
                    "s"
                }
            ))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .w_full()
            .bg(rgb(tokens.header_fill.to_rgb_hex()))
            .border_b_2()
            .border_color(cx.theme().border);

        for row_idx in 0..info.preamble_row_count {
            let preamble_row = row_idx as u64;
            let mut row_el = div()
                .id(("frozen-preamble-row", row_idx))
                .h(px(FROZEN_PREAMBLE_ROW_HEIGHT_PX))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .border_b_1()
                .border_color(cx.theme().table_row_border)
                .text_size(px(quarry_workbench::GRID_FONT_SIZE));

            // Fixed left gutter matching DataTable's `#` column width
            let gutter_div = grid::column_right_divider(0, pinned_slice.len());
            row_el = row_el.child(
                div()
                    .w(px(gutter_w))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .px(px(pad_x))
                    .border_r_1()
                    .border_color(match gutter_div {
                        grid::VerticalDivider::GutterBoundary
                        | grid::VerticalDivider::PinnedBoundary => cx.theme().border,
                        grid::VerticalDivider::Hairline => cx.theme().table_row_border,
                    })
                    .text_size(px(11.))
                    .text_color(rgb(tokens.accent_text.to_rgb_hex()))
                    .child(format!("H{}", row_idx + 1)),
            );

            // Fixed left-pinned preamble cells
            for (pin_ix, &src_col) in pinned_slice.iter().enumerate() {
                let col_w = delegate.width_for_source_col(src_col);
                let text = doc
                    .preamble_cell_bytes(preamble_row, src_col)
                    .map(|raw| quarry_workbench::field_preview(raw, 120))
                    .unwrap_or_default();
                let divider = grid::column_right_divider(pin_ix + 1, pinned_slice.len());
                let mut cell = div()
                    .id(("frozen-preamble-pin", row_idx * 32 + pin_ix))
                    .w(px(col_w))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px(px(pad_x))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .cursor_pointer()
                    .text_color(cx.theme().muted_foreground)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if event.click_count == 2 {
                                this.show_preamble_edit_dialog(preamble_row, src_col, window, cx);
                            }
                        }),
                    )
                    .child(text);
                cell = match divider {
                    grid::VerticalDivider::PinnedBoundary => {
                        cell.border_r_2().border_color(cx.theme().border)
                    }
                    grid::VerticalDivider::GutterBoundary => {
                        cell.border_r_1().border_color(cx.theme().border)
                    }
                    grid::VerticalDivider::Hairline => {
                        cell.border_r_1().border_color(cx.theme().table_row_border)
                    }
                };
                row_el = row_el.child(cell);
            }

            // Horizontally synchronized scrollable preamble cells
            let mut scroll_inner = div().flex().flex_row().h_full().items_center().ml(offset_x);
            if left_spacer_px > 0.0 {
                scroll_inner = scroll_inner.child(div().w(px(left_spacer_px)).flex_shrink_0());
            }
            for scroll_ix in scroll_range.clone() {
                let Some(&src_col) = scroll_slice.get(scroll_ix) else {
                    break;
                };
                let col_w = delegate.width_for_source_col(src_col);
                let text = doc
                    .preamble_cell_bytes(preamble_row, src_col)
                    .map(|raw| quarry_workbench::field_preview(raw, 120))
                    .unwrap_or_default();
                scroll_inner = scroll_inner.child(
                    div()
                        .id(("frozen-preamble-cell", row_idx * 1024 + scroll_ix))
                        .w(px(col_w))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .px(px(pad_x))
                        .border_r_1()
                        .border_color(cx.theme().table_row_border)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .cursor_pointer()
                        .text_color(cx.theme().muted_foreground)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                if event.click_count == 2 {
                                    this.show_preamble_edit_dialog(
                                        preamble_row,
                                        src_col,
                                        window,
                                        cx,
                                    );
                                }
                            }),
                        )
                        .child(text),
                );
            }

            row_el = row_el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(scroll_inner),
            );
            rows_col = rows_col.child(row_el);
        }

        Some(rows_col.into_any_element())
    }
}

impl Render for QuarryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.focused(cx).is_none() {
            self.focus_handle.focus(window, cx);
        }
        let info = self.snapshot(cx);
        let loaded = info.is_some();
        let tabs = self.controller.read(cx).tabs_for_window(self.window_id);
        let total_open_tabs = self.controller.read(cx).scheduler().total_tabs();
        let show_whitespace = self.controller.read(cx).show_all_whitespace();
        let semantic_tinting = self.controller.read(cx).semantic_tinting_enabled();
        let word_wrap = self.controller.read(cx).effective_word_wrap(self.window_id);
        let focus_mode = self.focus_mode;
        let filename = info
            .as_ref()
            .map(|i| i.filename.clone())
            .unwrap_or_else(|| "Open file…".into());
        let can_undo = self.command_enabled(CommandId::Undo, cx);
        let can_redo = self.command_enabled(CommandId::Redo, cx);
        let can_save = self.command_enabled(CommandId::Save, cx);
        let can_save_as = self.command_enabled(CommandId::SaveAs, cx);
        let busy = info.as_ref().is_some_and(|i| i.busy);
        let tokens = self.controller.read(cx).active_palette();
        let message = self
            .controller
            .read(cx)
            .window_message(self.window_id)
            .cloned();

        let mut body = div()
            .id("quarry-window-root")
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(13.))
            .track_focus(&self.focus_handle)
            .key_context(QUARRY_KEY_CONTEXT)
            .capture_action(cx.listener(|_, _: &InputCopy, _, cx| {
                bump_clipboard_generation(cx);
            }))
            .capture_action(cx.listener(|_, _: &InputCut, _, cx| {
                bump_clipboard_generation(cx);
            }))
            .drag_over::<ExternalPaths>(|style, _, _, cx| {
                style.border_2().border_color(cx.theme().primary)
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                this.handle_dropped_paths(paths.paths().to_vec(), cx);
            }))
            .on_action(cx.listener(Self::new_window_action))
            .on_action(cx.listener(Self::open_action))
            .on_action(cx.listener(Self::open_section_action))
            .on_action(cx.listener(Self::open_utf8))
            .on_action(cx.listener(Self::open_utf16le))
            .on_action(cx.listener(Self::open_utf16be))
            .on_action(cx.listener(Self::open_win1252))
            .on_action(cx.listener(Self::open_iso88591))
            .on_action(cx.listener(Self::close_tab_action))
            .on_action(cx.listener(Self::close_window_action))
            .on_action(cx.listener(Self::move_tab_to_new_window_action))
            .on_action(cx.listener(Self::next_tab_action))
            .on_action(cx.listener(Self::previous_tab_action))
            .on_action(cx.listener(Self::copy_action))
            .when(
                self.controller
                    .read(cx)
                    .active_document(self.window_id)
                    .is_some_and(quarry_workbench::Document::has_smart_copy_target),
                |el| {
                    el.on_action(cx.listener(Self::copy_as_tsv_action))
                        .on_action(cx.listener(Self::copy_as_csv_action))
                        .on_action(cx.listener(Self::copy_as_json_action))
                        .on_action(cx.listener(Self::copy_as_sql_in_action))
                        .on_action(cx.listener(Self::copy_as_markdown_action))
                },
            )
            .on_action(cx.listener(Self::open_context_menu_action))
            .on_action(cx.listener(Self::open_command_palette_action))
            .on_action(cx.listener(Self::go_to_row_or_column_action))
            .on_action(cx.listener(Self::toggle_vim_motions_action))
            .on_action(cx.listener(Self::toggle_bookmark_action))
            .on_action(cx.listener(Self::next_bookmark_action))
            .on_action(cx.listener(Self::previous_bookmark_action))
            .on_action(cx.listener(Self::clear_bookmarks_action))
            // macOS validates native menu items against the active window's
            // actions, even when the in-window menu marks them disabled.
            .when(!info.as_ref().is_some_and(|i| i.live_watch.active), |el| {
                el.on_action(cx.listener(Self::find_action))
                    .on_action(cx.listener(Self::find_next_action))
                    .on_action(cx.listener(Self::find_previous_action))
                    .on_action(cx.listener(Self::replace_action))
                    .on_action(cx.listener(Self::reload_action))
                    .on_action(cx.listener(Self::save_action))
                    .on_action(cx.listener(Self::save_as_action))
                    .on_action(cx.listener(Self::save_as_utf8_action))
                    .on_action(cx.listener(Self::export_filtered_action))
                    .on_action(cx.listener(Self::discard_action))
                    .on_action(cx.listener(Self::undo_action))
                    .on_action(cx.listener(Self::redo_action))
                    .on_action(cx.listener(Self::edit_action))
                    .on_action(cx.listener(Self::rename_header_action))
                    .on_action(cx.listener(Self::sort_rows_action))
                    .on_action(cx.listener(Self::find_duplicates_action))
                    .on_action(cx.listener(Self::cleanup_columns_action))
                    .on_action(cx.listener(Self::insert_rows_action))
                    .on_action(cx.listener(Self::insert_columns_action))
                    .on_action(cx.listener(Self::delete_selected_rows_action))
                    .on_action(cx.listener(Self::delete_selected_columns_action))
                    .on_action(cx.listener(Self::move_columns_action))
                    .on_action(cx.listener(Self::split_column_action))
                    .on_action(cx.listener(Self::combine_columns_action))
            })
            .on_action(cx.listener(Self::pause_resume_indexing_action))
            .on_action(cx.listener(Self::verify_section_boundary_action))
            .on_action(cx.listener(Self::toggle_live_watch_action))
            .on_action(cx.listener(Self::toggle_whitespace_action))
            .on_action(cx.listener(Self::toggle_word_wrap_action))
            .on_action(cx.listener(Self::toggle_semantic_tinting_action))
            .on_action(cx.listener(Self::toggle_focus_mode_action))
            .on_action(cx.listener(Self::pin_selected_column_action))
            .on_action(cx.listener(Self::unpin_selected_column_action))
            .on_action(cx.listener(Self::unpin_all_columns_action))
            .on_action(cx.listener(Self::theme_system_action))
            .on_action(cx.listener(Self::theme_light_action))
            .on_action(cx.listener(Self::theme_dark_action))
            .on_action(cx.listener(Self::theme_omarchy_action))
            .on_action(cx.listener(Self::theme_custom_action))
            .on_action(cx.listener(Self::open_keybindings_action))
            .on_action(cx.listener(Self::toggle_columns_action))
            .on_action(cx.listener(Self::toggle_filters_action))
            .on_action(cx.listener(Self::toggle_query_bar_action))
            .on_action(cx.listener(Self::toggle_cell_inspector_action))
            .on_action(cx.listener(Self::toggle_bookmarks_action))
            .when(self.command_enabled(CommandId::ExportJson, cx), |el| {
                el.on_action(cx.listener(Self::export_json_action))
            })
            .when(self.command_enabled(CommandId::SplitFile, cx), |el| {
                el.on_action(cx.listener(Self::split_file_action))
            })
            .on_action(cx.listener(Self::combine_files_action))
            .on_action(cx.listener(Self::join_files_action))
            .on_action(cx.listener(Self::inspect_file_action))
            .on_action(cx.listener(Self::temporary_storage_action))
            .on_action(cx.listener(Self::about_quarry_action))
            .on_action(cx.listener(Self::check_for_updates_action))
            .on_action(cx.listener(Self::update_settings_action))
            .on_action(cx.listener(Self::quit_action));

        if !focus_mode {
            #[cfg(not(target_os = "macos"))]
            {
                let window_title = window_chrome::format_window_title(
                    info.as_ref().map(|snap| snap.filename.as_str()),
                    info.as_ref().is_some_and(|snap| snap.dirty),
                );
                let weak_self = cx.weak_entity();
                body = body.child(window_chrome::render_linux_top_bar(
                    self.menu_bar.clone(),
                    window_title,
                    tokens.chrome.to_rgb_hex(),
                    move |window, cx| {
                        let _ = weak_self.update(cx, |this, cx| {
                            this.close_window_requested(window, cx);
                        });
                    },
                    window,
                    cx,
                ));
            }

            if !tabs.is_empty() {
                body = body.child(self.render_tab_bar(&tabs, loaded, &tokens, cx));
            }

            let live_watch_snapshot = info
                .as_ref()
                .map(|snap| snap.live_watch.clone())
                .unwrap_or_default();
            let available_rows = info.as_ref().map_or(0, |snap| snap.available_rows);
            body = body.child(self.render_toolbar(
                filename.clone(),
                loaded,
                available_rows,
                busy,
                show_whitespace,
                semantic_tinting,
                word_wrap,
                &live_watch_snapshot,
                can_undo,
                can_redo,
                can_save,
                can_save_as,
                &tokens,
                window,
                cx,
            ));
        }

        if loaded && self.find_bar.read(cx).is_open() {
            body = body.child(self.find_bar.clone());
        }
        if loaded && self.query_bar.read(cx).is_open() {
            body = body.child(self.query_bar.clone());
        }

        if !focus_mode
            && let Some((update, install_ctx, copied_cmd)) = {
                let c = self.controller.read(cx);
                c.visible_available_update().map(|u| {
                    (
                        u.clone(),
                        c.install_context.clone(),
                        c.update_command_copied,
                    )
                })
            }
        {
            body = body.child(updates_ui::render_update_available_banner(
                self.controller.clone(),
                &update,
                &install_ctx,
                &tokens,
                copied_cmd,
                cx,
            ));
        }

        if let Some(ref snap) = info {
            if !focus_mode {
                if let Some(banner) = self.render_live_watch_banner(snap, &tokens, cx) {
                    body = body.child(banner);
                }
                if let Some(banner) = self.render_section_banner(snap, &tokens, cx) {
                    body = body.child(banner);
                }
                if let Some(banner) = self.render_gzip_banner(snap, &tokens, cx) {
                    body = body.child(banner);
                }
                if let Some(banner) = self.render_encoding_banner(snap, &tokens, cx) {
                    body = body.child(banner);
                }
            }
            if (!focus_mode
                || snap.duplicate_preview.is_some()
                || snap.pending_split_confirm_bytes.is_some())
                && let Some(banner) = self.render_operation_banner(snap, &tokens, cx)
            {
                body = body.child(banner);
            }
        }

        if loaded {
            let table = self.table.clone();
            let shift_horizontal_scroll = canvas(
                move |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |_, hitbox, window, _| {
                    let table = table.clone();
                    let line_height = window.line_height();
                    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                        if !(phase.capture()
                            && hitbox.should_handle_scroll(window)
                            && event.modifiers.shift)
                        {
                            return;
                        }
                        let delta = event.delta.pixel_delta(line_height);
                        if delta.x.is_zero() && !delta.y.is_zero() {
                            table.update(cx, |table, cx| {
                                let mut offset = table.horizontal_scroll_handle.offset();
                                offset.x += delta.y;
                                table.horizontal_scroll_handle.set_offset(offset);
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                    });
                },
            )
            .absolute()
            .size_full();
            let header_height = if focus_mode {
                FOCUS_MODE_HEADER_ROW_HEIGHT_PX
            } else {
                SINGLE_LINE_ROW_HEIGHT_PX
            };
            let data_table = if word_wrap.is_active() {
                DataTable::new(&self.table)
                    .accessibility_label(format!("{filename} data grid"))
                    .stripe(true)
                    .bordered(false)
                    .with_size(Size::Size(px(WRAPPED_ROW_HEIGHT_PX)))
                    .header_row_height(px(header_height))
            } else if focus_mode {
                DataTable::new(&self.table)
                    .accessibility_label(format!("{filename} data grid"))
                    .stripe(true)
                    .bordered(false)
                    .small()
                    .header_row_height(px(header_height))
            } else {
                DataTable::new(&self.table)
                    .accessibility_label(format!("{filename} data grid"))
                    .stripe(true)
                    .bordered(false)
                    .small()
            };
            let table_area = div()
                .id("quarry-table-area")
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(shift_horizontal_scroll)
                .child(data_table);
            let mut grid_pane = div()
                .id("quarry-grid-container")
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .capture_action(cx.listener(|this, _: &TableCancel, window, cx| {
                    if this.table.focus_handle(cx).is_focused(window) && this.cancel_vim_pending(cx)
                    {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|this, _: &SelectUp, window, cx| {
                    this.handle_grid_table_motion(CursorMotion::Up, window, cx);
                }))
                .capture_action(cx.listener(|this, _: &SelectDown, window, cx| {
                    this.handle_grid_table_motion(CursorMotion::Down, window, cx);
                }))
                .capture_action(cx.listener(|this, _: &SelectPrevColumn, window, cx| {
                    this.handle_grid_table_motion(CursorMotion::Left, window, cx);
                }))
                .capture_action(cx.listener(|this, _: &SelectNextColumn, window, cx| {
                    this.handle_grid_table_motion(CursorMotion::Right, window, cx);
                }))
                .capture_action(cx.listener(|this, _: &SelectFirst, window, cx| {
                    this.handle_grid_table_motion(CursorMotion::RowStart, window, cx);
                }))
                .capture_action(cx.listener(|this, _: &SelectLast, window, cx| {
                    this.handle_grid_table_motion(CursorMotion::RowEnd, window, cx);
                }))
                .capture_action(cx.listener(|this, _: &SelectPageUp, window, cx| {
                    let step = this.table.read(cx).delegate().visible_rows().len().max(1);
                    this.handle_grid_table_motion(CursorMotion::PageUp(step), window, cx);
                }))
                .capture_action(cx.listener(|this, _: &SelectPageDown, window, cx| {
                    let step = this.table.read(cx).delegate().visible_rows().len().max(1);
                    this.handle_grid_table_motion(CursorMotion::PageDown(step), window, cx);
                }))
                .capture_key_down(cx.listener(Self::handle_grid_key_down));

            if let Some(ref snap) = info
                && let Some(band) = self.render_frozen_preamble_band(snap, &tokens, cx)
            {
                grid_pane = grid_pane.child(band);
            }
            grid_pane = grid_pane.child(table_area);

            let mut workspace = div()
                .id("quarry-workspace-split")
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(grid_pane);

            if self.cell_inspector.read(cx).is_open() {
                workspace = workspace.child(self.cell_inspector.clone());
            }

            body = body.child(workspace);
        } else {
            body = body.child(self.render_welcome(cx));
        }

        if !focus_mode {
            if let Some(theme_banner) = self.render_theme_banner(&tokens, cx) {
                body = body.child(theme_banner);
            }

            if let Some(keymap_banner) = self.render_keymap_banner(&tokens, cx) {
                body = body.child(keymap_banner);
            }

            if let Some(msg) = message {
                body = body.child(self.render_status_banner(msg, info.as_ref(), &tokens, cx));
            }

            body = body.child(self.render_status_bar(
                info.as_ref(),
                total_open_tabs,
                &tokens,
                window,
                cx,
            ));
        } else {
            if let Some(msg) = message {
                let pending_diag_msg = info
                    .as_ref()
                    .and_then(|i| i.pending_diagnostic_message.as_deref());
                if msg.severity == quarry_workbench::MessageSeverity::Error
                    || msg.inspection_target.is_some()
                    || msg.diagnostic.is_some()
                    || pending_diag_msg.is_some()
                {
                    body = body.child(self.render_status_banner(msg, info.as_ref(), &tokens, cx));
                }
            }
            let focus_exit_tooltip = match self
                .controller
                .read(cx)
                .resolved_keymap()
                .entry(quarry_workbench::KeymapAction::ToggleFocusMode)
                .and_then(|e| e.active_display(cfg!(target_os = "macos")))
            {
                Some(shortcut) => format!("Exit Focus Mode ({shortcut})"),
                None => "Exit Focus Mode".to_owned(),
            };
            body = body.relative().child(
                div()
                    .id("focus-mode-exit-overlay")
                    .absolute()
                    .top(px(2.))
                    .right(px(6.))
                    .child(
                        Button::new("exit-focus-mode")
                            .label("Exit Focus")
                            .accessibility_label("Exit Focus Mode")
                            .tooltip(focus_exit_tooltip)
                            .xsmall()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_focus_mode_action(&ToggleFocusMode, window, cx);
                            })),
                    ),
            );
        }

        if self.command_palette.read(cx).is_open() {
            let palette = self.command_palette.clone();
            let win_size = window.bounds().size;
            body = body.child(
                deferred(
                    anchored().child(
                        div()
                            .id("command-palette-backdrop")
                            .w(win_size.width)
                            .h(win_size.height)
                            .flex()
                            .justify_center()
                            .items_start()
                            .pt(px(56.))
                            .bg(hsla(0., 0., 0., 0.25))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.command_palette.update(cx, |p, cx| p.close(cx));
                                }),
                            )
                            .child(
                                div()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .child(palette),
                            ),
                    ),
                )
                .with_priority(gpui_kit::base::POPUP_PRIORITY),
            );
        }

        if let Some(active_menu) = &self.grid_context_menu {
            let menu = active_menu.menu.clone();
            let position = active_menu.position;
            let win_size = window.bounds().size;
            body = body.child(
                deferred(
                    anchored().child(
                        div()
                            .id("grid-context-menu-backdrop")
                            .w(win_size.width)
                            .h(win_size.height)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.close_grid_context_menu_and_restore_focus(window, cx);
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, _, window, cx| {
                                    this.close_grid_context_menu_and_restore_focus(window, cx);
                                }),
                            )
                            .on_scroll(|_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                anchored()
                                    .position(position)
                                    .snap_to_window_with_margin(px(8.))
                                    .anchor(Anchor::TopLeft)
                                    .child(menu),
                            ),
                    ),
                )
                .with_priority(gpui_kit::base::POPUP_PRIORITY),
            );
        }

        body
    }
}

impl Drop for QuarryWindow {
    fn drop(&mut self) {
        self.cancel_active_copy();
    }
}

fn format_resource_hud(
    memory: Option<ProcessMemorySample>,
    volumes: &[VolumeSpaceSample],
) -> String {
    let mut parts = Vec::new();
    if let Some(mem) = memory {
        parts.push(format!("{} {}", mem.label, format_bytes(mem.bytes)));
    }
    for volume in volumes {
        parts.push(format!(
            "{} {} free",
            volume.label,
            format_bytes(volume.available_bytes)
        ));
    }
    parts.join(" · ")
}

fn number(value: u64) -> String {
    let text = value.to_string();
    let mut out = String::with_capacity(text.len() + text.len() / 3);
    for (i, ch) in text.chars().enumerate() {
        if i > 0 && (text.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn window_appearance_to_theme(appearance: WindowAppearance) -> ThemeAppearance {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeAppearance::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeAppearance::Light,
    }
}

pub(crate) fn apply_resolved_theme(resolved: &ResolvedTheme, cx: &mut App) {
    let mode = match resolved.appearance {
        ThemeAppearance::Light => ThemeMode::Light,
        ThemeAppearance::Dark => ThemeMode::Dark,
    };
    Theme::change(mode, None, cx);
    let tokens = &resolved.palette;
    let is_dark = resolved.appearance == ThemeAppearance::Dark;
    let contrast_safe_primary_variant =
        |preferred: quarry_workbench::Rgba, alternate: quarry_workbench::Rgba| {
            if quarry_workbench::contrast_ratio(tokens.on_accent, preferred) >= 4.5 {
                preferred
            } else if quarry_workbench::contrast_ratio(tokens.on_accent, alternate) >= 4.5 {
                alternate
            } else {
                tokens.selection_strong
            }
        };
    let primary_hover = contrast_safe_primary_variant(
        tokens.selection_strong.blend(
            if is_dark {
                tokens.text
            } else {
                tokens.on_accent
            },
            0.10,
        ),
        tokens.selection_strong.blend(tokens.canvas, 0.10),
    );
    let primary_active = contrast_safe_primary_variant(
        tokens.selection_strong.blend(
            if is_dark {
                tokens.canvas
            } else {
                tokens.on_accent
            },
            0.18,
        ),
        tokens
            .selection_strong
            .blend(if is_dark { tokens.text } else { tokens.canvas }, 0.16),
    );

    let theme = Theme::global_mut(cx);
    theme.font_size = px(quarry_workbench::theme::GRID_FONT_SIZE);
    theme.radius = px(f32::from(quarry_workbench::theme::CONTROL_RADIUS));
    theme.radius_lg = px(f32::from(quarry_workbench::theme::WINDOW_RADIUS));
    theme.colors.background = rgb(tokens.chrome.to_rgb_hex()).into();
    theme.colors.foreground = rgb(tokens.text.to_rgb_hex()).into();
    theme.colors.border = rgb(tokens.separator.to_rgb_hex()).into();
    theme.colors.input = rgb(tokens.control_border.to_rgb_hex()).into();
    theme.colors.ring = rgb(tokens.selection_strong.to_rgb_hex()).into();
    theme.colors.muted = rgb(tokens.hover.to_rgb_hex()).into();
    theme.colors.muted_foreground = rgb(tokens.text_secondary.to_rgb_hex()).into();
    theme.colors.accent = rgb(tokens.hover.to_rgb_hex()).into();
    theme.colors.accent_foreground = rgb(tokens.text.to_rgb_hex()).into();
    theme.colors.secondary = rgb(tokens.control.to_rgb_hex()).into();
    theme.colors.secondary_hover = rgb(tokens.hover.to_rgb_hex()).into();
    theme.colors.secondary_active = rgb(tokens.pressed.to_rgb_hex()).into();
    theme.colors.secondary_foreground = rgb(tokens.text.to_rgb_hex()).into();
    theme.colors.button = rgb(tokens.control.to_rgb_hex()).into();
    theme.colors.button_hover = rgb(tokens.hover.to_rgb_hex()).into();
    theme.colors.button_active = rgb(tokens.pressed.to_rgb_hex()).into();
    theme.colors.button_foreground = rgb(tokens.text.to_rgb_hex()).into();
    theme.colors.primary = rgb(tokens.selection_strong.to_rgb_hex()).into();
    theme.colors.primary_hover = rgb(primary_hover.to_rgb_hex()).into();
    theme.colors.primary_active = rgb(primary_active.to_rgb_hex()).into();
    theme.colors.primary_foreground = rgb(tokens.on_accent.to_rgb_hex()).into();
    theme.colors.button_primary = theme.colors.primary;
    theme.colors.button_primary_hover = theme.colors.primary_hover;
    theme.colors.button_primary_active = theme.colors.primary_active;
    theme.colors.button_primary_foreground = theme.colors.primary_foreground;
    theme.colors.table = rgb(tokens.canvas.to_rgb_hex()).into();
    theme.colors.table_even = rgb(tokens.zebra.to_rgb_hex()).into();
    theme.colors.table_head = rgb(tokens.header_fill.to_rgb_hex()).into();
    theme.colors.table_head_foreground = rgb(tokens.text_secondary.to_rgb_hex()).into();
    theme.colors.table_row_border = rgb(tokens.grid_line.to_rgb_hex()).into();
    theme.colors.table_hover = rgb(tokens.hover.to_rgb_hex()).into();
    // `gpui-component` paints `table_active` and `list_active` as absolute
    // overlays on top of cell/row text, so keep them translucent (matching
    // `ThemeConfig::apply_config`'s 0.2 alpha cap) or active cells blank out
    // their own text.
    let active_overlay: gpui_kit::Hsla = rgb(tokens.selection_strong.to_rgb_hex()).into();
    theme.colors.table_active = active_overlay.opacity(0.22);
    theme.colors.table_active_border = rgb(tokens.selection_strong.to_rgb_hex()).into();
    theme.colors.list = rgb(tokens.canvas.to_rgb_hex()).into();
    theme.colors.list_hover = rgb(tokens.hover.to_rgb_hex()).into();
    theme.colors.list_active = active_overlay.opacity(0.22);
    theme.colors.list_active_border = rgb(tokens.selection_strong.to_rgb_hex()).into();
    theme.colors.popover = rgb(tokens.canvas.to_rgb_hex()).into();
    theme.colors.popover_foreground = rgb(tokens.text.to_rgb_hex()).into();
    theme.colors.link = rgb(tokens.accent_text.to_rgb_hex()).into();
    theme.colors.link_hover = rgb(tokens.accent_text.to_rgb_hex()).into();
    theme.colors.link_active = rgb(tokens.accent_text.to_rgb_hex()).into();
    theme.colors.danger = rgb(tokens.error_text.to_rgb_hex()).into();
    theme.colors.danger_foreground = rgb(tokens.canvas.to_rgb_hex()).into();
    theme.colors.button_danger = rgb(tokens.error_fill.to_rgb_hex()).into();
    theme.colors.button_danger_hover = rgb(tokens
        .error_fill
        .blend(tokens.error_text, 0.14)
        .to_rgb_hex())
    .into();
    theme.colors.button_danger_active = rgb(tokens
        .error_fill
        .blend(tokens.error_text, 0.24)
        .to_rgb_hex())
    .into();
    theme.colors.button_danger_foreground = rgb(tokens.error_text.to_rgb_hex()).into();
    theme.colors.warning = rgb(tokens.warning_text.to_rgb_hex()).into();
    theme.colors.warning_foreground = rgb(tokens.canvas.to_rgb_hex()).into();
    theme.colors.button_warning = rgb(tokens.warning_fill.to_rgb_hex()).into();
    theme.colors.button_warning_hover = rgb(tokens
        .warning_fill
        .blend(tokens.warning_text, 0.14)
        .to_rgb_hex())
    .into();
    theme.colors.button_warning_active = rgb(tokens
        .warning_fill
        .blend(tokens.warning_text, 0.24)
        .to_rgb_hex())
    .into();
    theme.colors.button_warning_foreground = rgb(tokens.warning_text.to_rgb_hex()).into();
    theme.colors.success = rgb(tokens.success_text.to_rgb_hex()).into();
    theme.colors.success_foreground = rgb(tokens.canvas.to_rgb_hex()).into();
    theme.tokens = theme.colors.into();
    Theme::sync_base(cx);
}

#[cfg(test)]
fn apply_light_theme(cx: &mut App) {
    let light =
        quarry_workbench::resolve_theme(ThemePreference::Light, ThemeAppearance::Light, None);
    apply_resolved_theme(&light, cx);
}

fn filter_launch_paths<I>(args: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = OsString>,
{
    args.into_iter()
        .filter(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .map(PathBuf::from)
        .collect()
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Parses a local `file://` URL delivered by the OS (for example macOS Finder
/// `application:openURLs:`) into a local filesystem `PathBuf`. Rejects non-`file`
/// schemes, remote authorities, malformed percent escapes, and NUL bytes.
fn file_url_to_path(raw: &str) -> Option<PathBuf> {
    let raw_bytes = raw.as_bytes();
    if !raw_bytes
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"file://"))
    {
        return None;
    }
    let rest = &raw_bytes[7..];
    let rest = rest
        .split(|&b| b == b'?' || b == b'#')
        .next()
        .unwrap_or(rest);
    let bytes = if rest.starts_with(b"/") {
        rest
    } else if rest
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"localhost/"))
    {
        &rest[9..]
    } else {
        return None;
    };

    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = decode_hex_nibble(bytes[i + 1])?;
            let lo = decode_hex_nibble(bytes[i + 2])?;
            let value = (hi << 4) | lo;
            if value == 0 {
                return None;
            }
            decoded.push(value);
            i += 3;
        } else if bytes[i] == 0 {
            return None;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    if decoded.is_empty() {
        return None;
    }

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(OsString::from_vec(decoded)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(decoded).ok().map(PathBuf::from)
    }
}

pub(crate) fn open_external_paths_in_app(
    controller: &Entity<WorkbenchController>,
    paths: Vec<PathBuf>,
    cx: &mut App,
) -> Option<Result<(WindowId, DocumentId), AppMessage>> {
    if paths.is_empty() {
        return None;
    }
    let preferred_window = controller
        .read(cx)
        .preferred_window_for_external_open(cx.active_window());
    if preferred_window.is_none() {
        open_quarry_window(controller.clone(), paths, None, cx);
        cx.activate(true);
        return None;
    }
    let outcome = controller.update(cx, |controller, cx| {
        controller.open_external_paths(preferred_window, paths, cx)
    });
    cx.activate(true);
    outcome
}

#[derive(Default)]
struct ExternalOpenState {
    queued: Vec<PathBuf>,
    ready: Option<(AsyncApp, Entity<WorkbenchController>)>,
}

fn open_quarry_window(
    controller: Entity<WorkbenchController>,
    initial_paths: Vec<PathBuf>,
    moved_tab: Option<DocumentId>,
    cx: &mut App,
) {
    let window_id = controller.update(cx, |controller, _| controller.allocate_window());
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let controller_for_handle = controller.clone();
    let created_view: Rc<RefCell<Option<Entity<QuarryWindow>>>> = Rc::new(RefCell::new(None));
    let created_view_slot = Rc::clone(&created_view);
    if let Ok(handle) = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(MIN_WINDOW_WIDTH_PX), px(MIN_WINDOW_HEIGHT_PX))),
            titlebar: Some(TitlebarOptions {
                title: Some("Quarry".into()),
                ..Default::default()
            }),
            app_id: Some("dev.quarry.gpui".into()),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| QuarryWindow::new(window_id, controller.clone(), window, cx));
            *created_view_slot.borrow_mut() = Some(view.clone());
            if let Some(doc_id) = moved_tab {
                let _ = controller.update(cx, |c, cx| c.move_tab_to_window(doc_id, window_id, cx));
                view.update(cx, |this, cx| this.sync_from_controller(window, cx));
            } else if !initial_paths.is_empty() {
                view.update(cx, |this, cx| {
                    this.open_paths_direct(initial_paths, OpenOptions::default(), None, window, cx);
                });
            }
            cx.new(|cx| Root::new(view, window, cx))
        },
    ) {
        controller_for_handle.update(cx, |controller, _| {
            controller.register_window_handle(window_id, handle);
        });
        if let Some(view) = created_view.borrow_mut().take() {
            let any_handle: AnyWindowHandle = handle.into();
            let _ = cx.update_window(any_handle, |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.maybe_open_update_opt_in_prompt(window, cx);
                });
            });
        }
    }
}

fn apply_keymap_or_fallback(
    controller: &Entity<WorkbenchController>,
    keymap: &quarry_workbench::ResolvedKeymap,
    cx: &mut App,
) {
    if let Err(err) = apply_keymap_bindings(keymap, cx) {
        let fallback = controller.update(cx, |c, cx| c.fallback_keymap_with_warning(err, cx));
        let _ = apply_keymap_bindings(&fallback, cx);
    }
}

fn main() {
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    linux_venus::prepare_graphics();

    #[cfg(target_os = "macos")]
    let _install_lock = match quarry_core::acquire_macos_install_lock(APP_ID) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("Quarry cannot start while an update is in progress: {error}");
            return;
        }
    };

    let _nofile_status = quarry_core::raise_nofile_limit(quarry_workbench::DEFAULT_NOFILE_TARGET);
    let initial_paths = filter_launch_paths(std::env::args_os().skip(1));
    let external_open = Rc::new(RefCell::new(ExternalOpenState::default()));
    let external_open_for_urls = Rc::clone(&external_open);

    let application = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    application.on_open_urls(move |urls| {
        let paths: Vec<PathBuf> = urls.iter().filter_map(|u| file_url_to_path(u)).collect();
        if paths.is_empty() {
            return;
        }
        let dispatch = {
            let mut state = external_open_for_urls.borrow_mut();
            if let Some((async_app, controller)) = state.ready.clone() {
                Some((async_app, controller))
            } else {
                state.queued.extend(paths.clone());
                None
            }
        };
        if let Some((async_app, controller)) = dispatch {
            async_app
                .spawn(async move |cx| {
                    cx.update(|cx| {
                        let _ = open_external_paths_in_app(&controller, paths, cx);
                    });
                })
                .detach();
        }
    });
    application.on_reopen(|cx| {
        if cx.windows().is_empty()
            && let Some(controller) = WorkbenchController::try_global(cx)
        {
            open_quarry_window(controller, Vec::new(), None, cx);
            cx.activate(true);
        }
    });
    application.run(move |cx| {
        gpui_kit::init(cx);
        let controller = WorkbenchController::init(cx);
        let (auto_check, include_beta, relaunch_wakeup, run_bg_update_check) = {
            let c = controller.read(cx);
            let auto = c.update_prefs.auto_check_enabled();
            let beta = c
                .update_prefs
                .include_beta_enabled(&c.install_context.current_version);
            let bg = c.update_prefs.should_run_background_check(
                &c.install_context,
                quarry_workbench::current_unix_timestamp(),
            );
            (auto, beta, c.ui_wakeup_notifier(), bg)
        };
        updates_ui::AppSparkleHandle::init(auto_check, include_beta, relaunch_wakeup, cx);
        let initial_keymap = controller.read(cx).resolved_keymap().clone();
        apply_keymap_or_fallback(&controller, &initial_keymap, cx);
        install_menus(cx);
        let initial_theme = controller.read(cx).resolved_theme().clone();
        apply_resolved_theme(&initial_theme, cx);
        let quit_controller = controller.clone();
        cx.on_app_quit(move |cx| {
            quit_controller.update(cx, |controller, _| controller.shutdown_cleanup());
            async {}
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            cx.update(|cx| {
                let mut open_paths = initial_paths;
                {
                    let mut state = external_open.borrow_mut();
                    open_paths.append(&mut state.queued);
                }
                open_quarry_window(controller.clone(), open_paths, None, cx);
                let late_paths = {
                    let mut state = external_open.borrow_mut();
                    state.ready = Some((cx.to_async(), controller.clone()));
                    std::mem::take(&mut state.queued)
                };
                if !late_paths.is_empty() {
                    let _ = open_external_paths_in_app(&controller, late_paths, cx);
                }
                if run_bg_update_check {
                    updates_ui::trigger_update_check(controller.clone(), false, cx);
                }
            });
        })
        .detach();
        cx.activate(true);
    });
}
