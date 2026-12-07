//! Local TOML custom keybinding loader, validator, conflict detector, and sample generator.
//!
//! Quarry reads optional user shortcut overrides from a single local file:
//! - Unix (macOS / Linux): `$XDG_CONFIG_HOME/quarry/keymap.toml` when `$XDG_CONFIG_HOME` is an
//!   absolute path, otherwise `~/.config/quarry/keymap.toml`.
//! - Windows: `%APPDATA%\quarry\keymap.toml` when `%APPDATA%` is an absolute path.
//!
//! File reads use strict directory-handle containment (`ContainedDir::open_directory` +
//! `open_regular_file`), reject symlinks/non-regular files and payloads larger than
//! [`MAX_KEYMAP_BYTES`] (64 KiB), reject unmodified printable keys, OS-reserved chords, and
//! duplicate chords across distinct active actions, and safely fall back to platform defaults with
//! an actionable diagnostic whenever `keymap.toml` is malformed or invalid.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::CommandId;

/// Maximum accepted size for a local `keymap.toml` file (64 KiB).
pub const MAX_KEYMAP_BYTES: u64 = 64 * 1024;

/// Maximum number of chords allowed for a single action entry.
pub const MAX_CHORDS_PER_ACTION: usize = 4;

/// Key dispatch scope matching GPUI context predicates in `apps/quarry-gpui`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeymapContext {
    /// Active anywhere in the application (`None`).
    Global,
    /// Active whenever a Quarry window has focus (`"QuarryWindow"`).
    Window,
    /// Active when a Quarry window has focus and no text input owns keyboard focus
    /// (`"QuarryWindow && !Input"`).
    GridNoInput,
}

impl KeymapContext {
    pub const fn gpui_context(self) -> Option<&'static str> {
        match self {
            Self::Global => None,
            Self::Window => Some("QuarryWindow"),
            Self::GridNoInput => Some("QuarryWindow && !Input"),
        }
    }
}

/// Canonical modifier bitset for a single keystroke chord.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyModifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub platform: bool,
}

impl KeyModifiers {
    pub const fn has_primary_or_alt(self) -> bool {
        self.control || self.alt || self.platform
    }
}

/// Normalized, validated single-keystroke chord (e.g. `cmd-shift-p`, `ctrl-k`, `f11`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyChord {
    pub modifiers: KeyModifiers,
    pub key: String,
}

impl KeyChord {
    /// Parses a keystroke specification such as `"primary-p"`, `"cmd-shift-k"`, `"alt-z"`,
    /// `"ctrl-shift-enter"`, `"cmd--"`, or `"f11"`.
    ///
    /// Resolves `primary` / `secondary` to `cmd` on macOS (`is_macos == true`) and `ctrl`
    /// elsewhere, rejects unknown tokens, duplicate modifiers, unmodified non-function keys, and
    /// OS-reserved shortcuts.
    pub fn parse(raw: &str, is_macos: bool) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("empty shortcut chord".into());
        }
        if trimmed.chars().any(char::is_whitespace) {
            return Err(format!(
                "shortcut `{trimmed}` must be a single chord without whitespace"
            ));
        }

        // Split hyphen-separated tokens while preserving a trailing `-` as the minus key
        // (e.g. `cmd--` -> modifiers `["cmd"]`, key `"-"`).
        let (prefix, key_token) = if let Some(before_double) = trimmed.strip_suffix("--") {
            (before_double, "-")
        } else if trimmed == "-" {
            ("", "-")
        } else if let Some((mods, key)) = trimmed.rsplit_once('-') {
            if key.is_empty() {
                return Err(format!(
                    "shortcut `{trimmed}` has a trailing `-` without a key"
                ));
            }
            (mods, key)
        } else {
            ("", trimmed)
        };

        let mut modifiers = KeyModifiers::default();
        if !prefix.is_empty() {
            for token in prefix.split('-') {
                if token.is_empty() {
                    return Err(format!("shortcut `{trimmed}` contains an empty modifier"));
                }
                let lower = token.to_ascii_lowercase();
                match lower.as_str() {
                    "primary" | "secondary" => {
                        if is_macos {
                            if modifiers.platform {
                                return Err(format!(
                                    "shortcut `{trimmed}` repeats the Command/Primary modifier"
                                ));
                            }
                            modifiers.platform = true;
                        } else {
                            if modifiers.control {
                                return Err(format!(
                                    "shortcut `{trimmed}` repeats the Ctrl/Primary modifier"
                                ));
                            }
                            modifiers.control = true;
                        }
                    }
                    "cmd" | "super" | "meta" | "win" => {
                        if modifiers.platform {
                            return Err(format!(
                                "shortcut `{trimmed}` repeats the Command/Super modifier"
                            ));
                        }
                        modifiers.platform = true;
                    }
                    "ctrl" | "control" => {
                        if modifiers.control {
                            return Err(format!("shortcut `{trimmed}` repeats the Ctrl modifier"));
                        }
                        modifiers.control = true;
                    }
                    "alt" | "opt" | "option" => {
                        if modifiers.alt {
                            return Err(format!(
                                "shortcut `{trimmed}` repeats the Alt/Option modifier"
                            ));
                        }
                        modifiers.alt = true;
                    }
                    "shift" => {
                        if modifiers.shift {
                            return Err(format!("shortcut `{trimmed}` repeats the Shift modifier"));
                        }
                        modifiers.shift = true;
                    }
                    _ => {
                        return Err(format!(
                            "unknown modifier `{token}` in shortcut `{trimmed}` (use primary, cmd, ctrl, alt, shift)"
                        ));
                    }
                }
            }
        }

        let key = normalize_key_token(key_token)
            .ok_or_else(|| format!("unsupported key `{key_token}` in shortcut `{trimmed}`"))?;

        if !is_function_key(&key) && !modifiers.has_primary_or_alt() {
            return Err(format!(
                "shortcut `{trimmed}` requires a primary/ctrl/alt/cmd modifier (only F1-F12 can be bound without one)"
            ));
        }

        let chord = Self { modifiers, key };
        if let Some(reason) = chord.os_reserved_reason(is_macos) {
            return Err(format!(
                "shortcut `{}` ({}) is reserved by {reason} and cannot be reassigned",
                chord.to_display_label(is_macos),
                chord.to_gpui_string(),
            ));
        }
        Ok(chord)
    }

    /// Returns the OS-reservation explanation if this chord cannot be safely rebound.
    pub fn os_reserved_reason(&self, is_macos: bool) -> Option<&'static str> {
        let m = self.modifiers;
        let k = self.key.as_str();
        if is_macos {
            if m.platform && !m.control && !m.alt && !m.shift && k == "q" {
                return Some("macOS / Quit Quarry");
            }
            if m.platform && !m.control && !m.alt && !m.shift && k == "h" {
                return Some("macOS (Hide Application)");
            }
            if m.platform && !m.control && m.alt && !m.shift && k == "h" {
                return Some("macOS (Hide Others)");
            }
            if m.platform && !m.control && !m.alt && !m.shift && k == "m" {
                return Some("macOS (Minimize Window)");
            }
            if m.platform && !m.control && !m.alt && k == "tab" {
                return Some("macOS (Application Switcher)");
            }
            if m.platform && !m.control && !m.alt && !m.shift && k == "space" {
                return Some("macOS (Spotlight)");
            }
            if !m.platform && m.control && !m.alt && !m.shift && k == "space" {
                return Some("macOS (Input Source)");
            }
            if m.platform && !m.control && m.alt && !m.shift && k == "escape" {
                return Some("macOS (Force Quit)");
            }
            if m.platform && m.control && !m.alt && !m.shift && k == "q" {
                return Some("macOS (Lock Screen)");
            }
            if m.platform && !m.control && !m.alt && k == "`" {
                return Some("macOS (Window Switcher)");
            }
            if m.platform && !m.alt && m.shift && matches!(k, "3" | "4" | "5") {
                return Some("macOS (Screenshots)");
            }
            None
        } else {
            if !m.platform && m.control && !m.alt && !m.shift && k == "q" {
                return Some("Quit Quarry");
            }
            if !m.platform && !m.control && m.alt && !m.shift && k == "f4" {
                return Some("the desktop window manager (Close Window)");
            }
            if !m.platform && !m.control && m.alt && k == "tab" {
                return Some("the desktop window manager (Window Switcher)");
            }
            if !m.platform && m.control && m.alt && !m.shift && matches!(k, "delete" | "backspace")
            {
                return Some("the operating system");
            }
            if m.platform && !m.control && !m.alt && matches!(k, "tab" | "space") {
                return Some("the desktop window manager");
            }
            None
        }
    }

    /// Returns an explanation when this chord is a standard focused text-input editing shortcut
    /// (`Copy`, `Cut`, `Paste`, `Select All`, `Undo`, `Redo`) that must not be shadowed by a
    /// `Global` or `Window`-scoped action while a text field is focused.
    pub fn input_reserved_reason(&self, is_macos: bool) -> Option<&'static str> {
        let m = self.modifiers;
        let primary_only = if is_macos {
            m.platform && !m.control && !m.alt && !m.shift
        } else {
            !m.platform && m.control && !m.alt && !m.shift
        };
        let primary_shift = if is_macos {
            m.platform && !m.control && !m.alt && m.shift
        } else {
            !m.platform && m.control && !m.alt && m.shift
        };
        match self.key.as_str() {
            "c" if primary_only => Some("Copy in text inputs"),
            "x" if primary_only => Some("Cut in text inputs"),
            "v" if primary_only => Some("Paste in text inputs"),
            "a" if primary_only => Some("Select All in text inputs"),
            "z" if primary_only => Some("Undo in text inputs"),
            "z" if primary_shift => Some("Redo in text inputs"),
            "y" if !is_macos && primary_only => Some("Redo in text inputs"),
            _ => None,
        }
    }

    /// Formats the chord in GPUI `Keystroke::parse_with_os` syntax (`[ctrl-][alt-][shift-][cmd-]key`).
    pub fn to_gpui_string(&self) -> String {
        let mut out = String::new();
        if self.modifiers.control {
            out.push_str("ctrl-");
        }
        if self.modifiers.alt {
            out.push_str("alt-");
        }
        if self.modifiers.shift {
            out.push_str("shift-");
        }
        if self.modifiers.platform {
            out.push_str("cmd-");
        }
        out.push_str(&self.key);
        out
    }

    /// Formats the chord for human display in menus, Command Palette, and the Keybindings dialog.
    pub fn to_display_label(&self, is_macos: bool) -> String {
        if is_macos {
            let mut out = String::new();
            if self.modifiers.control {
                out.push('⌃');
            }
            if self.modifiers.alt {
                out.push('⌥');
            }
            if self.modifiers.shift {
                out.push('⇧');
            }
            if self.modifiers.platform {
                out.push('⌘');
            }
            out.push_str(&display_key_label(&self.key, true));
            out
        } else {
            let mut parts: Vec<&str> = Vec::with_capacity(5);
            if self.modifiers.control {
                parts.push("Ctrl");
            }
            if self.modifiers.alt {
                parts.push("Alt");
            }
            if self.modifiers.shift {
                parts.push("Shift");
            }
            if self.modifiers.platform {
                parts.push("Super");
            }
            let key_label = display_key_label(&self.key, false);
            if parts.is_empty() {
                key_label
            } else {
                format!("{}+{}", parts.join("+"), key_label)
            }
        }
    }
}

