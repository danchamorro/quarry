//! Native macOS application menus, Linux in-window menu bar sync, and platform shortcuts.

use std::rc::Rc;

use gpui_kit::{Action, App, Global, KeyBinding, KeyBindingContextPredicate, Menu, MenuItem};
use quarry_core::Encoding;
use quarry_workbench::{KeymapAction, ResolvedKeymap};

gpui_kit::actions!(
    quarry_app,
    [
        NewWindow,
        OpenFile,
        OpenSection,
        OpenUtf8,
        OpenUtf16Le,
        OpenUtf16Be,
        OpenWindows1252,
        OpenIso88591,
        CloseTab,
        CloseWindow,
        MoveTabToNewWindow,
        NextTab,
        PreviousTab,
        ReloadFromDisk,
        SaveFile,
        SaveAsFile,
        SaveAsUtf8,
        ExportFiltered,
        ExportJson,
        DiscardChanges,
        UndoEdit,
        RedoEdit,
        CopySelection,
        CopyAsTsv,
        CopyAsCsv,
        CopyAsJson,
        CopyAsSqlIn,
        CopyAsMarkdown,
        EditCell,
        RenameHeader,
        OpenContextMenu,
        FindText,
        FindNext,
        FindPrevious,
        ReplaceText,
        OpenCommandPalette,
        GoToRowOrColumn,
        ToggleVimMotions,
        ToggleBookmark,
        NextBookmark,
        PreviousBookmark,
        ClearBookmarks,
        SortRows,
        FindDuplicates,
        CleanupColumns,
        InsertRows,
        InsertColumns,
        DeleteSelectedRows,
        DeleteSelectedColumns,
        MoveColumns,
        SplitColumn,
        CombineColumns,
        PauseResumeIndexing,
        VerifySectionBoundary,
        ToggleLiveWatch,
        ShowAllWhitespace,
        ToggleWordWrap,
        ToggleSemanticTinting,
        ToggleFocusMode,
        PinSelectedColumn,
        UnpinSelectedColumn,
        UnpinAllColumns,
        ThemeSystem,
        ThemeLight,
        ThemeDark,
        ThemeOmarchy,
        ThemeCustom,
        OpenKeybindings,
        ToggleColumns,
        ToggleFilters,
        ToggleQueryBar,
        ToggleCellInspector,
        ToggleBookmarks,
        SplitFile,
        CombineFiles,
        JoinFiles,
        InspectFile,
        TemporaryStorage,
        AboutQuarry,
        CheckForUpdates,
        UpdateSettings,
        QuitApp,
    ]
);

pub const QUARRY_KEY_CONTEXT: &str = "QuarryWindow";

pub fn encoding_from_label(index: usize) -> Option<Encoding> {
    match index {
        0 => None,
        1 => Some(Encoding::Utf8),
        2 => Some(Encoding::Utf16Le),
        3 => Some(Encoding::Utf16Be),
        4 => Some(Encoding::Windows1252),
        5 => Some(Encoding::Latin1),
        _ => None,
    }
}

pub fn encoding_index(encoding: Option<Encoding>) -> usize {
    match encoding {
        None => 0,
        Some(Encoding::Utf8) => 1,
        Some(Encoding::Utf16Le) => 2,
        Some(Encoding::Utf16Be) => 3,
        Some(Encoding::Windows1252) => 4,
        Some(Encoding::Latin1) => 5,
    }
}

pub fn encoding_label(encoding: Encoding) -> &'static str {
    encoding.label()
}

struct BaseKeyBindings(Vec<KeyBinding>);

impl Global for BaseKeyBindings {}

