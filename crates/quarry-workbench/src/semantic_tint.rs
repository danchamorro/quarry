//! Opt-in, viewport-only, byte-bounded semantic cell classification and tinting cache.
//!
//! Semantic tinting is off by default and persists as a local user preference. It classifies
//! only visible cells, caps inspection at [`MAX_SEMANTIC_CLASSIFY_BYTES`] bytes per cell,
//! reuses [`quarry_core::classify_date_time`] for date/time parsing, caches results by
//! `(row, column, generation)`, and maps classes to non-amber WCAG AA [`Palette`] tokens.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;

use crate::theme::{Palette, Rgba, looks_numeric};

/// Maximum raw byte length inspected when classifying a cell for semantic tinting.
/// Cells longer than this limit immediately classify as [`SemanticClass::Plain`].
pub const MAX_SEMANTIC_CLASSIFY_BYTES: usize = 64;

/// Maximum number of viewport classification entries retained in [`SemanticTintCache`].
pub const DEFAULT_SEMANTIC_CACHE_CAP: usize = 4_096;

const MAX_VIEW_PREFERENCES_BYTES: u64 = 4 * 1024;

/// Semantic value class for opt-in cell tinting and accessible descriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SemanticClass {
    /// Ordinary text or values longer than [`MAX_SEMANTIC_CLASSIFY_BYTES`].
    Plain,
    /// Numeric literal (matching [`looks_numeric`]).
    Number,
    /// ASCII boolean literal (`true` / `false`, case-insensitive).
    Boolean,
    /// Fixed-grammar date or timestamp (matching [`quarry_core::classify_date_time`]).
    Timestamp,
    /// Literal `NULL` string (case-insensitive, trimmed), distinct from empty and absent fields.
    NullLiteral,
    /// Present field containing zero bytes (`""`).
    Empty,
    /// Ragged row field absent from the source record.
    Absent,
}

impl SemanticClass {
    /// Returns the non-amber WCAG AA text color for this semantic class, or `None` to use the
    /// default text color. Tint changes color only and never alters cell alignment or padding.
    pub const fn text_color(self, palette: &Palette) -> Option<Rgba> {
        match self {
            Self::Number => Some(palette.semantic_number),
            Self::Boolean => Some(palette.semantic_boolean),
            Self::Timestamp => Some(palette.semantic_timestamp),
            Self::NullLiteral => Some(palette.semantic_null),
            Self::Plain | Self::Empty | Self::Absent => None,
        }
    }

    /// Returns true when this class represents a literal `"NULL"` token (as opposed to an empty
    /// string or an absent ragged field).
    pub const fn is_null_literal(self) -> bool {
        matches!(self, Self::NullLiteral)
    }
}

/// Byte-bounded, zero-allocation semantic classifier for a single cell value.
///
/// - `None` -> [`SemanticClass::Absent`]
/// - `Some(b"")` -> [`SemanticClass::Empty`]
/// - `len > MAX_SEMANTIC_CLASSIFY_BYTES` -> [`SemanticClass::Plain`]
/// - Case-insensitive trimmed `"NULL"` -> [`SemanticClass::NullLiteral`]
/// - Case-insensitive trimmed `"true"` / `"false"` -> [`SemanticClass::Boolean`]
/// - Fixed-format date/timestamp via [`quarry_core::classify_date_time`] -> [`SemanticClass::Timestamp`]
/// - Numeric scalar via [`looks_numeric`] -> [`SemanticClass::Number`]
/// - Everything else -> [`SemanticClass::Plain`]
pub fn classify_cell(raw: Option<&[u8]>) -> SemanticClass {
    let Some(bytes) = raw else {
        return SemanticClass::Absent;
    };
    if bytes.is_empty() {
        return SemanticClass::Empty;
    }
    if bytes.len() > MAX_SEMANTIC_CLASSIFY_BYTES {
        return SemanticClass::Plain;
    }
    let trimmed = bytes.trim_ascii();
    if trimmed.is_empty() {
        return SemanticClass::Plain;
    }
    if trimmed.eq_ignore_ascii_case(b"null") {
        return SemanticClass::NullLiteral;
    }
    if trimmed.eq_ignore_ascii_case(b"true") || trimmed.eq_ignore_ascii_case(b"false") {
        return SemanticClass::Boolean;
    }
    if quarry_core::classify_date_time(trimmed).is_some() {
        return SemanticClass::Timestamp;
    }
    if let Ok(text) = std::str::from_utf8(trimmed)
        && looks_numeric(text)
    {
        return SemanticClass::Number;
    }
    SemanticClass::Plain
}