fn is_function_key(key: &str) -> bool {
    matches!(
        key,
        "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12"
    )
}

fn normalize_key_token(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let normalized = match lower.as_str() {
        "return" => "enter",
        "esc" => "escape",
        "del" => "delete",
        "pgup" | "page_up" => "pageup",
        "pgdn" | "page_down" => "pagedown",
        other => other,
    };
    if normalized.len() == 1 {
        let ch = normalized.as_bytes()[0];
        if ch.is_ascii_lowercase()
            || ch.is_ascii_digit()
            || matches!(
                ch,
                b'[' | b']' | b'-' | b'=' | b',' | b'.' | b'/' | b';' | b'\'' | b'\\' | b'`'
            )
        {
            return Some(normalized.to_owned());
        }
        return None;
    }
    if is_function_key(normalized)
        || matches!(
            normalized,
            "enter"
                | "tab"
                | "space"
                | "backspace"
                | "delete"
                | "escape"
                | "up"
                | "down"
                | "left"
                | "right"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
        )
    {
        return Some(normalized.to_owned());
    }
    None
}

fn display_key_label(key: &str, is_macos: bool) -> String {
    match key {
        "enter" => if is_macos { "↩" } else { "Enter" }.to_owned(),
        "tab" => if is_macos { "⇥" } else { "Tab" }.to_owned(),
        "space" => "Space".to_owned(),
        "backspace" => if is_macos { "⌫" } else { "Backspace" }.to_owned(),
        "delete" => if is_macos { "⌦" } else { "Delete" }.to_owned(),
        "escape" => if is_macos { "⎋" } else { "Esc" }.to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" => "PgUp".to_owned(),
        "pagedown" => "PgDn".to_owned(),
        other if is_function_key(other) => other.to_ascii_uppercase(),
        other if other.len() == 1 && other.as_bytes()[0].is_ascii_lowercase() => {
            other.to_ascii_uppercase()
        }
        other => other.to_owned(),
    }
}

/// Customizable desktop shortcut actions backed by `apps/quarry-gpui` actions and menus.
///
/// `QuitApp` (`Cmd+Q` / `Ctrl+Q`) is intentionally fixed and excluded from customization so the
/// user can always exit Quarry cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeymapAction {
    NewWindow,
    OpenFile,
    OpenSection,
    CloseTab,
    CloseWindow,
    SaveFile,
    SaveAsFile,
    ReloadFromDisk,
    Find,
    ToggleQueryBar,
    ToggleCellInspector,
    FindNext,
    FindPrevious,
    Replace,
    OpenCommandPalette,
    GoToRowOrColumn,
    EditCell,
    OpenContextMenu,
    Undo,
    Redo,
    Copy,
    ToggleBookmark,
    NextBookmark,
    PreviousBookmark,
    ToggleWordWrap,
    ToggleLiveWatch,
    ToggleFocusMode,
    NextTab,
    PreviousTab,
    OpenKeybindings,
}