fn action_for_keymap(action: KeymapAction) -> Box<dyn Action> {
    match action {
        KeymapAction::NewWindow => Box::new(NewWindow),
        KeymapAction::OpenFile => Box::new(OpenFile),
        KeymapAction::OpenSection => Box::new(OpenSection),
        KeymapAction::CloseTab => Box::new(CloseTab),
        KeymapAction::CloseWindow => Box::new(CloseWindow),
        KeymapAction::SaveFile => Box::new(SaveFile),
        KeymapAction::SaveAsFile => Box::new(SaveAsFile),
        KeymapAction::ReloadFromDisk => Box::new(ReloadFromDisk),
        KeymapAction::Find => Box::new(FindText),
        KeymapAction::ToggleQueryBar => Box::new(ToggleQueryBar),
        KeymapAction::ToggleCellInspector => Box::new(ToggleCellInspector),
        KeymapAction::FindNext => Box::new(FindNext),
        KeymapAction::FindPrevious => Box::new(FindPrevious),
        KeymapAction::Replace => Box::new(ReplaceText),
        KeymapAction::OpenCommandPalette => Box::new(OpenCommandPalette),
        KeymapAction::GoToRowOrColumn => Box::new(GoToRowOrColumn),
        KeymapAction::EditCell => Box::new(EditCell),
        KeymapAction::OpenContextMenu => Box::new(OpenContextMenu),
        KeymapAction::Undo => Box::new(UndoEdit),
        KeymapAction::Redo => Box::new(RedoEdit),
        KeymapAction::Copy => Box::new(CopySelection),
        KeymapAction::ToggleBookmark => Box::new(ToggleBookmark),
        KeymapAction::NextBookmark => Box::new(NextBookmark),
        KeymapAction::PreviousBookmark => Box::new(PreviousBookmark),
        KeymapAction::ToggleWordWrap => Box::new(ToggleWordWrap),
        KeymapAction::ToggleLiveWatch => Box::new(ToggleLiveWatch),
        KeymapAction::ToggleFocusMode => Box::new(ToggleFocusMode),
        KeymapAction::NextTab => Box::new(NextTab),
        KeymapAction::PreviousTab => Box::new(PreviousTab),
        KeymapAction::OpenKeybindings => Box::new(OpenKeybindings),
    }
}

/// Replaces Quarry's active GPUI keybindings with `keymap` while preserving all base
/// `gpui-component` bindings captured on initial startup and keeping `QuitApp` fixed.
///
/// Validates every replacement binding before clearing the live keymap so a parse error can never
/// leave Quarry with partial or empty bindings.
pub fn apply_keymap_bindings(keymap: &ResolvedKeymap, cx: &mut App) -> Result<(), String> {
    let mut quarry_bindings = Vec::with_capacity(keymap.entries.len() + 2);
    #[cfg(target_os = "macos")]
    quarry_bindings.push(KeyBinding::new("cmd-q", QuitApp, None));
    #[cfg(not(target_os = "macos"))]
    quarry_bindings.push(KeyBinding::new("ctrl-q", QuitApp, None));

    let window_ctx: Rc<KeyBindingContextPredicate> =
        KeyBindingContextPredicate::parse(QUARRY_KEY_CONTEXT)
            .expect("valid QuarryWindow key context")
            .into();
    let grid_no_input_ctx: Rc<KeyBindingContextPredicate> =
        KeyBindingContextPredicate::parse("QuarryWindow && !Input")
            .expect("valid QuarryWindow && !Input key context")
            .into();

    for entry in &keymap.entries {
        let context = match entry.action.context() {
            quarry_workbench::KeymapContext::Global => None,
            quarry_workbench::KeymapContext::Window => Some(Rc::clone(&window_ctx)),
            quarry_workbench::KeymapContext::GridNoInput => Some(Rc::clone(&grid_no_input_ctx)),
        };
        for chord in &entry.chords {
            let stroke = chord.to_gpui_string();
            let binding = KeyBinding::load(
                &stroke,
                action_for_keymap(entry.action),
                context.clone(),
                false,
                None,
                cx,
            )
            .map_err(|err| {
                format!(
                    "Could not bind `{stroke}` to `{}`: {err}",
                    entry.action.id()
                )
            })?;
            quarry_bindings.push(binding);
        }
    }

    let base_bindings = if let Some(saved) = cx.try_global::<BaseKeyBindings>() {
        saved.0.clone()
    } else {
        let captured: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().cloned().collect();
        cx.set_global(BaseKeyBindings(captured.clone()));
        captured
    };

    cx.clear_key_bindings();
    cx.bind_keys(base_bindings);
    cx.bind_keys(quarry_bindings);
    Ok(())
}