/// Bounded viewport cache of [`SemanticClass`] results keyed by `(row, column, generation)`.
#[derive(Debug, Clone)]
pub struct SemanticTintCache {
    entries: HashMap<(u64, usize, u64), SemanticClass>,
    max_entries: usize,
    last_generation: u64,
}

impl Default for SemanticTintCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_SEMANTIC_CACHE_CAP)
    }
}

impl SemanticTintCache {
    pub fn with_capacity(max_entries: usize) -> Self {
        let cap = max_entries.max(1);
        Self {
            entries: HashMap::with_capacity(cap.min(512)),
            max_entries: cap,
            last_generation: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns the cached [`SemanticClass`] for `(row, column, generation)`, or classifies `raw`
    /// and caches the result. Changing `generation` or exceeding `max_entries` clears stale entries
    /// in bounded memory.
    pub fn get_or_classify(
        &mut self,
        row: u64,
        column: usize,
        generation: u64,
        raw: Option<&[u8]>,
    ) -> SemanticClass {
        if self.last_generation != generation {
            self.entries.clear();
            self.last_generation = generation;
        }
        let key = (row, column, generation);
        if let Some(&cached) = self.entries.get(&key) {
            return cached;
        }
        if self.entries.len() >= self.max_entries {
            self.entries.clear();
        }
        let class = classify_cell(raw);
        self.entries.insert(key, class);
        class
    }
}

/// Persisted opt-in view preference for semantic tinting (off by default).
#[derive(Debug, Default)]
pub struct SemanticTintPreferences {
    pub enabled: bool,
    pub load_error: Option<String>,
    path: Option<PathBuf>,
    persist_enabled: bool,
}

impl SemanticTintPreferences {
    pub fn load_default() -> Self {
        Self::load_from(default_view_preferences_path(), true)
    }

    pub fn load_from(path: Option<PathBuf>, persist_enabled: bool) -> Self {
        let mut enabled = false;
        let mut load_error = None;
        if let Some(pref_path) = path.as_ref() {
            match quarry_core::open_regular_file_nofollow(pref_path) {
                Ok(file) => {
                    let mut raw = Vec::new();
                    match file
                        .take(MAX_VIEW_PREFERENCES_BYTES + 1)
                        .read_to_end(&mut raw)
                    {
                        Ok(_) if raw.len() as u64 > MAX_VIEW_PREFERENCES_BYTES => {
                            load_error = Some(format!(
                                "Saved view preference ({}) exceeds the maximum supported size; using defaults.",
                                pref_path.display()
                            ));
                        }
                        Ok(_) => match String::from_utf8(raw) {
                            Ok(content) if !content.trim().is_empty() => {
                                if let Some(parsed) = parse_semantic_tint_pref(&content) {
                                    enabled = parsed;
                                }
                            }
                            Ok(_) => {}
                            Err(_) => {
                                load_error = Some(format!(
                                    "Saved view preference ({}) is not valid UTF-8; using defaults.",
                                    pref_path.display()
                                ));
                            }
                        },
                        Err(error) => {
                            load_error = Some(format!(
                                "Could not read saved view preference ({}): {error}",
                                pref_path.display()
                            ));
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    load_error = Some(format!(
                        "Could not read saved view preference ({}): {error}",
                        pref_path.display()
                    ));
                }
            }
        }
        Self {
            enabled,
            load_error,
            path,
            persist_enabled,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        let previous = self.enabled;
        self.enabled = enabled;
        if let Err(error) = self.save() {
            self.enabled = previous;
            return Err(error);
        }
        self.load_error = None;
        Ok(())
    }

    fn save(&self) -> Result<(), String> {
        if !self.persist_enabled {
            return Ok(());
        }
        let Some(path) = self.path.as_ref() else {
            return Err(
                "Could not determine a configuration directory for view preferences.".into(),
            );
        };
        let parent = path
            .parent()
            .ok_or_else(|| "Invalid view preferences path.".to_owned())?;
        #[cfg(unix)]
        let parent_existed = parent.is_dir();
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create config directory: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !parent_existed {
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("view-preferences");
        let tmp_name = format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let tmp_path = parent.join(tmp_name);
        let payload = format!("semantic_tinting={}\n", self.enabled);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp_path)
            .map_err(|error| format!("Could not create view preferences file: {error}"))?;
        if let Err(error) = file
            .write_all(payload.as_bytes())
            .and_then(|_| file.sync_all())
        {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("Could not write view preferences: {error}"));
        }
        drop(file);
        if let Err(error) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("Could not save view preferences: {error}"));
        }
        Ok(())
    }
}

fn parse_semantic_tint_pref(content: &str) -> Option<bool> {
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && key.trim() == "semantic_tinting"
        {
            return match val.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "on" | "yes" => Some(true),
                "false" | "0" | "off" | "no" => Some(false),
                _ => None,
            };
        }
    }
    None
}