impl KeymapAction {
    /// Complete ordered list of customizable actions rendered in the Keybindings dialog.
    pub const ALL: &'static [Self] = &[
        Self::OpenCommandPalette,
        Self::GoToRowOrColumn,
        Self::Find,
        Self::FindNext,
        Self::FindPrevious,
        Self::Replace,
        Self::ToggleQueryBar,
        Self::ToggleCellInspector,
        Self::ToggleFocusMode,
        Self::ToggleWordWrap,
        Self::ToggleLiveWatch,
        Self::OpenKeybindings,
        Self::ToggleBookmark,
        Self::NextBookmark,
        Self::PreviousBookmark,
        Self::EditCell,
        Self::OpenContextMenu,
        Self::Undo,
        Self::Redo,
        Self::Copy,
        Self::NewWindow,
        Self::OpenFile,
        Self::OpenSection,
        Self::SaveFile,
        Self::SaveAsFile,
        Self::ReloadFromDisk,
        Self::CloseTab,
        Self::CloseWindow,
        Self::NextTab,
        Self::PreviousTab,
    ];

    /// Stable TOML key under `[bindings]`.
    pub const fn id(self) -> &'static str {
        match self {
            Self::NewWindow => "new_window",
            Self::OpenFile => "open_file",
            Self::OpenSection => "open_section",
            Self::CloseTab => "close_tab",
            Self::CloseWindow => "close_window",
            Self::SaveFile => "save_file",
            Self::SaveAsFile => "save_as_file",
            Self::ReloadFromDisk => "reload_from_disk",
            Self::Find => "find",
            Self::ToggleQueryBar => "toggle_query_bar",
            Self::ToggleCellInspector => "toggle_cell_inspector",
            Self::FindNext => "find_next",
            Self::FindPrevious => "find_previous",
            Self::Replace => "replace",
            Self::OpenCommandPalette => "command_palette",
            Self::GoToRowOrColumn => "go_to_row_or_column",
            Self::EditCell => "edit_cell",
            Self::OpenContextMenu => "open_context_menu",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Copy => "copy",
            Self::ToggleBookmark => "toggle_bookmark",
            Self::NextBookmark => "next_bookmark",
            Self::PreviousBookmark => "previous_bookmark",
            Self::ToggleWordWrap => "toggle_word_wrap",
            Self::ToggleLiveWatch => "toggle_live_watch",
            Self::ToggleFocusMode => "toggle_focus_mode",
            Self::NextTab => "next_tab",
            Self::PreviousTab => "previous_tab",
            Self::OpenKeybindings => "open_keybindings",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|action| action.id() == id)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::NewWindow => "New Window",
            Self::OpenFile => "Open…",
            Self::OpenSection => "Open Section…",
            Self::CloseTab => "Close Tab",
            Self::CloseWindow => "Close Window",
            Self::SaveFile => "Save",
            Self::SaveAsFile => "Save As…",
            Self::ReloadFromDisk => "Reload from Disk",
            Self::Find => "Find…",
            Self::ToggleQueryBar => "Toggle Filter Query Bar",
            Self::ToggleCellInspector => "Toggle Cell Inspector",
            Self::FindNext => "Find Next",
            Self::FindPrevious => "Find Previous",
            Self::Replace => "Find and Replace…",
            Self::OpenCommandPalette => "Command Palette…",
            Self::GoToRowOrColumn => "Go to Row / Column…",
            Self::EditCell => "Edit Selected Cell…",
            Self::OpenContextMenu => "Open Cell Context Menu",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::Copy => "Copy Selection",
            Self::ToggleBookmark => "Toggle Bookmark",
            Self::NextBookmark => "Next Bookmark",
            Self::PreviousBookmark => "Previous Bookmark",
            Self::ToggleWordWrap => "Toggle Word Wrap",
            Self::ToggleLiveWatch => "Toggle Live Watch",
            Self::ToggleFocusMode => "Toggle Focus Mode",
            Self::NextTab => "Next Tab",
            Self::PreviousTab => "Previous Tab",
            Self::OpenKeybindings => "Customize Keybindings…",
        }
    }

    pub const fn category(self) -> &'static str {
        match self {
            Self::NewWindow
            | Self::OpenFile
            | Self::OpenSection
            | Self::CloseTab
            | Self::CloseWindow
            | Self::SaveFile
            | Self::SaveAsFile
            | Self::ReloadFromDisk => "File",
            Self::Find
            | Self::ToggleQueryBar
            | Self::FindNext
            | Self::FindPrevious
            | Self::GoToRowOrColumn
            | Self::ToggleBookmark
            | Self::NextBookmark
            | Self::PreviousBookmark => "Navigate",
            Self::Replace
            | Self::EditCell
            | Self::OpenContextMenu
            | Self::Undo
            | Self::Redo
            | Self::Copy => "Edit",
            Self::ToggleLiveWatch => "Data",
            Self::OpenCommandPalette
            | Self::ToggleCellInspector
            | Self::ToggleWordWrap
            | Self::ToggleFocusMode
            | Self::OpenKeybindings => "View",
            Self::NextTab | Self::PreviousTab => "Window",
        }
    }

    pub const fn context(self) -> KeymapContext {
        match self {
            Self::NewWindow
            | Self::OpenFile
            | Self::OpenSection
            | Self::CloseTab
            | Self::CloseWindow
            | Self::SaveFile
            | Self::SaveAsFile => KeymapContext::Global,
            Self::ReloadFromDisk
            | Self::Find
            | Self::ToggleQueryBar
            | Self::ToggleCellInspector
            | Self::FindNext
            | Self::FindPrevious
            | Self::Replace
            | Self::OpenCommandPalette
            | Self::GoToRowOrColumn
            | Self::EditCell
            | Self::OpenContextMenu
            | Self::ToggleFocusMode
            | Self::NextTab
            | Self::PreviousTab
            | Self::OpenKeybindings => KeymapContext::Window,
            Self::Undo
            | Self::Redo
            | Self::Copy
            | Self::ToggleBookmark
            | Self::NextBookmark
            | Self::PreviousBookmark
            | Self::ToggleWordWrap
            | Self::ToggleLiveWatch => KeymapContext::GridNoInput,
        }
    }

    pub const fn command_id(self) -> Option<CommandId> {
        match self {
            Self::NewWindow => Some(CommandId::NewWindow),
            Self::OpenFile => Some(CommandId::Open),
            Self::OpenSection => Some(CommandId::OpenSection),
            Self::CloseTab => Some(CommandId::CloseTab),
            Self::CloseWindow => Some(CommandId::CloseWindow),
            Self::SaveFile => Some(CommandId::Save),
            Self::SaveAsFile => Some(CommandId::SaveAs),
            Self::ReloadFromDisk => Some(CommandId::ReloadFromDisk),
            Self::Find => Some(CommandId::Find),
            Self::ToggleQueryBar => Some(CommandId::ToggleQueryBar),
            Self::ToggleCellInspector => Some(CommandId::ToggleCellInspector),
            Self::FindNext => Some(CommandId::FindNext),
            Self::FindPrevious => Some(CommandId::FindPrevious),
            Self::Replace => Some(CommandId::Replace),
            Self::OpenCommandPalette => Some(CommandId::OpenCommandPalette),
            Self::GoToRowOrColumn => Some(CommandId::GoToRowOrColumn),
            Self::EditCell => Some(CommandId::EditCell),
            Self::OpenContextMenu => None,
            Self::Undo => Some(CommandId::Undo),
            Self::Redo => Some(CommandId::Redo),
            Self::Copy => Some(CommandId::Copy),
            Self::ToggleBookmark => Some(CommandId::ToggleBookmark),
            Self::NextBookmark => Some(CommandId::NextBookmark),
            Self::PreviousBookmark => Some(CommandId::PreviousBookmark),
            Self::ToggleWordWrap => Some(CommandId::ToggleWordWrap),
            Self::ToggleLiveWatch => Some(CommandId::ToggleLiveWatch),
            Self::ToggleFocusMode => Some(CommandId::ToggleFocusMode),
            Self::NextTab => Some(CommandId::NextTab),
            Self::PreviousTab => Some(CommandId::PreviousTab),
            Self::OpenKeybindings => Some(CommandId::Keybindings),
        }
    }

    /// Platform default shortcut chord strings before user overrides.
    pub const fn default_chord_specs(self, is_macos: bool) -> &'static [&'static str] {
        match (self, is_macos) {
            (Self::NewWindow, true) => &["cmd-n"],
            (Self::NewWindow, false) => &["ctrl-n"],
            (Self::OpenFile, true) => &["cmd-o"],
            (Self::OpenFile, false) => &["ctrl-o"],
            (Self::OpenSection, true) => &["cmd-shift-o"],
            (Self::OpenSection, false) => &["ctrl-shift-o"],
            (Self::CloseTab, true) => &["cmd-w"],
            (Self::CloseTab, false) => &["ctrl-w"],
            (Self::CloseWindow, true) => &["cmd-shift-w"],
            (Self::CloseWindow, false) => &["ctrl-shift-w"],
            (Self::SaveFile, true) => &["cmd-s"],
            (Self::SaveFile, false) => &["ctrl-s"],
            (Self::SaveAsFile, true) => &["cmd-shift-s"],
            (Self::SaveAsFile, false) => &["ctrl-shift-s"],
            (Self::ReloadFromDisk, true) => &["cmd-r"],
            (Self::ReloadFromDisk, false) => &["ctrl-r"],
            (Self::Find, true) => &["cmd-f"],
            (Self::Find, false) => &["ctrl-f"],
            (Self::ToggleQueryBar, true) => &["cmd-shift-f"],
            (Self::ToggleQueryBar, false) => &["ctrl-shift-f"],
            (Self::ToggleCellInspector, true) => &["cmd-i"],
            (Self::ToggleCellInspector, false) => &["ctrl-i"],
            (Self::FindNext, true) => &["cmd-g"],
            (Self::FindNext, false) => &["ctrl-g"],
            (Self::FindPrevious, true) => &["cmd-shift-g"],
            (Self::FindPrevious, false) => &["ctrl-shift-g"],
            (Self::Replace, true) => &["cmd-alt-f"],
            (Self::Replace, false) => &["ctrl-h"],
            (Self::OpenCommandPalette, true) => &["cmd-k"],
            (Self::OpenCommandPalette, false) => &["ctrl-k"],
            (Self::GoToRowOrColumn, true) => &["cmd-l"],
            (Self::GoToRowOrColumn, false) => &["ctrl-l"],
            (Self::EditCell, _) => &["f2"],
            (Self::OpenContextMenu, _) => &["shift-f10"],
            (Self::Undo, true) => &["cmd-z"],
            (Self::Undo, false) => &["ctrl-z"],
            (Self::Redo, true) => &["cmd-shift-z"],
            (Self::Redo, false) => &["ctrl-shift-z"],
            (Self::Copy, true) => &["cmd-c"],
            (Self::Copy, false) => &["ctrl-c"],
            (Self::ToggleBookmark, true) => &["cmd-b"],
            (Self::ToggleBookmark, false) => &["ctrl-b"],
            (Self::NextBookmark, true) => &["cmd-]"],
            (Self::NextBookmark, false) => &["ctrl-]"],
            (Self::PreviousBookmark, true) => &["cmd-["],
            (Self::PreviousBookmark, false) => &["ctrl-["],
            (Self::ToggleWordWrap, _) => &["alt-z"],
            (Self::ToggleLiveWatch, true) => &["cmd-shift-l"],
            (Self::ToggleLiveWatch, false) => &["ctrl-shift-l"],
            (Self::ToggleFocusMode, true) => &["cmd-shift-enter", "f11"],
            (Self::ToggleFocusMode, false) => &["ctrl-shift-enter", "f11"],
            (Self::NextTab, true) => &["cmd-shift-]"],
            (Self::NextTab, false) => &["ctrl-tab"],
            (Self::PreviousTab, true) => &["cmd-shift-["],
            (Self::PreviousTab, false) => &["ctrl-shift-tab"],
            (Self::OpenKeybindings, _) => &[],
        }
    }

    pub fn default_chords(self, is_macos: bool) -> Vec<KeyChord> {
        self.default_chord_specs(is_macos)
            .iter()
            .map(|spec| {
                KeyChord::parse(spec, is_macos)
                    .expect("built-in default shortcut must be valid and non-reserved")
            })
            .collect()
    }
}