#[cfg(test)]
pub fn bind_shortcuts(cx: &mut App) {
    let defaults = ResolvedKeymap::defaults_at(None, cfg!(target_os = "macos"));
    apply_keymap_bindings(&defaults, cx).expect("built-in default keymap must bind");
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMenuSelection {
    #[default]
    System,
    Light,
    Dark,
    Omarchy,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuCheckState {
    pub focus_mode: bool,
    pub live_watch: bool,
    pub semantic_tinting: bool,
    pub show_all_whitespace: bool,
    pub word_wrap: bool,
    pub vim_motions: bool,
    pub theme: ThemeMenuSelection,
    pub keymap_generation: u64,
}

pub fn build_app_menus_with_state(state: MenuCheckState) -> Vec<Menu> {
    vec![
        Menu {
            name: "Quarry".into(),
            disabled: false,
            items: vec![
                MenuItem::action("About Quarry", AboutQuarry),
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::action("Update Settings…", UpdateSettings),
                MenuItem::separator(),
                MenuItem::action("New Window", NewWindow),
                MenuItem::separator(),
                MenuItem::action("Quit Quarry", QuitApp),
            ],
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Open…", OpenFile),
                MenuItem::action("Open Section…", OpenSection),
                MenuItem::submenu(Menu {
                    name: "Open with Encoding".into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action("UTF-8…", OpenUtf8),
                        MenuItem::action("UTF-16 LE…", OpenUtf16Le),
                        MenuItem::action("UTF-16 BE…", OpenUtf16Be),
                        MenuItem::action("Windows-1252…", OpenWindows1252),
                        MenuItem::action("ISO-8859-1…", OpenIso88591),
                    ],
                }),
                MenuItem::separator(),
                MenuItem::action("Split File…", SplitFile).disabled(state.live_watch),
                MenuItem::action("Combine Files…", CombineFiles),
                MenuItem::action("Join Files…", JoinFiles),
                MenuItem::action("Inspect File & Recovery…", InspectFile),
                MenuItem::separator(),
                MenuItem::action("Save", SaveFile).disabled(state.live_watch),
                MenuItem::action("Save As…", SaveAsFile).disabled(state.live_watch),
                MenuItem::action("Save As UTF-8…", SaveAsUtf8).disabled(state.live_watch),
                MenuItem::action("Export Filtered…", ExportFiltered).disabled(state.live_watch),
                MenuItem::action("Export to JSON…", ExportJson).disabled(state.live_watch),
                MenuItem::separator(),
                MenuItem::action("Reload from Disk", ReloadFromDisk).disabled(state.live_watch),
                MenuItem::action("Discard Changes", DiscardChanges).disabled(state.live_watch),
                MenuItem::separator(),
                MenuItem::action("Temporary Storage…", TemporaryStorage),
                MenuItem::separator(),
                MenuItem::action("Close Tab", CloseTab),
                MenuItem::action("Close Window", CloseWindow),
            ],
        },
        Menu {
            name: "Edit".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Undo", UndoEdit).disabled(state.live_watch),
                MenuItem::action("Redo", RedoEdit).disabled(state.live_watch),
                MenuItem::separator(),
                MenuItem::action("Copy Selection", CopySelection),
                MenuItem::submenu(Menu {
                    name: "Copy As".into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action("TSV", CopyAsTsv),
                        MenuItem::action("CSV", CopyAsCsv),
                        MenuItem::action("JSON", CopyAsJson),
                        MenuItem::action("SQL IN (…)", CopyAsSqlIn),
                        MenuItem::action("Markdown", CopyAsMarkdown),
                    ],
                }),
                MenuItem::action("Edit Selected Cell…", EditCell).disabled(state.live_watch),
                MenuItem::action("Rename Selected Column Header…", RenameHeader)
                    .disabled(state.live_watch),
                MenuItem::separator(),
                MenuItem::action("Find…", FindText).disabled(state.live_watch),
                MenuItem::action("Find Next", FindNext).disabled(state.live_watch),
                MenuItem::action("Find Previous", FindPrevious).disabled(state.live_watch),
                MenuItem::action("Replace…", ReplaceText).disabled(state.live_watch),
                MenuItem::action("Go to Row / Column…", GoToRowOrColumn),
                MenuItem::separator(),
                MenuItem::action("Toggle Bookmark", ToggleBookmark),
                MenuItem::action("Next Bookmark", NextBookmark),
                MenuItem::action("Previous Bookmark", PreviousBookmark),
                MenuItem::action("Clear Bookmarks", ClearBookmarks),
            ],
        },
        Menu {
            name: "Data".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Sort Rows…", SortRows).disabled(state.live_watch),
                MenuItem::action("Find & Remove Duplicates…", FindDuplicates)
                    .disabled(state.live_watch),
                MenuItem::action("Clean Selected Columns…", CleanupColumns)
                    .disabled(state.live_watch),
                MenuItem::separator(),
                MenuItem::action("Insert Rows…", InsertRows).disabled(state.live_watch),
                MenuItem::action("Insert Columns…", InsertColumns).disabled(state.live_watch),
                MenuItem::action("Delete Selected Rows", DeleteSelectedRows)
                    .disabled(state.live_watch),
                MenuItem::action("Delete Selected Columns", DeleteSelectedColumns)
                    .disabled(state.live_watch),
                MenuItem::separator(),
                MenuItem::action("Move Selected Columns…", MoveColumns).disabled(state.live_watch),
                MenuItem::action("Split Selected Column…", SplitColumn).disabled(state.live_watch),
                MenuItem::action("Combine Selected Columns…", CombineColumns)
                    .disabled(state.live_watch),
                MenuItem::separator(),
                MenuItem::action("Pause / Resume Indexing", PauseResumeIndexing),
                MenuItem::action("Verify Section Boundary", VerifySectionBoundary),
                MenuItem::action("Live Watch", ToggleLiveWatch),
            ],
        },
        Menu {
            name: "View".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Command Palette…", OpenCommandPalette),
                MenuItem::separator(),
                MenuItem::action("Focus Mode", ToggleFocusMode).checked(state.focus_mode),
                MenuItem::action("Semantic Value Tinting", ToggleSemanticTinting)
                    .checked(state.semantic_tinting),
                MenuItem::action("Show All Whitespace", ShowAllWhitespace)
                    .checked(state.show_all_whitespace),
                MenuItem::action("Word Wrap", ToggleWordWrap).checked(state.word_wrap),
                MenuItem::action("Vim Motions", ToggleVimMotions).checked(state.vim_motions),
                MenuItem::separator(),
                MenuItem::action("Pin Selected Column Left", PinSelectedColumn),
                MenuItem::action("Unpin Selected Column", UnpinSelectedColumn),
                MenuItem::action("Unpin All Columns", UnpinAllColumns),
                MenuItem::separator(),
                MenuItem::submenu(Menu {
                    name: "Theme".into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action("System", ThemeSystem)
                            .checked(state.theme == ThemeMenuSelection::System),
                        MenuItem::action("Light", ThemeLight)
                            .checked(state.theme == ThemeMenuSelection::Light),
                        MenuItem::action("Dark", ThemeDark)
                            .checked(state.theme == ThemeMenuSelection::Dark),
                        MenuItem::action("Omarchy", ThemeOmarchy)
                            .checked(state.theme == ThemeMenuSelection::Omarchy),
                        MenuItem::separator(),
                        MenuItem::action("Custom Themes…", ThemeCustom)
                            .checked(state.theme == ThemeMenuSelection::Custom),
                    ],
                }),
                MenuItem::action("Keybindings…", OpenKeybindings),
                MenuItem::separator(),
                MenuItem::action("Columns…", ToggleColumns),
                MenuItem::action("Filters…", ToggleFilters),
                MenuItem::action("Query Bar", ToggleQueryBar),
                MenuItem::action("Cell Inspector", ToggleCellInspector),
                MenuItem::action("Bookmarks…", ToggleBookmarks),
            ],
        },
        Menu {
            name: "Window".into(),
            disabled: false,
            items: vec![
                MenuItem::action("New Window", NewWindow),
                MenuItem::action("Move Tab to New Window", MoveTabToNewWindow),
                MenuItem::separator(),
                MenuItem::action("Next Tab", NextTab),
                MenuItem::action("Previous Tab", PreviousTab),
            ],
        },
    ]
}

pub fn install_menus(cx: &mut App) {
    sync_menus(MenuCheckState::default(), cx);
}

pub fn sync_menus(state: MenuCheckState, cx: &mut App) {
    cx.set_menus(build_app_menus_with_state(state));
    let owned = build_app_menus_with_state(state)
        .into_iter()
        .map(Menu::owned)
        .collect();
    gpui_kit::base::GlobalState::global_mut(cx).set_app_menus(owned);
}