fn default_view_preferences_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .map(|root| root.join("quarry").join("view-preferences"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|root| root.is_absolute())
                    .map(|root| root.join(".config"))
            })
            .map(|root| root.join("quarry/view-preferences"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK, LIGHT, palette_meets_wcag_aa};

    #[test]
    fn classify_cell_covers_all_semantic_classes_and_byte_bound() {
        assert_eq!(classify_cell(None), SemanticClass::Absent);
        assert_eq!(classify_cell(Some(b"")), SemanticClass::Empty);
        assert_eq!(classify_cell(Some(b"   ")), SemanticClass::Plain);
        assert_eq!(classify_cell(Some(b"NULL")), SemanticClass::NullLiteral);
        assert_eq!(classify_cell(Some(b" null ")), SemanticClass::NullLiteral);
        assert_eq!(classify_cell(Some(b"true")), SemanticClass::Boolean);
        assert_eq!(classify_cell(Some(b"FALSE")), SemanticClass::Boolean);
        assert_eq!(classify_cell(Some(b"2026-11-28")), SemanticClass::Timestamp);
        assert_eq!(
            classify_cell(Some(b"2026-11-28T09:30:00Z")),
            SemanticClass::Timestamp
        );
        assert_eq!(classify_cell(Some(b"-42.50")), SemanticClass::Number);
        assert_eq!(classify_cell(Some(b"$1,234.56")), SemanticClass::Number);
        assert_eq!(classify_cell(Some(b"hello")), SemanticClass::Plain);

        // Exceeds MAX_SEMANTIC_CLASSIFY_BYTES -> immediately Plain.
        let padded_null = format!("{}NULL", " ".repeat(MAX_SEMANTIC_CLASSIFY_BYTES));
        assert_eq!(
            classify_cell(Some(padded_null.as_bytes())),
            SemanticClass::Plain
        );
    }

    #[test]
    fn semantic_tint_cache_keys_by_generation_and_respects_capacity() {
        let mut cache = SemanticTintCache::with_capacity(2);
        assert_eq!(
            cache.get_or_classify(1, 0, 10, Some(b"42")),
            SemanticClass::Number
        );
        assert_eq!(
            cache.get_or_classify(1, 1, 10, Some(b"true")),
            SemanticClass::Boolean
        );
        assert_eq!(cache.len(), 2);

        // Cached value returned for same generation.
        assert_eq!(
            cache.get_or_classify(1, 0, 10, Some(b"text")),
            SemanticClass::Number
        );

        // New generation invalidates prior entries.
        assert_eq!(
            cache.get_or_classify(1, 0, 11, Some(b"text")),
            SemanticClass::Plain
        );
        assert_eq!(cache.len(), 1);

        // Exceeding capacity clears cleanly without unbounded growth.
        cache.get_or_classify(2, 0, 11, Some(b"NULL"));
        cache.get_or_classify(3, 0, 11, Some(b"2026-11-28"));
        assert!(cache.len() <= 2);
    }

    #[test]
    fn semantic_tint_preferences_defaults_off_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("view-preferences");
        let mut prefs = SemanticTintPreferences::load_from(Some(path.clone()), true);
        assert!(!prefs.enabled);
        assert!(prefs.load_error.is_none());

        prefs.set_enabled(true).unwrap();
        let reloaded = SemanticTintPreferences::load_from(Some(path.clone()), true);
        assert!(reloaded.enabled);
        assert!(reloaded.load_error.is_none());

        prefs.set_enabled(false).unwrap();
        let reloaded_off = SemanticTintPreferences::load_from(Some(path), true);
        assert!(!reloaded_off.enabled);
    }

    #[test]
    fn built_in_palettes_meet_wcag_aa_including_semantic_tokens() {
        assert!(palette_meets_wcag_aa(&LIGHT));
        assert!(palette_meets_wcag_aa(&DARK));
        assert!(SemanticClass::Number.text_color(&LIGHT).is_some());
        assert!(SemanticClass::Boolean.text_color(&DARK).is_some());
        assert!(SemanticClass::Timestamp.text_color(&LIGHT).is_some());
        assert!(SemanticClass::NullLiteral.text_color(&DARK).is_some());
        assert!(SemanticClass::Plain.text_color(&LIGHT).is_none());
        assert!(SemanticClass::Empty.text_color(&LIGHT).is_none());
        assert!(SemanticClass::Absent.text_color(&LIGHT).is_none());
    }
}