/// Resolved binding state for one customizable action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeymapEntry {
    pub action: KeymapAction,
    pub chords: Vec<KeyChord>,
    pub default_chords: Vec<KeyChord>,
    pub overridden: bool,
}

impl KeymapEntry {
    pub fn is_unbound(&self) -> bool {
        self.chords.is_empty()
    }

    pub fn active_display(&self, is_macos: bool) -> Option<String> {
        format_chord_list(&self.chords, is_macos)
    }

    pub fn default_display(&self, is_macos: bool) -> Option<String> {
        format_chord_list(&self.default_chords, is_macos)
    }
}

fn format_chord_list(chords: &[KeyChord], is_macos: bool) -> Option<String> {
    if chords.is_empty() {
        return None;
    }
    Some(
        chords
            .iter()
            .map(|c| c.to_display_label(is_macos))
            .collect::<Vec<_>>()
            .join(" / "),
    )
}

/// Fully validated desktop keymap ready for GPUI binding and menu/palette display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedKeymap {
    pub entries: Vec<KeymapEntry>,
    pub override_count: usize,
    pub source_label: String,
    pub warning: Option<String>,
    pub using_fallback: bool,
    pub path: Option<PathBuf>,
}

impl ResolvedKeymap {
    /// Returns clean platform default keybindings with no warning.
    pub fn defaults(is_macos: bool) -> Self {
        Self::defaults_at(default_keymap_path(), is_macos)
    }

    /// Returns clean platform default keybindings associated with `path`.
    pub fn defaults_at(path: Option<PathBuf>, is_macos: bool) -> Self {
        let entries = KeymapAction::ALL
            .iter()
            .copied()
            .map(|action| {
                let default_chords = action.default_chords(is_macos);
                KeymapEntry {
                    action,
                    chords: default_chords.clone(),
                    default_chords,
                    overridden: false,
                }
            })
            .collect();
        Self {
            entries,
            override_count: 0,
            source_label: "Defaults".to_owned(),
            warning: None,
            using_fallback: false,
            path,
        }
    }

    /// Returns default keybindings marked as a safe fallback with an actionable warning.
    pub fn fallback(path: Option<PathBuf>, warning: String, is_macos: bool) -> Self {
        let mut resolved = Self::defaults_at(path, is_macos);
        resolved.source_label = "Defaults (keymap fallback)".to_owned();
        resolved.warning = Some(warning);
        resolved.using_fallback = true;
        resolved
    }

    /// Looks up the active display shortcut for a Command Palette [`CommandId`].
    ///
    /// Returns `Some(Some(label))` when `command` is customizable and bound,
    /// `Some(None)` when `command` is customizable and explicitly unbound, and
    /// `None` when `command` is not part of the customizable keymap catalog.
    pub fn display_shortcut_for_command(
        &self,
        command: CommandId,
        is_macos: bool,
    ) -> Option<Option<String>> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.action.command_id() == Some(command))?;
        let mut label = entry.active_display(is_macos);
        // Preserve the grid `/` quick-filter hint alongside the Query Bar shortcut when bound.
        if command == CommandId::ToggleQueryBar
            && let Some(ref mut text) = label
        {
            text.push_str(" /");
        }
        Some(label)
    }

    /// Returns the active entry for `action`.
    pub fn entry(&self, action: KeymapAction) -> Option<&KeymapEntry> {
        self.entries.iter().find(|entry| entry.action == action)
    }
}

/// Returns the default local `keymap.toml` path for the current user:
/// `$XDG_CONFIG_HOME/quarry/keymap.toml` (when absolute) or `~/.config/quarry/keymap.toml` on
/// Unix, and `%APPDATA%\quarry\keymap.toml` (when absolute) on Windows.
pub fn default_keymap_path() -> Option<PathBuf> {
    crate::config_paths::keymap_file()
}

/// Returns `<home>/.config/quarry/keymap.toml` when `home` is absolute.
pub fn keymap_path_for_home(home: &Path) -> Option<PathBuf> {
    crate::config_paths::keymap_file_in(
        &crate::config_paths::ConfigRoots {
            config_home: None,
            home: Some(home.to_path_buf()),
            appdata: None,
        },
        crate::config_paths::ConfigOs::Unix,
    )
}

/// Returns a commented, ready-to-edit starter `keymap.toml` file.
pub fn sample_keymap_toml() -> &'static str {
    concat!(
        "# Quarry custom keybindings\n",
        "#\n",
        "# Edit entries under [bindings] and click Reload in View -> Keybindings...\n",
        "# (or restart Quarry). Invalid or conflicting files safely fall back to\n",
        "# defaults with a warning.\n",
        "#\n",
        "# Modifiers: primary (Cmd on macOS, Ctrl on Linux/Windows), cmd, ctrl, alt, shift.\n",
        "# Use \"\" or [] to unbind an action, or [\"chord-1\", \"chord-2\"] for multiple chords.\n",
        "# OS-reserved shortcuts (Cmd+Q / Ctrl+Q, Cmd+H, Cmd+Tab, Alt+F4, Alt+Tab, etc.)\n",
        "# and unmodified printable keys are rejected.\n",
        "\n",
        "[bindings]\n",
        "# command_palette = \"primary-p\"\n",
        "# toggle_word_wrap = \"alt-w\"\n",
        "# toggle_focus_mode = [\"primary-shift-enter\", \"f11\"]\n",
        "# open_keybindings = \"primary-alt-k\"\n",
        "# go_to_row_or_column = \"\"\n",
    )
}

fn is_prohibited_toml_doc_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{0000}'..='\u{0008}' | '\u{000B}' | '\u{000C}' | '\u{000E}'..='\u{001F}' | '\u{007F}'
    )
}

fn is_prohibited_toml_raw_char(ch: char) -> bool {
    matches!(ch, '\u{0000}'..='\u{0008}' | '\u{000A}'..='\u{001F}' | '\u{007F}')
}

fn is_toml_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}

fn trim_toml_ws(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t'))
}

fn validate_toml_document_chars(content: &str) -> Result<(), String> {
    let bytes = content.as_bytes();
    let mut line_no = 1usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = content[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if ch == '\r' {
            if bytes.get(i + 1) != Some(&b'\n') {
                return Err(format!(
                    "keymap.toml line {line_no}: bare carriage return (`\\r`) is not valid TOML."
                ));
            }
            i += 1;
            continue;
        }
        if ch == '\n' {
            line_no += 1;
            i += 1;
            continue;
        }
        if is_prohibited_toml_doc_char(ch) {
            return Err(format!(
                "keymap.toml line {line_no}: prohibited control character `U+{:04X}` is not allowed in TOML.",
                ch as u32
            ));
        }
        i += ch_len;
    }
    Ok(())
}

struct TomlCursor<'a> {
    src: &'a str,
    pos: usize,
    line: usize,
}

impl<'a> TomlCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            line: 1,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek_byte(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn skip_horizontal_ws(&mut self) {
        while let Some(b) = self.peek_byte() {
            if is_toml_ws(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_comment(&mut self) {
        if self.peek_byte() == Some(b'#') {
            while let Some(b) = self.peek_byte() {
                if b == b'\n' || b == b'\r' {
                    break;
                }
                self.pos += 1;
            }
        }
    }

    fn consume_newline(&mut self) -> bool {
        match self.peek_byte() {
            Some(b'\n') => {
                self.pos += 1;
                self.line += 1;
                true
            }
            Some(b'\r') if self.src.as_bytes().get(self.pos + 1) == Some(&b'\n') => {
                self.pos += 2;
                self.line += 1;
                true
            }
            _ => false,
        }
    }

    fn skip_ws_comments_and_newlines(&mut self) {
        loop {
            self.skip_horizontal_ws();
            self.skip_comment();
            if !self.consume_newline() {
                break;
            }
        }
    }

    fn expect_end_of_line_or_eof(&mut self) -> Result<(), String> {
        self.skip_horizontal_ws();
        self.skip_comment();
        if self.peek_byte().is_none() || self.consume_newline() {
            Ok(())
        } else {
            Err("unexpected trailing tokens after value.".into())
        }
    }

    fn parse_quoted_string(&mut self) -> Result<String, String> {
        let before = self.rest();
        let (decoded, after) = parse_quoted_toml_string_prefix(before)?;
        let consumed = before.len() - after.len();
        self.pos += consumed;
        Ok(decoded)
    }

    fn parse_keymap_value(&mut self) -> Result<Vec<String>, String> {
        self.skip_horizontal_ws();
        match self.peek_byte() {
            None | Some(b'\n') | Some(b'\r') | Some(b'#') => Err("missing value.".into()),
            Some(b'[') => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws_comments_and_newlines();
                    if self.peek_byte() == Some(b']') {
                        self.pos += 1;
                        self.expect_end_of_line_or_eof()?;
                        return Ok(items);
                    }
                    if self.peek_byte().is_none() {
                        return Err("unclosed shortcut array `[`.".into());
                    }
                    let value = self.parse_quoted_string()?;
                    if trim_toml_ws(&value).is_empty() {
                        return Err(
                            "empty string is not allowed inside a shortcut array (use `[]` or `\"\"` to unbind)."
                                .into(),
                        );
                    }
                    items.push(value);
                    self.skip_ws_comments_and_newlines();
                    match self.peek_byte() {
                        Some(b',') => {
                            self.pos += 1;
                        }
                        Some(b']') => {
                            self.pos += 1;
                            self.expect_end_of_line_or_eof()?;
                            return Ok(items);
                        }
                        _ => return Err("expected `,` or `]` in shortcut array.".into()),
                    }
                }
            }
            Some(_) => {
                let value = self.parse_quoted_string()?;
                self.expect_end_of_line_or_eof()?;
                if trim_toml_ws(&value).is_empty() {
                    Ok(Vec::new())
                } else {
                    Ok(vec![value])
                }
            }
        }
    }
}

fn parse_toml_unicode_escape(
    chars: &mut std::str::Chars<'_>,
    hex_digits: usize,
) -> Result<char, String> {
    let mut hex = String::with_capacity(hex_digits);
    for _ in 0..hex_digits {
        let Some(ch) = chars.next() else {
            return Err("incomplete unicode escape sequence.".into());
        };
        if !ch.is_ascii_hexdigit() {
            return Err(format!("invalid hex digit `{ch}` in unicode escape."));
        }
        hex.push(ch);
    }
    let code = u32::from_str_radix(&hex, 16)
        .map_err(|_| "invalid unicode escape scalar value.".to_owned())?;
    char::from_u32(code)
        .ok_or_else(|| format!("unicode escape `U+{code:04X}` is not a valid scalar value."))
}

/// Parses one quoted TOML string at the start of `input`, returning `(decoded, remainder)`.
fn parse_quoted_toml_string_prefix(input: &str) -> Result<(String, &str), String> {
    if let Some(rest) = input.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('b') => out.push('\u{0008}'),
                    Some('f') => out.push('\u{000C}'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('u') => out.push(parse_toml_unicode_escape(&mut chars, 4)?),
                    Some('U') => out.push(parse_toml_unicode_escape(&mut chars, 8)?),
                    Some(other) => {
                        return Err(format!("unsupported escape sequence `\\{other}`."));
                    }
                    None => return Err("unterminated escape sequence.".into()),
                }
            } else if ch == '"' {
                closed = true;
                break;
            } else if is_prohibited_toml_raw_char(ch) {
                return Err(format!(
                    "unescaped control character `U+{:04X}` is not allowed in TOML strings.",
                    ch as u32
                ));
            } else {
                out.push(ch);
            }
        }
        if !closed {
            return Err("unclosed double-quoted string.".into());
        }
        return Ok((out, chars.as_str()));
    }

    if let Some(rest) = input.strip_prefix('\'') {
        let Some(end) = rest.find('\'') else {
            return Err("unclosed single-quoted string.".into());
        };
        let val = &rest[..end];
        if let Some(bad) = val.chars().find(|&c| is_prohibited_toml_raw_char(c)) {
            return Err(format!(
                "unescaped control character `U+{:04X}` is not allowed in TOML strings.",
                bad as u32
            ));
        }
        return Ok((val.to_owned(), &rest[end + 1..]));
    }

    Err("expected a quoted TOML string (`\"...\"` or `'...'`) or string array (`[...]`).".into())
}

/// Parses and validates `keymap.toml` contents into a [`ResolvedKeymap`].
///
/// Supports single-line and multi-line TOML string arrays under `[bindings]`, rejects unknown
/// sections, duplicate sections/keys, unknown actions, prohibited control characters (anywhere in
/// the document including comments), bare carriage returns, non-TOML whitespace, malformed chords,
/// unmodified non-function keys, OS-reserved chords, text-input editing chords on global/window
/// actions, and duplicate chords colliding across distinct active actions.
pub fn parse_keymap_toml(
    content: &str,
    path: Option<PathBuf>,
    is_macos: bool,
) -> Result<ResolvedKeymap, String> {
    validate_toml_document_chars(content)?;

    let mut cursor = TomlCursor::new(content);
    let mut in_bindings = false;
    let mut saw_bindings = false;
    let mut seen_keys: BTreeSet<KeymapAction> = BTreeSet::new();
    let mut overrides: BTreeMap<KeymapAction, Vec<KeyChord>> = BTreeMap::new();

    loop {
        cursor.skip_ws_comments_and_newlines();
        let Some(next) = cursor.peek_byte() else {
            break;
        };
        let line_no = cursor.line;
        if next == b'[' {
            cursor.pos += 1;
            let start = cursor.pos;
            while let Some(b) = cursor.peek_byte() {
                if b == b']' || b == b'\n' || b == b'\r' {
                    break;
                }
                cursor.pos += 1;
            }
            if cursor.peek_byte() != Some(b']') {
                return Err(format!(
                    "keymap.toml line {line_no}: unclosed section header."
                ));
            }
            let section = trim_toml_ws(&cursor.src[start..cursor.pos]);
            cursor.pos += 1;
            cursor.expect_end_of_line_or_eof().map_err(|_| {
                format!("keymap.toml line {line_no}: unexpected text after section header.")
            })?;
            if section != "bindings" {
                return Err(format!(
                    "keymap.toml line {line_no}: unsupported section `[{section}]` (only `[bindings]` is supported)."
                ));
            }
            if saw_bindings {
                return Err(format!(
                    "keymap.toml line {line_no}: duplicate `[bindings]` section."
                ));
            }
            in_bindings = true;
            saw_bindings = true;
            continue;
        }

        if !in_bindings {
            return Err(format!(
                "keymap.toml line {line_no}: bindings must be placed under a `[bindings]` section."
            ));
        }

        let key = if matches!(cursor.peek_byte(), Some(b'"' | b'\'')) {
            let decoded = cursor
                .parse_quoted_string()
                .map_err(|err| format!("keymap.toml line {line_no}: invalid action name: {err}"))?;
            cursor.skip_horizontal_ws();
            if cursor.peek_byte() != Some(b'=') {
                return Err(format!(
                    "keymap.toml line {line_no}: expected `action = \"shortcut\"`."
                ));
            }
            cursor.pos += 1;
            decoded
        } else {
            let key_start = cursor.pos;
            while let Some(b) = cursor.peek_byte() {
                if b == b'=' || b == b'\n' || b == b'\r' {
                    break;
                }
                cursor.pos += 1;
            }
            if cursor.peek_byte() != Some(b'=') {
                return Err(format!(
                    "keymap.toml line {line_no}: expected `action = \"shortcut\"`."
                ));
            }
            let bare = trim_toml_ws(&cursor.src[key_start..cursor.pos]).to_owned();
            cursor.pos += 1;
            bare
        };
        if key.is_empty() {
            return Err(format!("keymap.toml line {line_no}: missing action name."));
        }
        let Some(action) = KeymapAction::from_id(&key) else {
            return Err(format!(
                "keymap.toml line {line_no}: unknown keymap action `{key}`."
            ));
        };
        if !seen_keys.insert(action) {
            return Err(format!(
                "keymap.toml line {line_no}: duplicate binding for `{key}`."
            ));
        }

        let raw_chords = cursor
            .parse_keymap_value()
            .map_err(|err| format!("keymap.toml line {line_no} (`{key}`): {err}"))?;
        if raw_chords.len() > MAX_CHORDS_PER_ACTION {
            return Err(format!(
                "keymap.toml line {line_no} (`{key}`): at most {MAX_CHORDS_PER_ACTION} chords per action are allowed."
            ));
        }

        let mut parsed_chords = Vec::with_capacity(raw_chords.len());
        let mut per_action_seen = BTreeSet::new();
        for spec in raw_chords {
            let chord = KeyChord::parse(&spec, is_macos)
                .map_err(|err| format!("keymap.toml line {line_no} (`{key}`): {err}"))?;
            if action.context() != KeymapContext::GridNoInput
                && let Some(input_reason) = chord.input_reserved_reason(is_macos)
            {
                return Err(format!(
                    "keymap.toml line {line_no} (`{key}`): shortcut `{}` ({}) is reserved for {input_reason} and cannot be bound to `{key}`.",
                    chord.to_display_label(is_macos),
                    chord.to_gpui_string(),
                ));
            }
            if !per_action_seen.insert(chord.clone()) {
                return Err(format!(
                    "keymap.toml line {line_no} (`{key}`): duplicate shortcut `{}`.",
                    chord.to_display_label(is_macos)
                ));
            }
            parsed_chords.push(chord);
        }
        overrides.insert(action, parsed_chords);
    }

    // Apply overrides onto defaults and detect any chord conflicts across distinct actions.
    let mut entries = Vec::with_capacity(KeymapAction::ALL.len());
    let mut override_count = 0usize;
    let mut owners: BTreeMap<KeyChord, KeymapAction> = BTreeMap::new();

    for &action in KeymapAction::ALL {
        let default_chords = action.default_chords(is_macos);
        let (chords, overridden) = if let Some(custom) = overrides.get(&action) {
            let changed = custom != &default_chords;
            if changed {
                override_count += 1;
            }
            (custom.clone(), changed)
        } else {
            (default_chords.clone(), false)
        };
        for chord in &chords {
            if let Some(&existing) = owners.get(chord) {
                return Err(format!(
                    "Keymap conflict: {} ({}) is bound to both \"{}\" ({}) and \"{}\" ({}). Unbind one with \"\" or choose another shortcut.",
                    chord.to_display_label(is_macos),
                    chord.to_gpui_string(),
                    existing.label(),
                    existing.id(),
                    action.label(),
                    action.id(),
                ));
            }
            owners.insert(chord.clone(), action);
        }
        entries.push(KeymapEntry {
            action,
            chords,
            default_chords,
            overridden,
        });
    }

    let source_label = if override_count == 0 {
        "Defaults (keymap.toml)".to_owned()
    } else if override_count == 1 {
        "Custom (1 override)".to_owned()
    } else {
        format!("Custom ({override_count} overrides)")
    };

    Ok(ResolvedKeymap {
        entries,
        override_count,
        source_label,
        warning: None,
        using_fallback: false,
        path,
    })
}

fn is_symlink_or_nonregular_io_error(error: &std::io::Error) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::NotADirectory
    ) {
        return true;
    }
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    if matches!(error.raw_os_error(), Some(20 | 62)) {
        return true;
    }
    #[cfg(target_os = "linux")]
    if matches!(error.raw_os_error(), Some(20 | 40)) {
        return true;
    }
    error
        .to_string()
        .to_ascii_lowercase()
        .contains("symbolic link")
}

fn split_keymap_root_components_and_name(path: &Path) -> Result<(&Path, Vec<&str>, &str), String> {
    if !path.is_absolute() {
        return Err(format!("Keymap path {} is not absolute.", path.display()));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("Keymap path {} has no parent directory.", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains('/') && !n.contains('\\'))
        .ok_or_else(|| format!("Keymap path {} has an invalid file name.", path.display()))?;

    // Pin the trusted config/home ancestor and walk the Quarry-managed tail (`quarry` or
    // `.config/quarry`) component-by-component with `openat(..., O_DIRECTORY | O_NOFOLLOW)` so an
    // intermediate symlink (such as a symlinked `.config` directory) is rejected on both reads and
    // sample creation.
    if let Some(parent_name) = parent.file_name().and_then(|n| n.to_str())
        && let Some(grandparent) = parent.parent()
    {
        if parent_name == "quarry"
            && grandparent.file_name().and_then(|n| n.to_str()) == Some(".config")
            && let Some(home_root) = grandparent.parent()
        {
            return Ok((home_root, vec![".config", "quarry"], file_name));
        }
        if !grandparent.as_os_str().is_empty() {
            return Ok((grandparent, vec![parent_name], file_name));
        }
    }

    Ok((parent, Vec::new(), file_name))
}

/// Loads `keymap.toml` from `path` with strict component-by-component non-symlink containment and
/// a 64 KiB cap.
///
/// - When `path` (or its parent directory) does not exist, returns clean platform defaults with
///   no warning.
/// - On any symlink (leaf or intermediate managed directory), size, UTF-8, syntax, OS-reserved,
///   text-input collision, or conflict error, safely falls back to platform defaults with an
///   actionable `warning`.
pub fn load_keymap(path: &Path, is_macos: bool) -> ResolvedKeymap {
    let owned_path = Some(path.to_path_buf());
    let (trusted_root, rel_dirs, file_name) = match split_keymap_root_components_and_name(path) {
        Ok(parts) => parts,
        Err(err) => return ResolvedKeymap::fallback(owned_path, err, is_macos),
    };
    let parent_display = path
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| trusted_root.display().to_string());

    let root = match quarry_core::ContainedDir::open_directory_under_root(trusted_root, &rel_dirs) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return ResolvedKeymap::defaults_at(owned_path, is_macos);
        }
        Err(err) if is_symlink_or_nonregular_io_error(&err) => {
            return ResolvedKeymap::fallback(
                owned_path,
                format!(
                    "Refused to load keymap: config directory {parent_display} must not traverse symbolic links."
                ),
                is_macos,
            );
        }
        Err(err) => {
            return ResolvedKeymap::fallback(
                owned_path,
                format!("Could not open keymap directory {parent_display}: {err}"),
                is_macos,
            );
        }
    };

    let file = match root.open_regular_file(Path::new(file_name)) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return ResolvedKeymap::defaults_at(owned_path, is_macos);
        }
        Err(err) if is_symlink_or_nonregular_io_error(&err) => {
            return ResolvedKeymap::fallback(
                owned_path,
                format!(
                    "Refused to load keymap: {file_name} must be a regular non-symlink file inside {parent_display}."
                ),
                is_macos,
            );
        }
        Err(err) => {
            return ResolvedKeymap::fallback(
                owned_path,
                format!("Could not open keymap {}: {err}", path.display()),
                is_macos,
            );
        }
    };

    let meta = match file.metadata() {
        Ok(meta) => meta,
        Err(err) => {
            return ResolvedKeymap::fallback(
                owned_path,
                format!("Could not inspect keymap {}: {err}", path.display()),
                is_macos,
            );
        }
    };
    if !meta.is_file() {
        return ResolvedKeymap::fallback(
            owned_path,
            format!(
                "Refused to load keymap: {} is not a regular file.",
                path.display()
            ),
            is_macos,
        );
    }
    if meta.len() > MAX_KEYMAP_BYTES {
        return ResolvedKeymap::fallback(
            owned_path,
            format!(
                "Keymap {} exceeds the {} KiB safety limit.",
                path.display(),
                MAX_KEYMAP_BYTES / 1024
            ),
            is_macos,
        );
    }

    let mut raw = Vec::new();
    if let Err(err) = file.take(MAX_KEYMAP_BYTES + 1).read_to_end(&mut raw) {
        return ResolvedKeymap::fallback(
            owned_path,
            format!("Could not read keymap {}: {err}", path.display()),
            is_macos,
        );
    }
    if raw.len() as u64 > MAX_KEYMAP_BYTES {
        return ResolvedKeymap::fallback(
            owned_path,
            format!(
                "Keymap {} exceeds the {} KiB safety limit.",
                path.display(),
                MAX_KEYMAP_BYTES / 1024
            ),
            is_macos,
        );
    }
    let content = match String::from_utf8(raw) {
        Ok(text) => text,
        Err(_) => {
            return ResolvedKeymap::fallback(
                owned_path,
                format!("Keymap {} is not valid UTF-8.", path.display()),
                is_macos,
            );
        }
    };

    match parse_keymap_toml(&content, owned_path.clone(), is_macos) {
        Ok(resolved) => resolved,
        Err(err) => ResolvedKeymap::fallback(owned_path, err, is_macos),
    }
}

/// Loads the current user's `keymap.toml` if configured, or clean platform defaults otherwise.
pub fn load_keymap_for_current_user(is_macos: bool) -> ResolvedKeymap {
    match default_keymap_path() {
        Some(path) => load_keymap(&path, is_macos),
        None => ResolvedKeymap::defaults_at(None, is_macos),
    }
}

/// Creates a commented sample `keymap.toml` at `path` using atomic no-replace creation.
///
/// Returns `Ok(true)` if the sample file was newly created, or `Ok(false)` if a valid regular
/// `keymap.toml` already existed (never overwriting existing user configuration). Refuses
/// symlinked parent directories or symlinked targets.
pub fn install_sample_keymap(path: &Path) -> Result<bool, String> {
    let (trusted_root, rel_dirs, file_name) = split_keymap_root_components_and_name(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("Keymap path {} has no parent directory.", path.display()))?;
    let parent_display = parent.display().to_string();
    let dir_result = match std::fs::symlink_metadata(trusted_root) {
        Ok(_) => quarry_core::ContainedDir::ensure_directory_under_root(trusted_root, &rel_dirs),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            quarry_core::ContainedDir::ensure_directory(parent)
        }
        Err(err) => Err(err),
    };
    let dir = dir_result.map_err(|err| {
        if is_symlink_or_nonregular_io_error(&err) {
            format!(
                "Refused to create keymap: directory {parent_display} must not traverse symbolic links."
            )
        } else {
            format!("Could not prepare keymap directory {parent_display}: {err}")
        }
    })?;

    match dir.write_new_regular_file_atomically(file_name, sample_keymap_toml().as_bytes()) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let file = dir.open_regular_file(Path::new(file_name)).map_err(|open_err| {
                if is_symlink_or_nonregular_io_error(&open_err) {
                    format!(
                        "Refused to use existing {}: target must be a regular non-symlink file.",
                        path.display()
                    )
                } else {
                    format!("Could not inspect existing {}: {open_err}", path.display())
                }
            })?;
            let meta = file.metadata().map_err(|m_err| {
                format!("Could not inspect existing {}: {m_err}", path.display())
            })?;
            if !meta.is_file() {
                return Err(format!(
                    "Refused to use existing {}: target is not a regular file.",
                    path.display()
                ));
            }
            Ok(false)
        }
        Err(err) => Err(format!(
            "Could not create sample keymap {}: {err}",
            path.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_conflict_free_on_both_platforms() {
        for is_macos in [true, false] {
            let resolved = parse_keymap_toml("[bindings]\n", None, is_macos)
                .expect("built-in defaults must validate without conflicts");
            assert_eq!(resolved.override_count, 0);
            assert!(!resolved.using_fallback);
            assert!(resolved.warning.is_none());
            assert_eq!(resolved.entries.len(), KeymapAction::ALL.len());
        }
    }

    #[test]
    fn primary_modifier_resolves_per_platform_and_formats_labels() {
        let mac = KeyChord::parse("primary-shift-p", true).unwrap();
        assert_eq!(mac.to_gpui_string(), "shift-cmd-p");
        assert_eq!(mac.to_display_label(true), "⇧⌘P");

        let linux = KeyChord::parse("primary-shift-p", false).unwrap();
        assert_eq!(linux.to_gpui_string(), "ctrl-shift-p");
        assert_eq!(linux.to_display_label(false), "Ctrl+Shift+P");

        let minus = KeyChord::parse("primary--", true).unwrap();
        assert_eq!(minus.to_gpui_string(), "cmd--");
        assert_eq!(minus.to_display_label(true), "⌘-");
    }

    #[test]
    fn custom_overrides_and_unbinding_reassign_chords_cleanly() {
        let toml = r#"
[bindings]
# Rebind Command Palette to Primary+P and swap Find into Primary+K after freeing it
command_palette = "primary-p"
find = "primary-k"
toggle_word_wrap = "alt-w"
go_to_row_or_column = ""
toggle_focus_mode = ["primary-alt-f", "f12"]
replace = ""
"#;
        let mac = parse_keymap_toml(toml, None, true).unwrap();
        assert_eq!(mac.override_count, 6);
        assert_eq!(mac.source_label, "Custom (6 overrides)");
        assert_eq!(
            mac.display_shortcut_for_command(CommandId::OpenCommandPalette, true),
            Some(Some("⌘P".to_owned()))
        );
        assert_eq!(
            mac.display_shortcut_for_command(CommandId::Find, true),
            Some(Some("⌘K".to_owned()))
        );
        assert_eq!(
            mac.display_shortcut_for_command(CommandId::GoToRowOrColumn, true),
            Some(None)
        );
        assert_eq!(
            mac.display_shortcut_for_command(CommandId::ToggleWordWrap, true),
            Some(Some("⌥W".to_owned()))
        );
        assert_eq!(
            mac.display_shortcut_for_command(CommandId::ToggleFocusMode, true),
            Some(Some("⌥⌘F / F12".to_owned()))
        );
    }

    #[test]
    fn rejects_os_reserved_and_unmodified_printable_chords() {
        for bad_mac in [
            "cmd-q",
            "primary-q",
            "cmd-h",
            "cmd-alt-h",
            "cmd-m",
            "cmd-tab",
            "cmd-shift-tab",
            "cmd-space",
            "ctrl-space",
            "cmd-alt-escape",
            "cmd-ctrl-q",
            "cmd-`",
            "k",
            "shift-k",
            "enter",
            "/",
        ] {
            let err = KeyChord::parse(bad_mac, true).expect_err(bad_mac);
            assert!(!err.is_empty(), "expected error for {bad_mac}");
        }

        for bad_linux in [
            "ctrl-q",
            "primary-q",
            "alt-f4",
            "alt-tab",
            "alt-shift-tab",
            "ctrl-alt-delete",
            "super-tab",
            "super-space",
            "a",
            "shift-a",
        ] {
            let err = KeyChord::parse(bad_linux, false).expect_err(bad_linux);
            assert!(!err.is_empty(), "expected error for {bad_linux}");
        }

        // Function keys are explicitly allowed without modifiers.
        assert_eq!(KeyChord::parse("f2", true).unwrap().to_gpui_string(), "f2");
        assert_eq!(
            KeyChord::parse("shift-f10", false)
                .unwrap()
                .to_gpui_string(),
            "shift-f10"
        );
    }

    #[test]
    fn detects_conflicts_across_distinct_actions() {
        let toml = r#"
[bindings]
command_palette = "primary-f"
"#;
        let err = parse_keymap_toml(toml, None, true).expect_err("must detect collision with Find");
        assert!(err.contains("Keymap conflict"), "got: {err}");
        assert!(err.contains("find"), "got: {err}");
        assert!(err.contains("command_palette"), "got: {err}");
    }

    #[test]
    fn rejects_malformed_toml_control_chars_unknown_actions_and_duplicates() {
        assert!(parse_keymap_toml("command_palette = \"primary-p\"\n", None, true).is_err());
        assert!(
            parse_keymap_toml("[other]\ncommand_palette = \"primary-p\"\n", None, true).is_err()
        );
        assert!(
            parse_keymap_toml("[bindings]\n[bindings]\n", None, true)
                .unwrap_err()
                .contains("duplicate `[bindings]`")
        );
        assert!(
            parse_keymap_toml("[bindings]\nno_such_action = \"primary-p\"\n", None, true)
                .unwrap_err()
                .contains("unknown keymap action")
        );
        assert!(
            parse_keymap_toml(
                "[bindings]\ncommand_palette = \"primary-p\"\ncommand_palette = \"primary-j\"\n",
                None,
                true
            )
            .unwrap_err()
            .contains("duplicate binding")
        );
        assert!(
            parse_keymap_toml(
                "[bindings]\ncommand_palette = \"primary-\x07p\"\n",
                None,
                true
            )
            .unwrap_err()
            .contains("control character")
        );
    }

    #[test]
    fn load_keymap_recovers_safely_from_missing_malformed_oversized_and_symlinked_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("quarry/keymap.toml");

        // Missing file -> clean defaults, no warning.
        let missing = load_keymap(&path, true);
        assert!(!missing.using_fallback);
        assert!(missing.warning.is_none());
        assert_eq!(missing.source_label, "Defaults");

        // Install sample -> valid defaults, never overwrites existing file.
        assert!(install_sample_keymap(&path).unwrap());
        let sample = load_keymap(&path, true);
        assert!(!sample.using_fallback);
        assert!(sample.warning.is_none());
        assert_eq!(sample.source_label, "Defaults (keymap.toml)");
        assert!(!install_sample_keymap(&path).unwrap());

        // Malformed / conflicting -> safe fallback to defaults with actionable warning.
        std::fs::write(&path, "[bindings]\ncommand_palette = \"primary-f\"\n").unwrap();
        let conflict = load_keymap(&path, true);
        assert!(conflict.using_fallback);
        assert!(
            conflict
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("Keymap conflict")
        );
        assert_eq!(
            conflict.display_shortcut_for_command(CommandId::OpenCommandPalette, true),
            Some(Some("⌘K".to_owned()))
        );

        // Oversized (> 64 KiB) -> safe fallback.
        let oversized = format!(
            "[bindings]\n# {}\n",
            "x".repeat(MAX_KEYMAP_BYTES as usize + 64)
        );
        std::fs::write(&path, oversized).unwrap();
        let too_big = load_keymap(&path, true);
        assert!(too_big.using_fallback);
        assert!(too_big.warning.as_deref().unwrap_or("").contains("64 KiB"));

        // Symlinked keymap.toml -> refused and falls back safely.
        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside.toml");
            std::fs::write(&outside, "[bindings]\ncommand_palette = \"primary-p\"\n").unwrap();
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&outside, &path).unwrap();
            let linked = load_keymap(&path, true);
            assert!(linked.using_fallback);
            assert!(
                linked
                    .warning
                    .as_deref()
                    .unwrap_or("")
                    .contains("non-symlink")
            );
            // install_sample_keymap also refuses a symlinked target.
            assert!(install_sample_keymap(&path).is_err());
        }
    }

    #[test]
    fn keymap_path_requires_absolute_xdg_config_home() {
        let home = PathBuf::from(if cfg!(windows) {
            "C:/Users/alice"
        } else {
            "/Users/alice"
        });
        let config_home = PathBuf::from(if cfg!(windows) {
            "C:/custom/xdg"
        } else {
            "/custom/xdg"
        });
        let relative = crate::config_paths::ConfigRoots {
            config_home: Some(PathBuf::from("relative/cfg")),
            home: Some(home.clone()),
            appdata: None,
        };
        let absolute = crate::config_paths::ConfigRoots {
            config_home: Some(config_home.clone()),
            home: Some(home.clone()),
            appdata: None,
        };
        assert_eq!(
            crate::config_paths::keymap_file_in(&relative, crate::config_paths::ConfigOs::Unix),
            Some(home.join(".config").join("quarry").join("keymap.toml"))
        );
        assert_eq!(
            crate::config_paths::keymap_file_in(&absolute, crate::config_paths::ConfigOs::Unix),
            Some(config_home.join("quarry").join("keymap.toml"))
        );
    }

    #[test]
    fn supports_multiline_arrays_and_rejects_control_chars_in_comments_bare_cr_and_nbsp() {
        let multiline = concat!(
            "[bindings]\n",
            "toggle_focus_mode = [\n",
            "  \"primary-shift-enter\", # primary focus chord\n",
            "  \"f12\",\n",
            "] # trailing comment\n",
            "command_palette = \"primary-p\"\r\n",
        );
        let resolved = parse_keymap_toml(multiline, None, true)
            .expect("valid multiline array with comments and CRLF must parse");
        assert_eq!(resolved.override_count, 2);
        assert_eq!(
            resolved.display_shortcut_for_command(CommandId::ToggleFocusMode, true),
            Some(Some("⇧⌘↩ / F12".to_owned()))
        );

        let ctrl_in_comment = "[bindings]\n# bad\x07comment\ncommand_palette = \"primary-p\"\n";
        assert!(
            parse_keymap_toml(ctrl_in_comment, None, true)
                .unwrap_err()
                .contains("control character")
        );

        let bare_cr = "[bindings]\rcommand_palette = \"primary-p\"\n";
        assert!(
            parse_keymap_toml(bare_cr, None, true)
                .unwrap_err()
                .contains("bare carriage return")
        );

        let nbsp = "[bindings]\ncommand_palette\u{00A0}= \"primary-p\"\n";
        assert!(parse_keymap_toml(nbsp, None, true).is_err());
    }

    #[test]
    fn rejects_global_and_window_overrides_that_shadow_text_input_editing_chords() {
        for (toml, is_macos) in [
            ("[bindings]\nnew_window = \"primary-v\"\n", true),
            ("[bindings]\nnew_window = \"primary-v\"\n", false),
            ("[bindings]\ncommand_palette = \"primary-a\"\n", true),
            ("[bindings]\nfind = \"primary-x\"\n", false),
            ("[bindings]\nopen_file = \"ctrl-y\"\n", false),
        ] {
            let err = parse_keymap_toml(toml, None, is_macos)
                .expect_err("global/window action must not hijack text input shortcuts");
            assert!(
                err.contains("text inputs"),
                "expected text input protection message, got: {err}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_intermediate_config_symlink_on_load_and_sample_install() {
        let tmp = tempfile::tempdir().unwrap();
        let outside_cfg = tmp.path().join("outside-cfg");
        let outside_quarry = outside_cfg.join("quarry");
        std::fs::create_dir_all(&outside_quarry).unwrap();
        std::fs::write(
            outside_quarry.join("keymap.toml"),
            "[bindings]\ncommand_palette = \"primary-p\"\n",
        )
        .unwrap();

        let fake_home = tmp.path().join("home");
        std::fs::create_dir_all(&fake_home).unwrap();
        std::os::unix::fs::symlink(&outside_cfg, fake_home.join(".config")).unwrap();

        let keymap_path = fake_home.join(".config/quarry/keymap.toml");
        let loaded = load_keymap(&keymap_path, true);
        assert!(loaded.using_fallback);
        assert!(
            loaded
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("symbolic links"),
            "got: {:?}",
            loaded.warning
        );

        let err = install_sample_keymap(&keymap_path)
            .expect_err("sample install must refuse symlinked intermediate .config");
        assert!(err.contains("symbolic links"), "got: {err}");
    }

    #[test]
    fn rejects_macos_screenshot_chords_accepts_quoted_keys_and_creates_missing_xdg_dirs() {
        for shot in ["cmd-shift-3", "cmd-shift-4", "cmd-shift-5"] {
            assert!(
                KeyChord::parse(shot, true)
                    .unwrap_err()
                    .contains("Screenshots"),
                "expected macOS screenshot reservation error for {shot}"
            );
        }

        let quoted = r#"
[bindings]
"command_palette" = "primary-p"
'toggle_word_wrap' = 'alt-w'
"#;
        let resolved = parse_keymap_toml(quoted, None, true)
            .expect("quoted TOML action names must parse identically to bare keys");
        assert_eq!(resolved.override_count, 2);
        assert_eq!(
            resolved.display_shortcut_for_command(CommandId::OpenCommandPalette, true),
            Some(Some("⌘P".to_owned()))
        );

        let mixed_dup =
            "[bindings]\ncommand_palette = \"primary-p\"\n\"command_palette\" = \"primary-j\"\n";
        assert!(
            parse_keymap_toml(mixed_dup, None, true)
                .unwrap_err()
                .contains("duplicate binding")
        );

        let tmp = tempfile::tempdir().unwrap();
        let nested_xdg_keymap = tmp.path().join("missing-xdg/sub/quarry/keymap.toml");
        assert!(
            install_sample_keymap(&nested_xdg_keymap)
                .expect("sample install should create missing XDG config directories")
        );
        assert!(nested_xdg_keymap.exists());

        // Single-component validation must reject trailing separators or `.` suffixes.
        assert!(
            quarry_core::ContainedDir::open_directory_under_root(tmp.path(), &["missing-xdg/"])
                .is_err()
        );
        assert!(
            quarry_core::ContainedDir::open_directory_under_root(tmp.path(), &["missing-xdg/."])
                .is_err()
        );
    }
}
