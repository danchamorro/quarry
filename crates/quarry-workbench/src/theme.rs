//! Frontend-neutral design tokens, WCAG AA Light/Dark palettes, persisted theme
//! preferences, hardened Omarchy local theme sync, and numeric typography helpers.
//!
//! All colors are expressed as plain RGBA bytes so any frontend (`quarry-egui`,
//! `quarry-gpui`, or headless tests) shares the exact same semantic palette
//! without depending on a GUI crate. Brand amber is reserved for selection,
//! focus, and primary actions in Quarry's built-in Light and Dark themes.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Unpremultiplied 8-bit sRGB color with alpha channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    /// Creates an opaque sRGB color (`a = 255`).
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Creates an sRGB color with an explicit alpha channel.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Returns `[r, g, b, a]` bytes.
    pub const fn to_array(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }

    /// Returns the packed `0x00RRGGBB` value.
    pub const fn to_rgb_hex(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    /// Linearly blends `self` toward `other` by `t` in `[0.0, 1.0]`.
    pub fn blend(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Self::rgb(
            (f32::from(self.r) * inv + f32::from(other.r) * t).round() as u8,
            (f32::from(self.g) * inv + f32::from(other.g) * t).round() as u8,
            (f32::from(self.b) * inv + f32::from(other.b) * t).round() as u8,
        )
    }
}

/// Quarry's semantic color roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Window chrome: title bar, toolbar, status bar.
    pub chrome: Rgba,
    /// Hairlines between chrome and content.
    pub separator: Rgba,
    /// Grid and dialog content background.
    pub canvas: Rgba,
    /// Alternate grid row.
    pub zebra: Rgba,
    /// Lines between grid cells.
    pub grid_line: Rgba,
    /// Column header and row-number gutter.
    pub header_fill: Rgba,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_tertiary: Rgba,
    /// Hover and pressed fills for borderless chrome controls.
    pub hover: Rgba,
    pub pressed: Rgba,
    /// Framed control background and border.
    pub control: Rgba,
    pub control_border: Rgba,
    /// Selected cells, rows, and columns.
    pub selection: Rgba,
    /// Selected header labels and focus rings.
    pub selection_strong: Rgba,
    /// Text drawn over [`Palette::selection_strong`].
    pub on_accent: Rgba,
    /// Amber (or theme accent) used for row numbers, links, and the unsaved marker.
    pub accent_text: Rgba,
    pub error_text: Rgba,
    pub error_fill: Rgba,
    pub warning_text: Rgba,
    pub warning_fill: Rgba,
    pub success_text: Rgba,
    /// Whitespace marks inside cells.
    pub mark: Rgba,
    /// The whitespace indicator triangle/dot in a cell's corner.
    pub indicator_fill: Rgba,
    pub indicator_stroke: Rgba,
    /// Opt-in semantic tinting tokens (non-amber, WCAG AA >= 4.5:1 on canvas, zebra, and selection).
    pub semantic_number: Rgba,
    pub semantic_boolean: Rgba,
    pub semantic_timestamp: Rgba,
    pub semantic_null: Rgba,
}

/// Brand amber.
pub const ACCENT: Rgba = Rgba::rgb(233, 196, 106);

/// Quarry's Light semantic palette.
pub const LIGHT: Palette = Palette {
    chrome: Rgba::rgb(246, 245, 243),
    separator: Rgba::rgb(222, 220, 216),
    canvas: Rgba::rgb(255, 255, 255),
    zebra: Rgba::rgb(250, 249, 247),
    grid_line: Rgba::rgb(236, 234, 230),
    header_fill: Rgba::rgb(248, 247, 245),
    text: Rgba::rgb(29, 29, 27),
    text_secondary: Rgba::rgb(104, 102, 97),
    text_tertiary: Rgba::rgb(150, 147, 141),
    hover: Rgba::rgb(232, 230, 226),
    pressed: Rgba::rgb(220, 218, 213),
    control: Rgba::rgb(255, 255, 255),
    control_border: Rgba::rgb(211, 209, 204),
    selection: Rgba::rgb(252, 238, 200),
    selection_strong: ACCENT,
    on_accent: Rgba::rgb(43, 33, 10),
    accent_text: Rgba::rgb(138, 96, 10),
    error_text: Rgba::rgb(178, 45, 35),
    error_fill: Rgba::rgb(253, 236, 233),
    warning_text: Rgba::rgb(128, 84, 0),
    warning_fill: Rgba::rgb(255, 245, 219),
    success_text: Rgba::rgb(29, 120, 74),
    mark: Rgba::rgb(150, 147, 141),
    indicator_fill: Rgba::rgb(111, 145, 150),
    indicator_stroke: Rgba::rgb(57, 77, 84),
    semantic_number: Rgba::rgb(30, 82, 130),
    semantic_boolean: Rgba::rgb(22, 102, 76),
    semantic_timestamp: Rgba::rgb(82, 66, 138),
    semantic_null: Rgba::rgb(102, 82, 108),
};

/// Quarry's WCAG AA Dark semantic palette.
pub const DARK: Palette = Palette {
    chrome: Rgba::rgb(26, 27, 30),
    separator: Rgba::rgb(52, 54, 60),
    canvas: Rgba::rgb(19, 20, 23),
    zebra: Rgba::rgb(24, 25, 29),
    grid_line: Rgba::rgb(37, 39, 44),
    header_fill: Rgba::rgb(29, 30, 34),
    text: Rgba::rgb(236, 235, 231),
    text_secondary: Rgba::rgb(168, 166, 160),
    text_tertiary: Rgba::rgb(122, 120, 115),
    hover: Rgba::rgb(39, 41, 46),
    pressed: Rgba::rgb(49, 51, 58),
    control: Rgba::rgb(31, 33, 38),
    control_border: Rgba::rgb(66, 69, 77),
    selection: Rgba::rgb(66, 54, 27),
    selection_strong: ACCENT,
    on_accent: Rgba::rgb(33, 25, 8),
    accent_text: Rgba::rgb(239, 206, 122),
    error_text: Rgba::rgb(255, 146, 138),
    error_fill: Rgba::rgb(64, 25, 23),
    warning_text: Rgba::rgb(245, 201, 102),
    warning_fill: Rgba::rgb(59, 44, 16),
    success_text: Rgba::rgb(110, 214, 152),
    mark: Rgba::rgb(122, 120, 115),
    indicator_fill: Rgba::rgb(124, 168, 174),
    indicator_stroke: Rgba::rgb(184, 216, 220),
    semantic_number: Rgba::rgb(142, 192, 238),
    semantic_boolean: Rgba::rgb(122, 210, 174),
    semantic_timestamp: Rgba::rgb(184, 168, 236),
    semantic_null: Rgba::rgb(196, 178, 204),
};

/// Grid cell text size in logical points.
pub const GRID_FONT_SIZE: f32 = 13.0;

/// Small enough that checkboxes stay square and never read as radio buttons.
pub const CONTROL_RADIUS: u8 = 4;

/// Outer corner radius for dialogs and floating windows in logical points.
pub const WINDOW_RADIUS: u8 = 10;

/// Maximum accepted file size for Omarchy local theme files (64 KiB).
pub const MAX_OMARCHY_THEME_BYTES: u64 = 64 * 1024;

/// Maximum accepted file size for local custom TOML theme files (64 KiB).
pub const MAX_CUSTOM_THEME_BYTES: u64 = 64 * 1024;

/// Maximum number of `.toml` custom themes discovered in the local themes directory.
pub const MAX_CUSTOM_THEMES: usize = 64;

/// Maximum length in bytes of a custom theme identifier (`.toml` file stem).
pub const MAX_CUSTOM_THEME_ID_LEN: usize = 64;

const MAX_THEME_PREFERENCES_BYTES: u64 = 4 * 1024;
const MAX_OMARCHY_GENERATION_BYTES: u64 = 256;

/// WCAG 2.1 relative luminance for an sRGB color.
pub fn relative_luminance(c: Rgba) -> f64 {
    fn channel(v: u8) -> f64 {
        let s = f64::from(v) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// WCAG 2.1 contrast ratio between two opaque colors (1.0 to 21.0).
pub fn contrast_ratio(a: Rgba, b: Rgba) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Validates every semantic text/surface pair in `palette` against WCAG AA (`>= 4.5:1`),
/// returning the first failing pair label and measured contrast ratio when validation fails.
pub fn validate_palette_wcag_aa(palette: &Palette) -> Result<(), (&'static str, f64)> {
    let pairs: [(&'static str, Rgba, Rgba); 36] = [
        ("text on canvas", palette.text, palette.canvas),
        ("text on zebra", palette.text, palette.zebra),
        ("text on chrome", palette.text, palette.chrome),
        ("text on header_fill", palette.text, palette.header_fill),
        ("text on selection", palette.text, palette.selection),
        ("text on control", palette.text, palette.control),
        ("text on hover", palette.text, palette.hover),
        ("text on pressed", palette.text, palette.pressed),
        (
            "text_secondary on canvas",
            palette.text_secondary,
            palette.canvas,
        ),
        (
            "text_secondary on chrome",
            palette.text_secondary,
            palette.chrome,
        ),
        (
            "text_secondary on header_fill",
            palette.text_secondary,
            palette.header_fill,
        ),
        (
            "text_secondary on control",
            palette.text_secondary,
            palette.control,
        ),
        (
            "on_accent on selection_strong",
            palette.on_accent,
            palette.selection_strong,
        ),
        ("accent_text on canvas", palette.accent_text, palette.canvas),
        ("accent_text on chrome", palette.accent_text, palette.chrome),
        (
            "accent_text on header_fill",
            palette.accent_text,
            palette.header_fill,
        ),
        (
            "error_text on error_fill",
            palette.error_text,
            palette.error_fill,
        ),
        ("error_text on canvas", palette.error_text, palette.canvas),
        ("error_text on chrome", palette.error_text, palette.chrome),
        (
            "warning_text on warning_fill",
            palette.warning_text,
            palette.warning_fill,
        ),
        (
            "warning_text on canvas",
            palette.warning_text,
            palette.canvas,
        ),
        (
            "warning_text on chrome",
            palette.warning_text,
            palette.chrome,
        ),
        (
            "success_text on canvas",
            palette.success_text,
            palette.canvas,
        ),
        (
            "success_text on chrome",
            palette.success_text,
            palette.chrome,
        ),
        (
            "semantic_number on canvas",
            palette.semantic_number,
            palette.canvas,
        ),
        (
            "semantic_number on zebra",
            palette.semantic_number,
            palette.zebra,
        ),
        (
            "semantic_number on selection",
            palette.semantic_number,
            palette.selection,
        ),
        (
            "semantic_boolean on canvas",
            palette.semantic_boolean,
            palette.canvas,
        ),
        (
            "semantic_boolean on zebra",
            palette.semantic_boolean,
            palette.zebra,
        ),
        (
            "semantic_boolean on selection",
            palette.semantic_boolean,
            palette.selection,
        ),
        (
            "semantic_timestamp on canvas",
            palette.semantic_timestamp,
            palette.canvas,
        ),
        (
            "semantic_timestamp on zebra",
            palette.semantic_timestamp,
            palette.zebra,
        ),
        (
            "semantic_timestamp on selection",
            palette.semantic_timestamp,
            palette.selection,
        ),
        (
            "semantic_null on canvas",
            palette.semantic_null,
            palette.canvas,
        ),
        (
            "semantic_null on zebra",
            palette.semantic_null,
            palette.zebra,
        ),
        (
            "semantic_null on selection",
            palette.semantic_null,
            palette.selection,
        ),
    ];
    for (label, fg, bg) in pairs {
        let ratio = contrast_ratio(fg, bg);
        if ratio < 4.5 {
            return Err((label, ratio));
        }
    }
    Ok(())
}

/// Checks whether every semantic text/surface pair in `palette` meets WCAG AA (`>= 4.5:1`).
pub fn palette_meets_wcag_aa(palette: &Palette) -> bool {
    validate_palette_wcag_aa(palette).is_ok()
}

/// Effective Light or Dark polarity for a resolved theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeAppearance {
    Light,
    Dark,
}

impl ThemeAppearance {
    pub fn fallback_palette(self) -> Palette {
        match self {
            Self::Light => LIGHT,
            Self::Dark => DARK,
        }
    }
}

/// Returns true when `id` is a safe custom theme file stem (no path separators, no `..`,
/// no leading dot, ASCII alphanumeric plus `-`, `_`, `.`, up to `MAX_CUSTOM_THEME_ID_LEN` bytes).
pub fn is_valid_custom_theme_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_CUSTOM_THEME_ID_LEN
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// User-selected theme preference persisted across launches.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
    Omarchy,
    Custom(String),
}

impl ThemePreference {
    pub fn as_pref_value(&self) -> String {
        match self {
            Self::System => "system".to_owned(),
            Self::Light => "light".to_owned(),
            Self::Dark => "dark".to_owned(),
            Self::Omarchy => "omarchy".to_owned(),
            Self::Custom(id) => format!("custom:{id}"),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::System => "System".to_owned(),
            Self::Light => "Light".to_owned(),
            Self::Dark => "Dark".to_owned(),
            Self::Omarchy => "Omarchy".to_owned(),
            Self::Custom(id) => format!("Custom ({id})"),
        }
    }

    pub fn custom_id(&self) -> Option<&str> {
        match self {
            Self::Custom(id) => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "omarchy" => Some(Self::Omarchy),
            _ => {
                let (prefix, rest) = trimmed.split_once(':')?;
                if prefix.eq_ignore_ascii_case("custom") && is_valid_custom_theme_id(rest) {
                    Some(Self::Custom(rest.to_owned()))
                } else {
                    None
                }
            }
        }
    }
}

/// Fully resolved theme tokens ready to apply to any frontend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub preference: ThemePreference,
    pub appearance: ThemeAppearance,
    pub palette: Palette,
    pub source_label: String,
    pub warning: Option<String>,
}

/// Persisted theme preference (`theme=system|light|dark|omarchy`) stored alongside
/// Quarry's other private local preferences.
#[derive(Debug, Default)]
pub struct ThemePreferences {
    pub preference: ThemePreference,
    pub load_error: Option<String>,
    path: Option<PathBuf>,
    persist_enabled: bool,
}

impl ThemePreferences {
    pub fn load_default() -> Self {
        Self::load_from(default_theme_preferences_path(), true)
    }

    pub fn load_from(path: Option<PathBuf>, persist_enabled: bool) -> Self {
        let mut preference = ThemePreference::default();
        let mut load_error = None;
        if let Some(pref_path) = path.as_ref() {
            match quarry_core::open_regular_file_nofollow(pref_path) {
                Ok(file) => {
                    let mut raw = Vec::new();
                    match file
                        .take(MAX_THEME_PREFERENCES_BYTES + 1)
                        .read_to_end(&mut raw)
                    {
                        Ok(_) if raw.len() as u64 > MAX_THEME_PREFERENCES_BYTES => {
                            load_error = Some(format!(
                                "Saved theme preference ({}) exceeds the maximum supported size; using System.",
                                pref_path.display()
                            ));
                        }
                        Ok(_) => match String::from_utf8(raw) {
                            Ok(content) if !content.trim().is_empty() => {
                                match parse_theme_pref(&content) {
                                    Some(parsed) => preference = parsed,
                                    None => {
                                        load_error = Some(format!(
                                            "Saved theme preference ({}) could not be parsed; using System.",
                                            pref_path.display()
                                        ));
                                    }
                                }
                            }
                            Ok(_) => {}
                            Err(_) => {
                                load_error = Some(format!(
                                    "Saved theme preference ({}) is not valid UTF-8; using System.",
                                    pref_path.display()
                                ));
                            }
                        },
                        Err(error) => {
                            load_error = Some(format!(
                                "Could not read saved theme preference ({}): {error}",
                                pref_path.display()
                            ));
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    load_error = Some(format!(
                        "Could not read saved theme preference ({}): {error}",
                        pref_path.display()
                    ));
                }
            }
        }
        Self {
            preference,
            load_error,
            path,
            persist_enabled,
        }
    }

    pub fn set_preference(&mut self, preference: ThemePreference) -> Result<(), String> {
        if let Some(id) = preference.custom_id()
            && !is_valid_custom_theme_id(id)
        {
            return Err(format!("Invalid custom theme identifier `{id}`."));
        }
        let previous = self.preference.clone();
        self.preference = preference;
        if let Err(error) = self.save() {
            self.preference = previous;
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
                "Could not determine a configuration directory for theme preferences.".into(),
            );
        };
        let parent = path
            .parent()
            .ok_or_else(|| "Invalid theme preferences path.".to_owned())?;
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
            .unwrap_or("theme-preferences");
        let tmp_name = format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let tmp_path = parent.join(tmp_name);
        let payload = format!("theme={}\n", self.preference.as_pref_value());
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp_path)
            .map_err(|error| format!("Could not create theme preferences file: {error}"))?;
        if let Err(error) = file
            .write_all(payload.as_bytes())
            .and_then(|_| file.sync_all())
        {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("Could not write theme preferences: {error}"));
        }
        drop(file);
        if let Err(error) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("Could not save theme preferences: {error}"));
        }
        Ok(())
    }
}

fn parse_theme_pref(content: &str) -> Option<ThemePreference> {
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && key.trim() == "theme"
        {
            return ThemePreference::parse(val);
        }
    }
    None
}

fn unix_config_dir(config_root: Option<PathBuf>, user_root: Option<PathBuf>) -> Option<PathBuf> {
    config_root
        .filter(|root| root.is_absolute())
        .or_else(|| {
            user_root
                .filter(|root| root.is_absolute())
                .map(|root| root.join(".config"))
        })
        .map(|root| root.join("quarry"))
}

fn unix_theme_preferences_path(
    config_root: Option<PathBuf>,
    user_root: Option<PathBuf>,
) -> Option<PathBuf> {
    unix_config_dir(config_root, user_root).map(|dir| dir.join("theme-preferences"))
}

fn default_theme_preferences_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .map(|root| root.join("quarry").join("theme-preferences"))
    }
    #[cfg(not(windows))]
    {
        unix_theme_preferences_path(
            std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        )
    }
}

/// Returns the default local directory where Quarry discovers custom `.toml` themes
/// (`~/.config/quarry/themes` on Unix, or `$XDG_CONFIG_HOME/quarry/themes` when set;
/// `%APPDATA%\quarry\themes` on Windows).
pub fn default_custom_themes_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .map(|root| root.join("quarry").join("themes"))
    }
    #[cfg(not(windows))]
    {
        unix_config_dir(
            std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        )
        .map(|dir| dir.join("themes"))
    }
}

/// Returns the default custom themes directory beneath `home` (`<home>/.config/quarry/themes`).
pub fn custom_themes_dir_for_home(home: &Path) -> Option<PathBuf> {
    home.is_absolute()
        .then(|| home.join(".config/quarry/themes"))
}

/// Returns the strictly allowlisted Omarchy theme roots beneath `home`:
/// `{ ~/.config/omarchy, ~/.local/share/omarchy, ~/.local/state/omarchy }`.
pub fn omarchy_allowed_roots(home: &Path) -> [PathBuf; 3] {
    [
        home.join(".config/omarchy"),
        home.join(".local/share/omarchy"),
        home.join(".local/state/omarchy"),
    ]
}

fn omarchy_candidate_color_files(home: &Path) -> [PathBuf; 3] {
    [
        home.join(".local/state/omarchy/current/theme/colors.toml"),
        home.join(".config/omarchy/current/theme/colors.toml"),
        home.join(".local/share/omarchy/current/theme/colors.toml"),
    ]
}

fn omarchy_candidate_name_files(home: &Path) -> [PathBuf; 3] {
    [
        home.join(".local/state/omarchy/current/theme.name"),
        home.join(".config/omarchy/current/theme.name"),
        home.join(".local/share/omarchy/current/theme.name"),
    ]
}

fn omarchy_candidate_generation_files(home: &Path) -> [PathBuf; 3] {
    [
        home.join(".local/state/omarchy/current/theme.generation"),
        home.join(".config/omarchy/current/theme.generation"),
        home.join(".local/share/omarchy/current/theme.generation"),
    ]
}

/// Reads an allowlisted local file with directory-handle-relative containment (`openat` +
/// `O_NOFOLLOW` + `O_NONBLOCK`), regular-file check, and `max_bytes` cap so symlink escapes,
/// path-swap TOCTOU races, FIFOs, and oversized files are rejected cleanly.
fn read_allowlisted_file(
    candidate: &Path,
    allowed_roots: &[quarry_core::ContainedDir],
    max_bytes: u64,
) -> Result<Option<String>, String> {
    if !candidate.exists() && std::fs::symlink_metadata(candidate).is_err() {
        return Ok(None);
    }
    let canonical = std::fs::canonicalize(candidate).map_err(|error| {
        format!(
            "Omarchy theme path {} could not be resolved safely: {error}",
            candidate.display()
        )
    })?;
    let Some((root, relative)) = allowed_roots.iter().find_map(|root| {
        canonical
            .strip_prefix(root.path())
            .ok()
            .map(|rel| (root, rel))
    }) else {
        return Err(format!(
            "Refused to read Omarchy theme file outside allowed roots ({}).",
            candidate.display()
        ));
    };
    let file = root.open_regular_file(relative).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidInput {
            format!(
                "Omarchy theme path {} is not a regular file.",
                candidate.display()
            )
        } else {
            format!(
                "Could not open Omarchy theme file {}: {error}",
                canonical.display()
            )
        }
    })?;
    let meta = file.metadata().map_err(|error| {
        format!(
            "Could not inspect Omarchy theme file {}: {error}",
            canonical.display()
        )
    })?;
    if !meta.is_file() {
        return Err(format!(
            "Omarchy theme path {} is not a regular file.",
            candidate.display()
        ));
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "Omarchy theme file {} exceeds the {} KiB safety limit.",
            candidate.display(),
            max_bytes / 1024
        ));
    }
    let mut raw = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut raw)
        .map_err(|error| {
            format!(
                "Could not read Omarchy theme file {}: {error}",
                canonical.display()
            )
        })?;
    if raw.len() as u64 > max_bytes {
        return Err(format!(
            "Omarchy theme file {} exceeds the {} KiB safety limit.",
            candidate.display(),
            max_bytes / 1024
        ));
    }
    String::from_utf8(raw).map(Some).map_err(|_| {
        format!(
            "Omarchy theme file {} is not valid UTF-8.",
            canonical.display()
        )
    })
}

fn open_omarchy_roots(home: &Path) -> Vec<quarry_core::ContainedDir> {
    if !home.is_absolute() {
        return Vec::new();
    }
    let Ok(canon_home) = std::fs::canonicalize(home) else {
        return Vec::new();
    };
    let expected = omarchy_allowed_roots(&canon_home);
    omarchy_allowed_roots(home)
        .into_iter()
        .filter_map(|root| {
            let resolved = std::fs::canonicalize(&root).ok()?;
            // Accept a configured root only when it resolves to one of the three canonical
            // allowlisted Omarchy directories beneath `canon_home`, then immediately bind it to
            // a retained directory handle so later ancestor swaps cannot escape containment.
            if expected.contains(&resolved) {
                quarry_core::ContainedDir::open_directory(&resolved).ok()
            } else {
                None
            }
        })
        .collect()
}

/// Computes a lightweight fingerprint for the active Omarchy theme beneath `home` so a UI
/// polling loop can detect live theme switches without extra watcher dependencies.
pub fn omarchy_theme_fingerprint(home: &Path) -> Option<String> {
    let roots = open_omarchy_roots(home);
    if roots.is_empty() {
        return None;
    }
    for gen_file in omarchy_candidate_generation_files(home) {
        if let Ok(Some(contents)) =
            read_allowlisted_file(&gen_file, &roots, MAX_OMARCHY_GENERATION_BYTES)
        {
            let trimmed = contents.trim();
            if !trimmed.is_empty() {
                return Some(format!("gen:{trimmed}"));
            }
        }
    }
    for color_file in omarchy_candidate_color_files(home) {
        if let Ok(canonical) = std::fs::canonicalize(&color_file)
            && let Some((root, relative)) = roots.iter().find_map(|root| {
                canonical
                    .strip_prefix(root.path())
                    .ok()
                    .map(|rel| (root, rel))
            })
            && let Ok(file) = root.open_regular_file(relative)
            && let Ok(meta) = file.metadata()
            && meta.is_file()
            && meta.len() <= MAX_OMARCHY_THEME_BYTES
        {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            return Some(format!(
                "file:{}:{}:{}",
                canonical.display(),
                meta.len(),
                mtime
            ));
        }
    }
    None
}

/// Loads and validates the active Omarchy theme from `home` using strict allowlist,
/// symlink-escape, 64 KiB cap, and WCAG AA contrast enforcement.
pub fn load_omarchy_theme_from_home(
    home: &Path,
    fallback_appearance: ThemeAppearance,
) -> Result<ResolvedTheme, String> {
    if !home.is_absolute() {
        return Err("Home directory is not absolute; cannot load Omarchy theme.".into());
    }
    let allowed_roots = open_omarchy_roots(home);
    if allowed_roots.is_empty() {
        return Err("No Omarchy theme directory was found.".into());
    }

    let mut last_error: Option<String> = None;
    let mut loaded_contents: Option<String> = None;
    for candidate in omarchy_candidate_color_files(home) {
        match read_allowlisted_file(&candidate, &allowed_roots, MAX_OMARCHY_THEME_BYTES) {
            Ok(Some(contents)) => {
                loaded_contents = Some(contents);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                last_error = Some(error);
            }
        }
    }

    let Some(contents) = loaded_contents else {
        return Err(last_error.unwrap_or_else(|| {
            "No Omarchy colors.toml file was found in the allowed Omarchy directories.".into()
        }));
    };

    let theme_name = omarchy_candidate_name_files(home)
        .into_iter()
        .find_map(|path| {
            read_allowlisted_file(&path, &allowed_roots, MAX_OMARCHY_GENERATION_BYTES)
                .ok()
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });

    let (appearance, palette) = parse_omarchy_palette(&contents, fallback_appearance)?;
    let source_label = match theme_name {
        Some(name) => format!("Omarchy ({name})"),
        None => "Omarchy".into(),
    };
    Ok(ResolvedTheme {
        preference: ThemePreference::Omarchy,
        appearance,
        palette,
        source_label,
        warning: None,
    })
}

/// Summary entry for a discovered local custom `.toml` theme file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomThemeEntry {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub appearance: Option<ThemeAppearance>,
    pub error: Option<String>,
}

/// Built-in sample TOML theme (`tokyo-night.toml`) meeting WCAG AA (`>= 4.5:1`) contrast.
pub fn sample_custom_theme_toml() -> &'static str {
    r##"# Quarry Custom Theme (local TOML)
# Place .toml files in ~/.config/quarry/themes/ (or %APPDATA%\quarry\themes\ on Windows).
# Every text/surface pair is validated against WCAG AA (>= 4.5:1 contrast).
name = "Tokyo Night"
appearance = "dark"

[colors]
canvas = "#1a1b26"
chrome = "#16161e"
zebra = "#1f2335"
grid_line = "#292e42"
header_fill = "#16161e"
text = "#c0caf5"
text_secondary = "#a9b1d6"
accent = "#7aa2f7"
selection = "#283457"
selection_strong = "#7aa2f7"
on_accent = "#15161e"
accent_text = "#7aa2f7"
error_text = "#f7768e"
warning_text = "#e0af68"
success_text = "#9ece6a"
semantic_number = "#7aa2f7"
semantic_boolean = "#9ece6a"
semantic_date = "#bb9af7"
semantic_null = "#a9b1d6"
"##
}

/// Parses and validates a local custom TOML theme document.
///
/// Requires at minimum `canvas` (or `background`) and `text` (or `foreground`). Omitted
/// roles are derived cleanly with WCAG AA contrast, while explicitly supplied colors are
/// used verbatim and strictly validated against `>= 4.5:1` contrast (never silently altered).
pub fn parse_custom_theme_toml(
    id: &str,
    content: &str,
) -> Result<(String, ThemeAppearance, Palette), String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Root,
        Colors,
    }

    let mut section = Section::Root;
    let mut seen_colors_section = false;
    let mut seen_name = false;
    let mut name: Option<String> = None;
    let mut appearance_override: Option<ThemeAppearance> = None;
    let mut colors: BTreeMap<String, Rgba> = BTreeMap::new();

    for (line_idx, raw_line) in content.lines().enumerate() {
        let line_no = line_idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            let (header_part, comment_rest) = match rest.find(']') {
                Some(end) => (&rest[..end], rest[end + 1..].trim()),
                None => {
                    return Err(format!(
                        "Custom theme `{id}` line {line_no}: unclosed TOML section header."
                    ));
                }
            };
            if !comment_rest.is_empty() && !comment_rest.starts_with('#') {
                return Err(format!(
                    "Custom theme `{id}` line {line_no}: unexpected trailing tokens after section header."
                ));
            }
            match header_part.trim().to_ascii_lowercase().as_str() {
                "colors" => {
                    if seen_colors_section {
                        return Err(format!(
                            "Custom theme `{id}` line {line_no}: duplicate `[colors]` section."
                        ));
                    }
                    seen_colors_section = true;
                    section = Section::Colors;
                }
                other => {
                    return Err(format!(
                        "Custom theme `{id}` line {line_no}: unsupported section `[{other}]` (expected `[colors]`)."
                    ));
                }
            }
            continue;
        }

        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            return Err(format!(
                "Custom theme `{id}` line {line_no}: expected `key = value`."
            ));
        };
        let key = raw_key.trim().to_ascii_lowercase();
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(format!(
                "Custom theme `{id}` line {line_no}: invalid key `{}`.",
                raw_key.trim()
            ));
        }

        let parsed_val = parse_strict_toml_string_value(raw_val.trim())
            .map_err(|reason| format!("Custom theme `{id}` line {line_no} (`{key}`): {reason}"))?;

        if section == Section::Root && key == "name" {
            if seen_name {
                return Err(format!(
                    "Custom theme `{id}` line {line_no}: duplicate `name` key."
                ));
            }
            seen_name = true;
            let cleaned: String = parsed_val
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            if !cleaned.is_empty() {
                name = Some(cleaned);
            }
            continue;
        }
        if section == Section::Root && (key == "appearance" || key == "mode") {
            if appearance_override.is_some() {
                return Err(format!(
                    "Custom theme `{id}` line {line_no}: duplicate `appearance` key."
                ));
            }
            appearance_override = Some(match parsed_val.trim().to_ascii_lowercase().as_str() {
                "light" => ThemeAppearance::Light,
                "dark" => ThemeAppearance::Dark,
                other => {
                    return Err(format!(
                        "Custom theme `{id}` line {line_no}: invalid appearance `{other}` (expected \"light\" or \"dark\")."
                    ));
                }
            });
            continue;
        }

        let canonical_key = match key.as_str() {
            "canvas" | "background" => "canvas",
            "text" | "foreground" => "text",
            "chrome" => "chrome",
            "separator" => "separator",
            "zebra" => "zebra",
            "grid_line" => "grid_line",
            "header_fill" => "header_fill",
            "text_secondary" => "text_secondary",
            "text_tertiary" => "text_tertiary",
            "hover" => "hover",
            "pressed" => "pressed",
            "control" => "control",
            "control_border" => "control_border",
            "accent" => "accent",
            "selection" => "selection",
            "selection_strong" => "selection_strong",
            "on_accent" => "on_accent",
            "accent_text" => "accent_text",
            "error_text" => "error_text",
            "error_fill" => "error_fill",
            "warning_text" => "warning_text",
            "warning_fill" => "warning_fill",
            "success_text" => "success_text",
            "mark" => "mark",
            "indicator_fill" => "indicator_fill",
            "indicator_stroke" => "indicator_stroke",
            "semantic_number" => "semantic_number",
            "semantic_boolean" => "semantic_boolean",
            "semantic_timestamp" | "semantic_date" => "semantic_timestamp",
            "semantic_null" => "semantic_null",
            unknown => {
                return Err(format!(
                    "Custom theme `{id}` line {line_no}: unknown color key `{unknown}`."
                ));
            }
        };

        let rgba = parse_hex_color(&parsed_val).ok_or_else(|| {
            format!(
                "Custom theme `{id}` line {line_no}: invalid hex color `{parsed_val}` for `{key}` (expected `#RRGGBB`)."
            )
        })?;
        if colors.insert(canonical_key.to_owned(), rgba).is_some() {
            return Err(format!(
                "Custom theme `{id}` line {line_no}: duplicate color key `{canonical_key}`."
            ));
        }
    }

    let display_name = name.unwrap_or_else(|| id.to_owned());
    let canvas = colors.get("canvas").copied().ok_or_else(|| {
        format!(
            "Custom theme `{display_name}` is missing required color `canvas` (or `background`)."
        )
    })?;
    let text = colors.get("text").copied().ok_or_else(|| {
        format!("Custom theme `{display_name}` is missing required color `text` (or `foreground`).")
    })?;

    let primary_ratio = contrast_ratio(text, canvas);
    if primary_ratio < 4.5 {
        return Err(format!(
            "Custom theme `{display_name}` failed WCAG AA contrast: text on canvas is {primary_ratio:.2}:1 (minimum 4.5:1 required)."
        ));
    }

    let appearance = appearance_override.unwrap_or_else(|| {
        if relative_luminance(canvas) < 0.25 {
            ThemeAppearance::Dark
        } else {
            ThemeAppearance::Light
        }
    });
    let base = appearance.fallback_palette();
    let is_dark = appearance == ThemeAppearance::Dark;

    let derive_surface_preserving_text = |candidate: Rgba| -> Rgba {
        if contrast_ratio(text, candidate) >= 4.5 {
            candidate
        } else {
            canvas
        }
    };

    let chrome = colors.get("chrome").copied().unwrap_or_else(|| {
        let candidate = if is_dark {
            canvas.blend(Rgba::rgb(0, 0, 0), 0.18)
        } else {
            canvas.blend(Rgba::rgb(0, 0, 0), 0.04)
        };
        derive_surface_preserving_text(candidate)
    });
    let lighter = if is_dark {
        canvas.blend(text, 0.08)
    } else {
        canvas.blend(Rgba::rgb(255, 255, 255), 0.08)
    };
    let muted = canvas.blend(text, 0.28);
    let accent = colors
        .get("accent")
        .or_else(|| colors.get("selection_strong"))
        .copied()
        .unwrap_or(base.selection_strong);

    let zebra = colors.get("zebra").copied().unwrap_or_else(|| {
        derive_surface_preserving_text(canvas.blend(lighter, if is_dark { 0.35 } else { 0.55 }))
    });
    let header_fill = colors
        .get("header_fill")
        .copied()
        .unwrap_or_else(|| derive_surface_preserving_text(canvas.blend(chrome, 0.65)));
    let separator = colors
        .get("separator")
        .copied()
        .unwrap_or_else(|| canvas.blend(muted, 0.45));
    let grid_line = colors
        .get("grid_line")
        .copied()
        .unwrap_or_else(|| canvas.blend(muted, 0.24));
    let hover = colors
        .get("hover")
        .copied()
        .unwrap_or_else(|| derive_surface_preserving_text(canvas.blend(lighter, 0.75)));
    let pressed = colors
        .get("pressed")
        .copied()
        .unwrap_or_else(|| derive_surface_preserving_text(canvas.blend(muted, 0.45)));
    let control = colors.get("control").copied().unwrap_or_else(|| {
        let candidate = if is_dark { lighter } else { canvas };
        derive_surface_preserving_text(candidate)
    });
    let control_border = colors
        .get("control_border")
        .copied()
        .unwrap_or_else(|| canvas.blend(muted, 0.60));
    let selection = colors.get("selection").copied().unwrap_or_else(|| {
        let candidate = canvas.blend(accent, if is_dark { 0.24 } else { 0.20 });
        if contrast_ratio(text, candidate) >= 4.5 {
            candidate
        } else {
            derive_surface_preserving_text(canvas.blend(accent, 0.14))
        }
    });
    let selection_strong = colors.get("selection_strong").copied().unwrap_or(accent);
    let on_accent = colors.get("on_accent").copied().unwrap_or_else(|| {
        let candidate = ensure_contrast(base.on_accent, selection_strong, canvas, 4.5);
        if contrast_ratio(candidate, selection_strong) >= 4.5 {
            candidate
        } else {
            let black = Rgba::rgb(0, 0, 0);
            let white = Rgba::rgb(255, 255, 255);
            if contrast_ratio(black, selection_strong) >= contrast_ratio(white, selection_strong) {
                black
            } else {
                white
            }
        }
    });
    let accent_text = colors
        .get("accent_text")
        .copied()
        .unwrap_or_else(|| ensure_contrast_all(accent, &[canvas, chrome, header_fill], text, 4.5));

    let text_secondary = colors.get("text_secondary").copied().unwrap_or_else(|| {
        ensure_contrast_all(
            canvas.blend(text, 0.72),
            &[canvas, chrome, header_fill, control],
            text,
            4.5,
        )
    });
    let text_tertiary = colors
        .get("text_tertiary")
        .copied()
        .unwrap_or_else(|| canvas.blend(text, 0.45));

    let raw_error = colors.get("error_text").copied().unwrap_or(base.error_text);
    let error_fill = colors.get("error_fill").copied().unwrap_or_else(|| {
        derive_surface_preserving_text(canvas.blend(raw_error, if is_dark { 0.18 } else { 0.12 }))
    });
    let error_text = colors.get("error_text").copied().unwrap_or_else(|| {
        ensure_contrast_all(raw_error, &[error_fill, canvas, chrome], text, 4.5)
    });

    let raw_warning = colors
        .get("warning_text")
        .copied()
        .unwrap_or(base.warning_text);
    let warning_fill = colors.get("warning_fill").copied().unwrap_or_else(|| {
        derive_surface_preserving_text(canvas.blend(raw_warning, if is_dark { 0.18 } else { 0.14 }))
    });
    let warning_text = colors.get("warning_text").copied().unwrap_or_else(|| {
        ensure_contrast_all(raw_warning, &[warning_fill, canvas, chrome], text, 4.5)
    });

    let success_text = colors
        .get("success_text")
        .copied()
        .unwrap_or_else(|| ensure_contrast_all(base.success_text, &[canvas, chrome], text, 4.5));

    let mark = colors.get("mark").copied().unwrap_or(text_tertiary);
    let indicator_fill = colors
        .get("indicator_fill")
        .copied()
        .unwrap_or(base.indicator_fill);
    let indicator_stroke = colors
        .get("indicator_stroke")
        .copied()
        .unwrap_or_else(|| indicator_fill.blend(text, 0.4));

    let cell_surfaces = [canvas, zebra, selection];
    let semantic_number = colors
        .get("semantic_number")
        .copied()
        .unwrap_or_else(|| ensure_contrast_all(base.semantic_number, &cell_surfaces, text, 4.5));
    let semantic_boolean = colors
        .get("semantic_boolean")
        .copied()
        .unwrap_or_else(|| ensure_contrast_all(base.semantic_boolean, &cell_surfaces, text, 4.5));
    let semantic_timestamp = colors
        .get("semantic_timestamp")
        .copied()
        .unwrap_or_else(|| ensure_contrast_all(base.semantic_timestamp, &cell_surfaces, text, 4.5));
    let semantic_null = colors
        .get("semantic_null")
        .copied()
        .unwrap_or_else(|| ensure_contrast_all(text_secondary, &cell_surfaces, text, 4.5));

    let palette = Palette {
        chrome,
        separator,
        canvas,
        zebra,
        grid_line,
        header_fill,
        text,
        text_secondary,
        text_tertiary,
        hover,
        pressed,
        control,
        control_border,
        selection,
        selection_strong,
        on_accent,
        accent_text,
        error_text,
        error_fill,
        warning_text,
        warning_fill,
        success_text,
        mark,
        indicator_fill,
        indicator_stroke,
        semantic_number,
        semantic_boolean,
        semantic_timestamp,
        semantic_null,
    };

    if let Err((pair_label, ratio)) = validate_palette_wcag_aa(&palette) {
        return Err(format!(
            "Custom theme `{display_name}` failed WCAG AA contrast: {pair_label} is {ratio:.2}:1 (minimum 4.5:1 required)."
        ));
    }

    Ok((display_name, appearance, palette))
}

fn parse_toml_unicode_escape(
    chars: &mut std::str::Chars<'_>,
    digits: usize,
) -> Result<char, String> {
    let mut hex = String::with_capacity(digits);
    for _ in 0..digits {
        let Some(c) = chars.next() else {
            return Err(format!(
                "truncated Unicode escape (expected {digits} hex digits)."
            ));
        };
        if !c.is_ascii_hexdigit() {
            return Err(format!("invalid hex digit `{c}` in Unicode escape."));
        }
        hex.push(c);
    }
    let code =
        u32::from_str_radix(&hex, 16).map_err(|_| "invalid Unicode escape value.".to_owned())?;
    char::from_u32(code).ok_or_else(|| format!("invalid Unicode scalar `U+{hex}`."))
}

fn is_prohibited_toml_raw_char(ch: char) -> bool {
    matches!(ch, '\u{0000}'..='\u{0008}' | '\u{000A}'..='\u{001F}' | '\u{007F}')
}

fn parse_strict_toml_string_value(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("missing value.".into());
    }
    if let Some(rest) = raw.strip_prefix('"') {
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
        let trailing = chars.as_str().trim();
        if !trailing.is_empty() && !trailing.starts_with('#') {
            return Err("unexpected trailing tokens after string value.".into());
        }
        return Ok(out);
    }
    if let Some(rest) = raw.strip_prefix('\'') {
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
        let trailing = rest[end + 1..].trim();
        if !trailing.is_empty() && !trailing.starts_with('#') {
            return Err("unexpected trailing tokens after string value.".into());
        }
        return Ok(val.to_owned());
    }
    Err("expected a quoted TOML string (`\"...\"` or `'...'`).".into())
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

fn read_contained_custom_theme_file(themes_dir: &Path, id: &str) -> Result<String, String> {
    if !is_valid_custom_theme_id(id) {
        return Err(format!("Invalid custom theme identifier `{id}`."));
    }
    if !themes_dir.is_absolute() {
        return Err("Custom themes directory path is not absolute.".into());
    }
    let root = quarry_core::ContainedDir::open_directory(themes_dir).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!(
                "Custom theme `{id}` was not found (themes directory {} does not exist).",
                themes_dir.display()
            )
        } else {
            format!(
                "Could not open custom themes directory {}: {error}",
                themes_dir.display()
            )
        }
    })?;
    let file_name = format!("{id}.toml");
    let file = root
        .open_regular_file(Path::new(&file_name))
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "Custom theme `{id}` ({}) was not found.",
                    themes_dir.join(&file_name).display()
                )
            } else if is_symlink_or_nonregular_io_error(&error) {
                format!(
                    "Refused to load custom theme `{id}`: {} must be a regular non-symlink file inside {}.",
                    file_name,
                    themes_dir.display()
                )
            } else {
                format!(
                    "Could not open custom theme `{id}` ({}): {error}",
                    themes_dir.join(&file_name).display()
                )
            }
        })?;
    let meta = file
        .metadata()
        .map_err(|error| format!("Could not inspect custom theme `{id}`: {error}"))?;
    if !meta.is_file() {
        return Err(format!("Custom theme `{id}` is not a regular file."));
    }
    if meta.len() > MAX_CUSTOM_THEME_BYTES {
        return Err(format!(
            "Custom theme `{id}` exceeds the {} KiB safety limit.",
            MAX_CUSTOM_THEME_BYTES / 1024
        ));
    }
    let mut raw = Vec::new();
    file.take(MAX_CUSTOM_THEME_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|error| format!("Could not read custom theme `{id}`: {error}"))?;
    if raw.len() as u64 > MAX_CUSTOM_THEME_BYTES {
        return Err(format!(
            "Custom theme `{id}` exceeds the {} KiB safety limit.",
            MAX_CUSTOM_THEME_BYTES / 1024
        ));
    }
    String::from_utf8(raw).map_err(|_| format!("Custom theme `{id}` is not valid UTF-8."))
}

/// Loads and validates a local custom TOML theme `id` from `themes_dir` with strict
/// non-symlink containment, 64 KiB cap, and WCAG AA (`>= 4.5:1`) contrast validation.
pub fn load_custom_theme(themes_dir: &Path, id: &str) -> Result<ResolvedTheme, String> {
    let content = read_contained_custom_theme_file(themes_dir, id)?;
    let (name, appearance, palette) = parse_custom_theme_toml(id, &content)?;
    Ok(ResolvedTheme {
        preference: ThemePreference::Custom(id.to_owned()),
        appearance,
        palette,
        source_label: format!("Custom ({name})"),
        warning: None,
    })
}

const MAX_CUSTOM_THEME_SCAN_ENTRIES: usize = MAX_CUSTOM_THEMES * 32;

/// Outcome of scanning a local custom themes directory, preserving actionable directory-access
/// or incomplete-scan warnings separately from a normal missing-directory first-run state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomThemeDiscovery {
    pub entries: Vec<CustomThemeEntry>,
    pub warning: Option<String>,
}

fn same_underlying_theme_file(dir: &quarry_core::ContainedDir, a: &str, b: &str) -> bool {
    let Ok(fa) = dir.open_regular_file(Path::new(&format!("{a}.toml"))) else {
        return false;
    };
    let Ok(fb) = dir.open_regular_file(Path::new(&format!("{b}.toml"))) else {
        return false;
    };
    let (Ok(ma), Ok(mb)) = (fa.metadata(), fb.metadata()) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ma.dev() == mb.dev() && ma.ino() == mb.ino()
    }
    #[cfg(not(unix))]
    {
        a.eq_ignore_ascii_case(b)
            && ma.len() == mb.len()
            && ma.modified().ok() == mb.modified().ok()
    }
}

fn entry_from_load_result(
    themes_dir: &Path,
    id: String,
    result: Result<&ResolvedTheme, &str>,
) -> CustomThemeEntry {
    let path = themes_dir.join(format!("{id}.toml"));
    match result {
        Ok(resolved) => {
            let display = resolved
                .source_label
                .strip_prefix("Custom (")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or(&id)
                .to_owned();
            CustomThemeEntry {
                id,
                name: display,
                path,
                appearance: Some(resolved.appearance),
                error: None,
            }
        }
        Err(error) => CustomThemeEntry {
            name: id.clone(),
            id,
            path,
            appearance: None,
            error: Some(error.to_owned()),
        },
    }
}

/// Scans up to [`MAX_CUSTOM_THEMES`] lowercase `.toml` theme files inside `themes_dir`,
/// validating each one, deduplicating case-only renames on case-insensitive volumes, optionally
/// reusing `preloaded_active` for `active_id` so Reload never disagrees between the active
/// palette and its list row, and reporting directory-access or incomplete-scan warnings.
pub fn discover_custom_themes(
    themes_dir: &Path,
    active_id: Option<&str>,
    preloaded_active: Option<&Result<ResolvedTheme, String>>,
) -> CustomThemeDiscovery {
    use std::collections::BTreeSet;

    let dir = match quarry_core::ContainedDir::open_directory(themes_dir) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return CustomThemeDiscovery {
                entries: Vec::new(),
                warning: None,
            };
        }
        Err(err) => {
            let msg = if is_symlink_or_nonregular_io_error(&err) {
                format!(
                    "Refused to list custom themes directory {}: path must be a real non-symlink directory.",
                    themes_dir.display()
                )
            } else {
                format!(
                    "Could not open custom themes directory {}: {err}",
                    themes_dir.display()
                )
            };
            return CustomThemeDiscovery {
                entries: Vec::new(),
                warning: Some(msg),
            };
        }
    };
    let read_dir = match std::fs::read_dir(dir.path()) {
        Ok(rd) => rd,
        Err(err) => {
            return CustomThemeDiscovery {
                entries: Vec::new(),
                warning: Some(format!(
                    "Could not read custom themes directory {}: {err}",
                    themes_dir.display()
                )),
            };
        }
    };

    let mut stems = BTreeSet::new();
    let mut had_entry_error = false;
    let mut scan_truncated = false;
    for (scanned, entry_res) in read_dir.enumerate() {
        if scanned >= MAX_CUSTOM_THEME_SCAN_ENTRIES {
            scan_truncated = true;
            break;
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => {
                had_entry_error = true;
                continue;
            }
        };
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        // Require lowercase `.toml` consistently so case-sensitive Linux filesystems
        // never mismatch discovered entries against `<id>.toml`.
        let Some(stem) = name_str.strip_suffix(".toml") else {
            continue;
        };
        if !is_valid_custom_theme_id(stem) {
            continue;
        }
        stems.insert(stem.to_owned());
        while stems.len() > MAX_CUSTOM_THEMES {
            let _ = stems.pop_last();
        }
    }

    let mut matched_active_stem: Option<String> = None;
    if let Some(active) = active_id
        && is_valid_custom_theme_id(active)
    {
        if stems.contains(active) {
            matched_active_stem = Some(active.to_owned());
        } else if let Some(alias) = stems
            .iter()
            .find(|s| s.eq_ignore_ascii_case(active) && same_underlying_theme_file(&dir, s, active))
            .cloned()
        {
            matched_active_stem = Some(alias);
        } else if preloaded_active.is_some_and(Result::is_ok)
            || dir
                .open_regular_file(Path::new(&format!("{active}.toml")))
                .is_ok()
        {
            if stems.len() >= MAX_CUSTOM_THEMES {
                let _ = stems.pop_last();
            }
            stems.insert(active.to_owned());
            matched_active_stem = Some(active.to_owned());
        }
    }

    let mut entries: Vec<CustomThemeEntry> = stems
        .into_iter()
        .map(|id| {
            if let (Some(active_match), Some(preloaded)) =
                (matched_active_stem.as_deref(), preloaded_active)
                && id == active_match
            {
                return entry_from_load_result(
                    themes_dir,
                    id,
                    preloaded.as_ref().map_err(String::as_str),
                );
            }
            match load_custom_theme(themes_dir, &id) {
                Ok(resolved) => entry_from_load_result(themes_dir, id, Ok(&resolved)),
                Err(error) => entry_from_load_result(themes_dir, id, Err(&error)),
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    let warning = if had_entry_error {
        Some(format!(
            "Some entries in {} could not be read; the custom theme list may be incomplete.",
            themes_dir.display()
        ))
    } else if scan_truncated {
        Some(format!(
            "Custom themes directory {} contains more than {MAX_CUSTOM_THEME_SCAN_ENTRIES} entries; only the first {MAX_CUSTOM_THEMES} themes were listed.",
            themes_dir.display()
        ))
    } else {
        None
    };

    CustomThemeDiscovery { entries, warning }
}

/// Lists up to [`MAX_CUSTOM_THEMES`] lowercase `.toml` theme files inside `themes_dir`,
/// validating each one and ensuring `active_id` (if valid and present) is always included.
pub fn list_custom_themes_with_active(
    themes_dir: &Path,
    active_id: Option<&str>,
) -> Vec<CustomThemeEntry> {
    discover_custom_themes(themes_dir, active_id, None).entries
}

/// Lists up to [`MAX_CUSTOM_THEMES`] lowercase `.toml` theme files inside `themes_dir`,
/// validating each one so the UI can show both ready-to-apply themes and clear errors.
pub fn list_custom_themes(themes_dir: &Path) -> Vec<CustomThemeEntry> {
    list_custom_themes_with_active(themes_dir, None)
}

fn ensure_contained_themes_dir(themes_dir: &Path) -> Result<quarry_core::ContainedDir, String> {
    quarry_core::ContainedDir::ensure_directory(themes_dir).map_err(|error| {
        if is_symlink_or_nonregular_io_error(&error) {
            format!(
                "Refused to write to custom themes directory {}: path must be a real non-symlink directory.",
                themes_dir.display()
            )
        } else {
            format!(
                "Could not prepare custom themes directory {}: {error}",
                themes_dir.display()
            )
        }
    })
}

fn count_existing_custom_themes_capped(themes_dir: &Path) -> Result<usize, String> {
    let read_dir = std::fs::read_dir(themes_dir).map_err(|error| {
        format!(
            "Could not inspect custom themes directory {} to verify capacity: {error}",
            themes_dir.display()
        )
    })?;
    let mut count = 0usize;
    for (scanned, entry_res) in read_dir.enumerate() {
        if scanned >= MAX_CUSTOM_THEME_SCAN_ENTRIES {
            return Err(format!(
                "Could not verify custom theme capacity in {}: directory contains more than {MAX_CUSTOM_THEME_SCAN_ENTRIES} entries.",
                themes_dir.display()
            ));
        }
        let entry = entry_res.map_err(|error| {
            format!(
                "Could not verify custom theme capacity in {}: {error}",
                themes_dir.display()
            )
        })?;
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let Some(stem) = name_str.strip_suffix(".toml") else {
            continue;
        };
        if is_valid_custom_theme_id(stem) {
            count += 1;
            if count >= MAX_CUSTOM_THEMES {
                return Ok(count);
            }
        }
    }
    Ok(count)
}

/// Creates a working sample custom theme (`tokyo-night.toml`) inside `themes_dir` using atomic
/// no-replace publication relative to a pinned non-symlink directory handle. Existing user
/// `tokyo-night.toml` files are never overwritten; instead they are validated and returned.
pub fn install_sample_custom_theme(themes_dir: &Path) -> Result<String, String> {
    let id = "tokyo-night";
    let dir = ensure_contained_themes_dir(themes_dir)?;
    let file_name = format!("{id}.toml");
    match dir.write_new_regular_file_atomically(&file_name, sample_custom_theme_toml().as_bytes()) {
        Ok(()) => Ok(id.to_owned()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            // Keep any existing user customization intact; validate it so errors surface cleanly.
            load_custom_theme(themes_dir, id)?;
            Ok(id.to_owned())
        }
        Err(err) => Err(format!(
            "Could not install sample custom theme `{id}`: {err}"
        )),
    }
}

fn sanitize_custom_theme_id(stem: &str) -> Option<String> {
    let mut out = String::new();
    for ch in stem.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else if ch.is_whitespace() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= MAX_CUSTOM_THEME_ID_LEN {
            break;
        }
    }
    let cleaned = out.trim_matches('.').trim_matches('-').to_owned();
    if is_valid_custom_theme_id(&cleaned) {
        Some(cleaned)
    } else {
        None
    }
}

/// Validates an external `.toml` theme file (non-symlink, `<= 64 KiB`, valid UTF-8, valid TOML,
/// and WCAG AA `>= 4.5:1` contrast) and atomically imports it into `themes_dir` without
/// following symlinks or overwriting an existing theme of the same name.
pub fn import_custom_theme_file(source: &Path, themes_dir: &Path) -> Result<String, String> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if !ext.eq_ignore_ascii_case("toml") {
        return Err("Custom theme files must use the `.toml` extension.".into());
    }
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let id = sanitize_custom_theme_id(stem).ok_or_else(|| {
        "Could not derive a valid custom theme name from the selected file.".to_owned()
    })?;

    let file = quarry_core::open_regular_file_nofollow(source).map_err(|error| {
        if is_symlink_or_nonregular_io_error(&error) {
            format!(
                "Refused to import {}: custom theme must be a regular non-symlink file.",
                source.display()
            )
        } else {
            format!("Could not open {}: {error}", source.display())
        }
    })?;
    let meta = file
        .metadata()
        .map_err(|error| format!("Could not inspect {}: {error}", source.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file.", source.display()));
    }
    if meta.len() > MAX_CUSTOM_THEME_BYTES {
        return Err(format!(
            "Custom theme file exceeds the {} KiB safety limit.",
            MAX_CUSTOM_THEME_BYTES / 1024
        ));
    }
    let mut raw = Vec::new();
    file.take(MAX_CUSTOM_THEME_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|error| format!("Could not read {}: {error}", source.display()))?;
    if raw.len() as u64 > MAX_CUSTOM_THEME_BYTES {
        return Err(format!(
            "Custom theme file exceeds the {} KiB safety limit.",
            MAX_CUSTOM_THEME_BYTES / 1024
        ));
    }
    let content =
        String::from_utf8(raw).map_err(|_| format!("{} is not valid UTF-8.", source.display()))?;
    // Strictly validate TOML syntax and WCAG AA contrast BEFORE touching `themes_dir`.
    parse_custom_theme_toml(&id, &content)?;

    let dir = ensure_contained_themes_dir(themes_dir)?;
    if count_existing_custom_themes_capped(dir.path())? >= MAX_CUSTOM_THEMES {
        return Err(format!(
            "Custom themes folder already contains the maximum of {MAX_CUSTOM_THEMES} themes. Remove an unused .toml file before importing another."
        ));
    }
    let file_name = format!("{id}.toml");
    match dir.write_new_regular_file_atomically(&file_name, content.as_bytes()) {
        Ok(()) => Ok(id),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "A custom theme named `{file_name}` already exists in {}. Rename the file before importing.",
            themes_dir.display()
        )),
        Err(err) => Err(format!("Could not import custom theme `{id}`: {err}")),
    }
}

/// Resolves a [`ThemePreference`] against the current system polarity, optional user home, and
/// optional explicit custom-themes directory.
pub fn resolve_theme_with_dirs(
    preference: ThemePreference,
    system_appearance: ThemeAppearance,
    home: Option<&Path>,
    custom_themes_dir: Option<&Path>,
) -> ResolvedTheme {
    match &preference {
        ThemePreference::System => ResolvedTheme {
            preference,
            appearance: system_appearance,
            palette: system_appearance.fallback_palette(),
            source_label: format!(
                "System ({})",
                match system_appearance {
                    ThemeAppearance::Light => "Light",
                    ThemeAppearance::Dark => "Dark",
                }
            ),
            warning: None,
        },
        ThemePreference::Light => ResolvedTheme {
            preference,
            appearance: ThemeAppearance::Light,
            palette: LIGHT,
            source_label: "Light".into(),
            warning: None,
        },
        ThemePreference::Dark => ResolvedTheme {
            preference,
            appearance: ThemeAppearance::Dark,
            palette: DARK,
            source_label: "Dark".into(),
            warning: None,
        },
        ThemePreference::Omarchy => {
            let result = match home {
                Some(h) => load_omarchy_theme_from_home(h, system_appearance),
                None => Err("Could not determine home directory for Omarchy theme sync.".into()),
            };
            match result {
                Ok(resolved) => resolved,
                Err(error) => ResolvedTheme {
                    preference,
                    appearance: system_appearance,
                    palette: system_appearance.fallback_palette(),
                    source_label: match system_appearance {
                        ThemeAppearance::Light => "Light (Omarchy fallback)".into(),
                        ThemeAppearance::Dark => "Dark (Omarchy fallback)".into(),
                    },
                    warning: Some(error),
                },
            }
        }
        ThemePreference::Custom(id) => {
            let owned_dir = custom_themes_dir
                .map(Path::to_path_buf)
                .or_else(|| home.and_then(custom_themes_dir_for_home));
            let result = match owned_dir.as_deref() {
                Some(dir) => load_custom_theme(dir, id),
                None => Err("Could not determine custom themes directory.".into()),
            };
            match result {
                Ok(resolved) => resolved,
                Err(error) => ResolvedTheme {
                    preference,
                    appearance: ThemeAppearance::Light,
                    palette: LIGHT,
                    source_label: "Light (Custom theme fallback)".into(),
                    warning: Some(error),
                },
            }
        }
    }
}

/// Resolves a [`ThemePreference`] against the current system polarity and optional user home.
pub fn resolve_theme(
    preference: ThemePreference,
    system_appearance: ThemeAppearance,
    home: Option<&Path>,
) -> ResolvedTheme {
    resolve_theme_with_dirs(preference, system_appearance, home, None)
}

/// Resolves a [`ThemePreference`] using the process's `HOME` / `XDG_CONFIG_HOME` environment variables.
pub fn resolve_theme_for_current_user(
    preference: ThemePreference,
    system_appearance: ThemeAppearance,
) -> ResolvedTheme {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let custom_dir = default_custom_themes_dir();
    resolve_theme_with_dirs(
        preference,
        system_appearance,
        home.as_deref(),
        custom_dir.as_deref(),
    )
}

const OMARCHY_EVENT_DEBOUNCE: Duration = Duration::from_millis(30);
const OMARCHY_EVENT_MAX_COALESCE: Duration = Duration::from_millis(150);
const OMARCHY_SWAP_GRACE_WINDOW: Duration = Duration::from_millis(400);
const OMARCHY_GRACE_RETRY_STEP: Duration = Duration::from_millis(60);

fn is_within_allowed_roots(canonical: &Path, allowed_canon: &[PathBuf]) -> bool {
    allowed_canon.iter().any(|base| canonical.starts_with(base))
}

fn watch_dangling_symlink_ancestor(
    link_path: &Path,
    allowed_canon: &[PathBuf],
    paths: &mut std::collections::BTreeSet<PathBuf>,
) {
    if !std::fs::symlink_metadata(link_path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return;
    }
    let Ok(link_target) = std::fs::read_link(link_path) else {
        return;
    };
    let target_path = if link_target.is_absolute() {
        link_target
    } else if let Some(link_dir) = link_path.parent() {
        link_dir.join(link_target)
    } else {
        return;
    };
    // Walk up from the dangling symlink's target parent to the nearest existing allowlisted
    // directory so recreating the target directory or file wakes the watcher cleanly.
    let mut ancestor = target_path.parent();
    while let Some(dir) = ancestor {
        if let Ok(resolved_dir) = std::fs::canonicalize(dir)
            && resolved_dir.is_dir()
            && is_within_allowed_roots(&resolved_dir, allowed_canon)
        {
            paths.insert(resolved_dir);
            break;
        }
        ancestor = dir.parent();
    }
}

fn omarchy_watch_paths(home: &Path) -> Vec<PathBuf> {
    use std::collections::BTreeSet;

    if !home.is_absolute() {
        return Vec::new();
    }
    let Ok(canon_home) = std::fs::canonicalize(home) else {
        return Vec::new();
    };
    let allowed_canon = omarchy_allowed_roots(&canon_home);
    let mut paths = BTreeSet::new();

    for root in omarchy_allowed_roots(home) {
        if let Ok(resolved_root) = std::fs::canonicalize(&root) {
            if !allowed_canon.contains(&resolved_root) {
                continue;
            }
            paths.insert(resolved_root.clone());
            let current = resolved_root.join("current");
            if let Ok(resolved_current) = std::fs::canonicalize(&current) {
                if resolved_current.is_dir()
                    && is_within_allowed_roots(&resolved_current, &allowed_canon)
                {
                    paths.insert(resolved_current.clone());
                    if let Some(parent) = resolved_current.parent()
                        && parent.is_dir()
                        && is_within_allowed_roots(parent, &allowed_canon)
                    {
                        paths.insert(parent.to_path_buf());
                    }
                    let theme = resolved_current.join("theme");
                    if let Ok(resolved_theme) = std::fs::canonicalize(&theme) {
                        if resolved_theme.is_dir()
                            && is_within_allowed_roots(&resolved_theme, &allowed_canon)
                        {
                            paths.insert(resolved_theme.clone());
                            if let Some(parent) = resolved_theme.parent()
                                && parent.is_dir()
                                && is_within_allowed_roots(parent, &allowed_canon)
                            {
                                paths.insert(parent.to_path_buf());
                            }
                        }
                    } else {
                        watch_dangling_symlink_ancestor(&theme, &allowed_canon, &mut paths);
                    }
                }
            } else {
                watch_dangling_symlink_ancestor(&current, &allowed_canon, &mut paths);
            }
        } else if std::fs::symlink_metadata(&root).is_err() {
            // Walk up to the nearest existing ancestor inside `canon_home` so newly created
            // parents (e.g. `~/.local/state` appearing later) still wake the watcher.
            let mut ancestor = root.parent();
            while let Some(dir) = ancestor {
                if let Ok(resolved_parent) = std::fs::canonicalize(dir)
                    && resolved_parent.is_dir()
                    && resolved_parent.starts_with(&canon_home)
                {
                    paths.insert(resolved_parent);
                    break;
                }
                if dir == home {
                    break;
                }
                ancestor = dir.parent();
            }
        }
    }

    // Also watch the canonical parent directory of any allowlisted symlinked `colors.toml`,
    // `theme.name`, or `theme.generation` target so direct edits, deletions, or atomic renames
    // in another allowlisted Omarchy root (e.g. `~/.local/share/omarchy/themes/custom/`) wake
    // immediately—including recovery when a symlinked target file is temporarily missing.
    for candidate in omarchy_candidate_color_files(home)
        .into_iter()
        .chain(omarchy_candidate_name_files(home))
        .chain(omarchy_candidate_generation_files(home))
    {
        if let Ok(resolved) = std::fs::canonicalize(&candidate) {
            if is_within_allowed_roots(&resolved, &allowed_canon)
                && let Some(parent) = resolved.parent()
                && parent.is_dir()
                && is_within_allowed_roots(parent, &allowed_canon)
            {
                paths.insert(parent.to_path_buf());
            }
        } else {
            watch_dangling_symlink_ancestor(&candidate, &allowed_canon, &mut paths);
        }
    }

    paths.into_iter().collect()
}

/// Event-driven background watcher for live Omarchy theme changes.
///
/// Uses Linux `inotify` (via [`quarry_core::DirectoryWatch`]) so idle windows wake zero times per
/// second, rebinds watches across `omarchy-theme-set`'s `rm -rf current/theme && mv` swap, and
/// retains the last good Omarchy palette across the brief mid-swap gap before falling back.
/// If `inotify` cannot be initialized, falls back automatically to bounded polling.
pub struct OmarchyThemeWatcher {
    pending: Arc<Mutex<Option<ResolvedTheme>>>,
    system_appearance: Arc<Mutex<ThemeAppearance>>,
    wakeup: Option<quarry_core::DirectoryWatchWakeup>,
    handle: Option<JoinHandle<()>>,
}

impl OmarchyThemeWatcher {
    pub fn start(
        home: PathBuf,
        system_appearance: ThemeAppearance,
        initial_theme: ResolvedTheme,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let pending = Arc::new(Mutex::new(None));
        let shared_appearance = Arc::new(Mutex::new(system_appearance));
        let mut watch = quarry_core::DirectoryWatch::new()
            .unwrap_or_else(quarry_core::DirectoryWatch::new_polling);
        let wakeup = watch.wakeup_handle();
        let worker_pending = Arc::clone(&pending);
        let worker_appearance = Arc::clone(&shared_appearance);
        let handle = thread::Builder::new()
            .name("quarry-omarchy-theme".into())
            .spawn(move || {
                let mut last_published = initial_theme;
                let mut grace_deadline: Option<Instant> = None;
                let reconcile =
                    |last_published: &mut ResolvedTheme, grace_deadline: &mut Option<Instant>| {
                        let appearance = *worker_appearance.lock().unwrap();
                        let resolved =
                            resolve_theme(ThemePreference::Omarchy, appearance, Some(&home));
                        if resolved.warning.is_none() {
                            *grace_deadline = None;
                            if resolved != *last_published {
                                *worker_pending.lock().unwrap() = Some(resolved.clone());
                                *last_published = resolved;
                                on_change();
                            }
                        } else if last_published.warning.is_none() {
                            // Retain the last good palette across `omarchy-theme-set`'s brief
                            // `rm -rf current/theme && mv` gap before surfacing a fallback warning.
                            let now = Instant::now();
                            let deadline = *grace_deadline
                                .get_or_insert_with(|| now + OMARCHY_SWAP_GRACE_WINDOW);
                            if now >= deadline {
                                *grace_deadline = None;
                                if resolved != *last_published {
                                    *worker_pending.lock().unwrap() = Some(resolved.clone());
                                    *last_published = resolved;
                                    on_change();
                                }
                            }
                        } else {
                            *grace_deadline = None;
                            if resolved != *last_published {
                                *worker_pending.lock().unwrap() = Some(resolved.clone());
                                *last_published = resolved;
                                on_change();
                            }
                        }
                    };

                // Register initial watches and immediately reconcile once so any theme switch
                // landing between initial resolution and `inotify_add_watch` is never missed.
                let mut watched = watch.sync_paths(&omarchy_watch_paths(&home));
                reconcile(&mut last_published, &mut grace_deadline);

                loop {
                    let timeout = if let Some(deadline) = grace_deadline {
                        Some(
                            deadline
                                .saturating_duration_since(Instant::now())
                                .min(OMARCHY_GRACE_RETRY_STEP)
                                .max(Duration::from_millis(10)),
                        )
                    } else if watch.is_event_driven() {
                        if watched > 0 && !watch.has_incomplete_watches() {
                            None
                        } else if watch.has_incomplete_watches() {
                            Some(Duration::from_secs(1))
                        } else {
                            Some(Duration::from_secs(5))
                        }
                    } else {
                        Some(Duration::from_secs(1))
                    };

                    match watch.wait(timeout) {
                        quarry_core::DirectoryWatchEvent::Stopped => return,
                        quarry_core::DirectoryWatchEvent::Changed => {
                            let _ = watch.sync_paths(&omarchy_watch_paths(&home));
                            let coalesce_deadline = Instant::now() + OMARCHY_EVENT_MAX_COALESCE;
                            loop {
                                let remaining =
                                    coalesce_deadline.saturating_duration_since(Instant::now());
                                if remaining.is_zero() {
                                    break;
                                }
                                match watch.wait(Some(remaining.min(OMARCHY_EVENT_DEBOUNCE))) {
                                    quarry_core::DirectoryWatchEvent::Stopped => return,
                                    quarry_core::DirectoryWatchEvent::Changed => {
                                        let _ = watch.sync_paths(&omarchy_watch_paths(&home));
                                    }
                                    quarry_core::DirectoryWatchEvent::Timeout => break,
                                }
                            }
                        }
                        quarry_core::DirectoryWatchEvent::Timeout => {}
                    }

                    watched = watch.sync_paths(&omarchy_watch_paths(&home));
                    reconcile(&mut last_published, &mut grace_deadline);
                }
            })
            .ok();

        Self {
            pending,
            system_appearance: shared_appearance,
            wakeup: Some(wakeup),
            handle,
        }
    }

    /// Updates the fallback system polarity used if the Omarchy theme fails to resolve and wakes
    /// the watcher so polarity changes flow through the same grace window and `last_published` state.
    pub fn set_system_appearance(&self, appearance: ThemeAppearance) {
        let changed = {
            let mut slot = self.system_appearance.lock().unwrap();
            if *slot == appearance {
                false
            } else {
                *slot = appearance;
                true
            }
        };
        if changed && let Some(wakeup) = &self.wakeup {
            wakeup.signal_refresh();
        }
    }

    /// Returns and clears the latest resolved theme change observed off-thread, if any.
    pub fn take_update(&self) -> Option<ResolvedTheme> {
        self.pending.lock().unwrap().take()
    }
}

impl Drop for OmarchyThemeWatcher {
    fn drop(&mut self) {
        if let Some(wakeup) = self.wakeup.take() {
            wakeup.signal_stop();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn parse_hex_color(value: &str) -> Option<Rgba> {
    let raw = value.trim().trim_matches('"').trim_matches('\'');
    let hex = raw
        .strip_prefix('#')
        .or_else(|| raw.strip_prefix("0x"))
        .or_else(|| raw.strip_prefix("0X"))?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Rgba::rgb(r, g, b))
}

fn parse_toml_kv(content: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in content.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let mut val = v.trim();
        // Strip inline `# comment` only when outside quotes.
        if let Some(rest) = val.strip_prefix('"') {
            if let Some(end) = rest.find('"') {
                val = &rest[..end];
            }
        } else if let Some(rest) = val.strip_prefix('\'') {
            if let Some(end) = rest.find('\'') {
                val = &rest[..end];
            }
        } else {
            if let Some((before_comment, _)) = val.split_once('#') {
                line = before_comment.trim();
                val = line;
            }
        }
        if !key.is_empty() && !val.is_empty() {
            map.insert(key, val.trim().to_owned());
        }
    }
    map
}

fn ensure_contrast(fg: Rgba, bg: Rgba, fallback: Rgba, min_ratio: f64) -> Rgba {
    if contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    if contrast_ratio(fallback, bg) >= min_ratio {
        return fallback;
    }
    let white = Rgba::rgb(250, 250, 250);
    let black = Rgba::rgb(18, 18, 18);
    if contrast_ratio(white, bg) >= contrast_ratio(black, bg) {
        white
    } else {
        black
    }
}

fn ensure_contrast_all(fg: Rgba, surfaces: &[Rgba], fallback: Rgba, min_ratio: f64) -> Rgba {
    let passes = |color: Rgba| {
        surfaces
            .iter()
            .all(|&bg| contrast_ratio(color, bg) >= min_ratio)
    };
    if passes(fg) {
        return fg;
    }
    for step in 1..=8 {
        let blended = fg.blend(fallback, step as f32 / 8.0);
        if passes(blended) {
            return blended;
        }
    }
    if passes(fallback) {
        return fallback;
    }
    let white = Rgba::rgb(250, 250, 250);
    let black = Rgba::rgb(18, 18, 18);
    let min_white = surfaces
        .iter()
        .map(|&bg| contrast_ratio(white, bg))
        .fold(f64::INFINITY, f64::min);
    let min_black = surfaces
        .iter()
        .map(|&bg| contrast_ratio(black, bg))
        .fold(f64::INFINITY, f64::min);
    if min_white >= min_black { white } else { black }
}

fn parse_omarchy_palette(
    content: &str,
    fallback_appearance: ThemeAppearance,
) -> Result<(ThemeAppearance, Palette), String> {
    let kv = parse_toml_kv(content);
    let color = |keys: &[&str]| -> Option<Rgba> {
        keys.iter()
            .find_map(|k| kv.get(*k).and_then(|v| parse_hex_color(v)))
    };

    let background = color(&["background", "color0"])
        .ok_or_else(|| "Omarchy theme file is missing a valid `background` color.".to_owned())?;
    let foreground = color(&["foreground", "bright_foreground", "color7", "color15"])
        .ok_or_else(|| "Omarchy theme file is missing a valid `foreground` color.".to_owned())?;

    if contrast_ratio(foreground, background) < 4.5 {
        return Err(
            "Omarchy theme foreground/background contrast is below WCAG AA (4.5:1); falling back."
                .into(),
        );
    }

    let appearance = match kv.get("mode").map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("light") => ThemeAppearance::Light,
        Some("dark") => ThemeAppearance::Dark,
        _ => {
            if relative_luminance(background) < 0.25 {
                ThemeAppearance::Dark
            } else if relative_luminance(background) > 0.45 {
                ThemeAppearance::Light
            } else {
                fallback_appearance
            }
        }
    };
    let base = appearance.fallback_palette();
    let is_dark = appearance == ThemeAppearance::Dark;

    let canvas = background;
    let chrome = color(&["dark_background", "darker_background"]).unwrap_or_else(|| {
        if is_dark {
            canvas.blend(Rgba::rgb(0, 0, 0), 0.18)
        } else {
            canvas.blend(Rgba::rgb(0, 0, 0), 0.04)
        }
    });
    let fallback_lighter = if is_dark {
        canvas.blend(foreground, 0.08)
    } else {
        canvas.blend(Rgba::rgb(255, 255, 255), 0.08)
    };
    let raw_lighter = color(&["lighter_background"]).unwrap_or(fallback_lighter);
    // Keep elevated surfaces readable under foreground text (avoid e.g. white lighter_background on dark mode).
    let lighter = if contrast_ratio(foreground, raw_lighter) >= 4.5 {
        raw_lighter
    } else {
        fallback_lighter
    };
    let muted = color(&["muted", "color8"]).unwrap_or_else(|| canvas.blend(foreground, 0.28));
    let accent = color(&["accent", "blue", "color4"]).unwrap_or(base.selection_strong);
    let raw_selection =
        color(&["selection", "selection_background"]).unwrap_or_else(|| canvas.blend(accent, 0.24));
    let zebra = canvas.blend(lighter, if is_dark { 0.35 } else { 0.55 });
    let header_fill = canvas.blend(chrome, 0.65);
    let separator = canvas.blend(muted, 0.45);
    let grid_line = canvas.blend(muted, 0.24);
    let hover = canvas.blend(lighter, 0.75);
    let pressed = canvas.blend(muted, 0.45);
    let mut control = if is_dark { lighter } else { canvas };
    let control_border = canvas.blend(muted, 0.60);

    // Ensure primary text stays WCAG AA against canvas, zebra, chrome, control, hover, and selection.
    let bright_fg = color(&["bright_foreground", "light_foreground"]).unwrap_or(foreground);
    let text = ensure_contrast(foreground, canvas, bright_fg, 4.5);
    let selection = if contrast_ratio(text, raw_selection) >= 4.5 {
        raw_selection
    } else {
        canvas.blend(accent, if is_dark { 0.22 } else { 0.20 })
    };
    let text = if contrast_ratio(text, selection) >= 4.5
        && contrast_ratio(text, chrome) >= 4.5
        && contrast_ratio(text, zebra) >= 4.5
        && contrast_ratio(text, control) >= 4.5
        && contrast_ratio(text, hover) >= 4.5
    {
        text
    } else {
        ensure_contrast(bright_fg, selection, base.text, 4.5)
    };
    if contrast_ratio(text, control) < 4.5 {
        control = canvas;
    }

    let raw_secondary =
        color(&["dark_foreground", "color8"]).unwrap_or_else(|| canvas.blend(text, 0.68));
    let mut text_secondary = ensure_contrast(raw_secondary, canvas, text, 4.5);
    for surface in [chrome, header_fill, control] {
        if contrast_ratio(text_secondary, surface) < 4.5 {
            text_secondary = ensure_contrast(text_secondary.blend(text, 0.5), surface, text, 4.5);
        }
    }
    let text_tertiary = canvas.blend(text, 0.45);

    let on_accent = ensure_contrast(
        color(&["selection_foreground", "darker_background", "background"])
            .unwrap_or(base.on_accent),
        accent,
        base.on_accent,
        4.5,
    );
    let accent_text = ensure_contrast_all(accent, &[canvas, chrome, header_fill], text, 4.5);

    let raw_red = color(&["bright_red", "red", "color1", "color9"]).unwrap_or(base.error_text);
    let raw_yellow =
        color(&["bright_yellow", "yellow", "color3", "color11"]).unwrap_or(base.warning_text);
    let raw_green =
        color(&["bright_green", "green", "color2", "color10"]).unwrap_or(base.success_text);
    let raw_cyan = color(&["cyan", "bright_cyan", "color6"]).unwrap_or(base.indicator_fill);
    let raw_blue =
        color(&["blue", "bright_blue", "color4", "color12"]).unwrap_or(base.semantic_number);
    let raw_magenta = color(&["magenta", "purple", "bright_magenta", "color5", "color13"])
        .unwrap_or(base.semantic_timestamp);

    let error_fill = canvas.blend(raw_red, if is_dark { 0.18 } else { 0.12 });
    let warning_fill = canvas.blend(raw_yellow, if is_dark { 0.18 } else { 0.14 });
    let mut error_text = ensure_contrast(raw_red, error_fill, base.error_text, 4.5);
    for surface in [canvas, chrome] {
        if contrast_ratio(error_text, surface) < 4.5 {
            error_text = ensure_contrast(error_text, surface, base.error_text, 4.5);
        }
    }
    let warning_text =
        ensure_contrast_all(raw_yellow, &[warning_fill, canvas, chrome], foreground, 4.5);
    let success_text = ensure_contrast_all(raw_green, &[canvas, chrome], foreground, 4.5);

    let cell_surfaces = [canvas, zebra, selection];
    let semantic_number =
        ensure_contrast_all(raw_blue.blend(text, 0.22), &cell_surfaces, text, 4.5);
    let semantic_boolean =
        ensure_contrast_all(raw_green.blend(text, 0.22), &cell_surfaces, text, 4.5);
    let semantic_timestamp =
        ensure_contrast_all(raw_magenta.blend(text, 0.24), &cell_surfaces, text, 4.5);
    let semantic_null = ensure_contrast_all(
        raw_magenta.blend(text_secondary, 0.55),
        &cell_surfaces,
        text,
        4.5,
    );

    let palette = Palette {
        chrome,
        separator,
        canvas,
        zebra,
        grid_line,
        header_fill,
        text,
        text_secondary,
        text_tertiary,
        hover,
        pressed,
        control,
        control_border,
        selection,
        selection_strong: accent,
        on_accent,
        accent_text,
        error_text,
        error_fill,
        warning_text,
        warning_fill,
        success_text,
        mark: text_tertiary,
        indicator_fill: raw_cyan,
        indicator_stroke: raw_cyan.blend(text, 0.4),
        semantic_number,
        semantic_boolean,
        semantic_timestamp,
        semantic_null,
    };

    if !palette_meets_wcag_aa(&palette) {
        return Err(
            "Derived Omarchy palette failed WCAG AA contrast validation; falling back.".into(),
        );
    }

    Ok((appearance, palette))
}

/// Returns `true` when `text` looks like a formatted scalar number (currency, sign,
/// thousands separators, optional decimal, optional scientific exponent, optional `%`).
/// Used by desktop frontends to right-align numeric cells with OpenType `tnum` tabular figures.
pub fn looks_numeric(text: &str) -> bool {
    let mut s = text.trim();
    if s.is_empty() || s.len() > 36 {
        return false;
    }
    let mut saw_sign = false;
    let mut saw_currency = false;
    loop {
        if !saw_sign && let Some(rest) = s.strip_prefix(['+', '-']) {
            saw_sign = true;
            s = rest;
        } else if !saw_currency && let Some(rest) = s.strip_prefix(['$', '€', '£']) {
            saw_currency = true;
            s = rest;
        } else {
            break;
        }
    }
    if let Some(rest) = s.strip_suffix('%') {
        s = rest;
    }
    if s.is_empty() || s.len() > 32 {
        return false;
    }
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(index) => (&s[..index], Some(&s[index + 1..])),
        None => (s, None),
    };
    let (int_part, frac_part) = match mantissa.find('.') {
        Some(index) => (&mantissa[..index], Some(&mantissa[index + 1..])),
        None => (mantissa, None),
    };
    if let Some(frac) = frac_part
        && !frac.bytes().all(|byte| byte.is_ascii_digit())
    {
        return false;
    }
    let int_ok = if int_part.is_empty() {
        frac_part.is_some_and(|frac| !frac.is_empty())
    } else if int_part.contains(',') {
        let mut groups = int_part.split(',');
        let first = groups.next().unwrap_or("");
        (1..=3).contains(&first.len())
            && first.bytes().all(|byte| byte.is_ascii_digit())
            && groups.all(|group| group.len() == 3 && group.bytes().all(|b| b.is_ascii_digit()))
    } else {
        int_part.bytes().all(|byte| byte.is_ascii_digit())
    };
    let has_digit = int_part.bytes().any(|byte| byte.is_ascii_digit())
        || frac_part.is_some_and(|frac| !frac.is_empty());
    let exponent_ok = exponent.is_none_or(|exponent| {
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !digits.is_empty() && digits.len() <= 7 && digits.bytes().all(|byte| byte.is_ascii_digit())
    });
    int_ok && has_digit && exponent_ok
}

/// Classifies a cell's raw bytes before whitespace rendering turns edge spaces into marks.
pub fn source_looks_numeric(value: &[u8]) -> bool {
    value.len() <= 64 && std::str::from_utf8(value).is_ok_and(looks_numeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_palette_matches_expected_rgba_tokens_and_helpers() {
        assert_eq!(ACCENT, Rgba::rgb(233, 196, 106));
        assert_eq!(ACCENT.to_array(), [233, 196, 106, 255]);
        assert_eq!(ACCENT.to_rgb_hex(), 0xE9C46A);
        assert_eq!(Rgba::new(1, 2, 3, 4).to_array(), [1, 2, 3, 4]);
        assert_eq!(LIGHT.selection_strong, ACCENT);
        assert_eq!(LIGHT.chrome.to_array(), [246, 245, 243, 255]);
        assert_eq!(LIGHT.separator.to_array(), [222, 220, 216, 255]);
        assert_eq!(LIGHT.canvas.to_array(), [255, 255, 255, 255]);
        assert_eq!(LIGHT.zebra.to_array(), [250, 249, 247, 255]);
        assert_eq!(LIGHT.grid_line.to_array(), [236, 234, 230, 255]);
        assert_eq!(LIGHT.header_fill.to_array(), [248, 247, 245, 255]);
        assert_eq!(LIGHT.text.to_array(), [29, 29, 27, 255]);
        assert_eq!(LIGHT.text_secondary.to_array(), [104, 102, 97, 255]);
        assert_eq!(LIGHT.text_tertiary.to_array(), [150, 147, 141, 255]);
        assert_eq!(LIGHT.hover.to_array(), [232, 230, 226, 255]);
        assert_eq!(LIGHT.pressed.to_array(), [220, 218, 213, 255]);
        assert_eq!(LIGHT.control.to_array(), [255, 255, 255, 255]);
        assert_eq!(LIGHT.control_border.to_array(), [211, 209, 204, 255]);
        assert_eq!(LIGHT.selection.to_array(), [252, 238, 200, 255]);
        assert_eq!(LIGHT.on_accent.to_array(), [43, 33, 10, 255]);
        assert_eq!(LIGHT.accent_text.to_array(), [138, 96, 10, 255]);
        assert_eq!(LIGHT.error_text.to_array(), [178, 45, 35, 255]);
        assert_eq!(LIGHT.error_fill.to_array(), [253, 236, 233, 255]);
        assert_eq!(LIGHT.warning_text.to_array(), [128, 84, 0, 255]);
        assert_eq!(LIGHT.warning_fill.to_array(), [255, 245, 219, 255]);
        assert_eq!(LIGHT.success_text.to_array(), [29, 120, 74, 255]);
        assert_eq!(LIGHT.mark.to_array(), [150, 147, 141, 255]);
        assert_eq!(LIGHT.indicator_fill.to_array(), [111, 145, 150, 255]);
        assert_eq!(LIGHT.indicator_stroke.to_array(), [57, 77, 84, 255]);
        assert_eq!(GRID_FONT_SIZE, 13.0);
        assert_eq!(CONTROL_RADIUS, 4);
        assert_eq!(WINDOW_RADIUS, 10);
    }

    #[test]
    fn light_palette_foreground_pairs_meet_wcag_aa_contrast() {
        assert!(palette_meets_wcag_aa(&LIGHT));
        assert!(contrast_ratio(LIGHT.text, LIGHT.canvas) >= 10.0);
        assert!(contrast_ratio(LIGHT.text, LIGHT.zebra) >= 10.0);
        assert!(contrast_ratio(LIGHT.text, LIGHT.chrome) >= 10.0);
        assert!(contrast_ratio(LIGHT.text_secondary, LIGHT.canvas) >= 4.5);
        assert!(contrast_ratio(LIGHT.on_accent, LIGHT.selection_strong) >= 7.0);
        assert!(contrast_ratio(LIGHT.accent_text, LIGHT.canvas) >= 4.5);
        assert!(contrast_ratio(LIGHT.error_text, LIGHT.error_fill) >= 4.5);
        assert!(contrast_ratio(LIGHT.warning_text, LIGHT.warning_fill) >= 4.5);
        assert!(contrast_ratio(LIGHT.success_text, LIGHT.canvas) >= 4.5);
    }

    #[test]
    fn dark_palette_foreground_pairs_meet_wcag_aa_contrast() {
        assert!(palette_meets_wcag_aa(&DARK));
        assert_eq!(DARK.selection_strong, ACCENT);
        assert!(contrast_ratio(DARK.text, DARK.canvas) >= 10.0);
        assert!(contrast_ratio(DARK.text, DARK.zebra) >= 10.0);
        assert!(contrast_ratio(DARK.text, DARK.chrome) >= 10.0);
        assert!(contrast_ratio(DARK.text, DARK.selection) >= 7.0);
        assert!(contrast_ratio(DARK.text_secondary, DARK.canvas) >= 4.5);
        assert!(contrast_ratio(DARK.text_secondary, DARK.header_fill) >= 4.5);
        assert!(contrast_ratio(DARK.on_accent, DARK.selection_strong) >= 7.0);
        assert!(contrast_ratio(DARK.accent_text, DARK.canvas) >= 4.5);
        assert!(contrast_ratio(DARK.error_text, DARK.error_fill) >= 4.5);
        assert!(contrast_ratio(DARK.warning_text, DARK.warning_fill) >= 4.5);
        assert!(contrast_ratio(DARK.success_text, DARK.canvas) >= 4.5);
    }

    #[test]
    fn theme_preferences_round_trip_and_handle_missing_or_corrupt_files() {
        let dir = tempfile::tempdir().unwrap();
        let pref_path = dir.path().join("quarry/theme-preferences");
        let mut prefs = ThemePreferences::load_from(Some(pref_path.clone()), true);
        assert_eq!(prefs.preference, ThemePreference::System);
        assert!(prefs.load_error.is_none());

        prefs.set_preference(ThemePreference::Dark).unwrap();
        let reloaded = ThemePreferences::load_from(Some(pref_path.clone()), true);
        assert_eq!(reloaded.preference, ThemePreference::Dark);
        assert!(reloaded.load_error.is_none());

        prefs.set_preference(ThemePreference::Omarchy).unwrap();
        let reloaded_omarchy = ThemePreferences::load_from(Some(pref_path.clone()), true);
        assert_eq!(reloaded_omarchy.preference, ThemePreference::Omarchy);

        std::fs::write(&pref_path, "theme=invalid-mode\n").unwrap();
        let bad = ThemePreferences::load_from(Some(pref_path), true);
        assert_eq!(bad.preference, ThemePreference::System);
        assert!(bad.load_error.is_some());
    }

    #[test]
    fn omarchy_theme_sync_parses_tokyo_night_and_meets_wcag_aa() {
        let home = tempfile::tempdir().unwrap();
        let theme_dir = home.path().join(".local/state/omarchy/current/theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::write(
            home.path().join(".local/state/omarchy/current/theme.name"),
            "tokyo-night\n",
        )
        .unwrap();
        std::fs::write(
            home.path()
                .join(".local/state/omarchy/current/theme.generation"),
            "704-1794797536195763\n",
        )
        .unwrap();
        std::fs::write(
            theme_dir.join("colors.toml"),
            r##"
mode = "dark"
accent = "#7aa2f7"
selection = "#292e42"
muted = "#414868"
background = "#1a1b26"
dark_background = "#13141c"
lighter_background = "#24283b"
foreground = "#a9b1d6"
dark_foreground = "#565f89"
bright_foreground = "#c0caf5"
red = "#f7768e"
yellow = "#e0af68"
green = "#9ece6a"
cyan = "#449dab"
"##,
        )
        .unwrap();

        let resolved = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Light,
            Some(home.path()),
        );
        assert_eq!(resolved.appearance, ThemeAppearance::Dark);
        assert_eq!(resolved.source_label, "Omarchy (tokyo-night)");
        assert!(resolved.warning.is_none());
        assert_eq!(resolved.palette.canvas, Rgba::rgb(0x1a, 0x1b, 0x26));
        assert_eq!(
            resolved.palette.selection_strong,
            Rgba::rgb(0x7a, 0xa2, 0xf7)
        );
        assert!(palette_meets_wcag_aa(&resolved.palette));
        assert_eq!(
            omarchy_theme_fingerprint(home.path()).as_deref(),
            Some("gen:704-1794797536195763")
        );
    }

    #[test]
    fn omarchy_theme_sync_rejects_oversized_files_malformed_contrast_and_missing_dirs() {
        let home = tempfile::tempdir().unwrap();
        // Missing Omarchy dirs fall back cleanly to system appearance.
        let missing = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Light,
            Some(home.path()),
        );
        assert_eq!(missing.palette, LIGHT);
        assert!(missing.warning.is_some());

        // Oversized (> 64 KiB) colors.toml is rejected cleanly.
        let theme_dir = home.path().join(".config/omarchy/current/theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        let mut huge = String::from("background = \"#1a1b26\"\nforeground = \"#c0caf5\"\n");
        huge.push_str(&"#".repeat((MAX_OMARCHY_THEME_BYTES as usize) + 128));
        std::fs::write(theme_dir.join("colors.toml"), huge).unwrap();
        let oversized = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Dark,
            Some(home.path()),
        );
        assert_eq!(oversized.palette, DARK);
        assert!(
            oversized
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("64 KiB"))
        );

        // Low-contrast (unreadable) foreground/background is rejected with fallback.
        std::fs::write(
            theme_dir.join("colors.toml"),
            "background = \"#222222\"\nforeground = \"#2a2a2a\"\n",
        )
        .unwrap();
        let low_contrast = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Dark,
            Some(home.path()),
        );
        assert_eq!(low_contrast.palette, DARK);
        assert!(low_contrast.warning.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn omarchy_theme_sync_rejects_symlink_escapes_and_allows_in_root_symlinks() {
        use std::os::unix::fs::symlink;

        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let evil_file = outside.path().join("evil-colors.toml");
        std::fs::write(
            &evil_file,
            "mode = \"dark\"\nbackground = \"#111111\"\nforeground = \"#eeeeee\"\n",
        )
        .unwrap();

        let theme_dir = home.path().join(".config/omarchy/current/theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        symlink(&evil_file, theme_dir.join("colors.toml")).unwrap();

        let escaped = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Light,
            Some(home.path()),
        );
        assert_eq!(escaped.palette, LIGHT);
        assert!(
            escaped
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("outside allowed roots"))
        );

        // A symlink from ~/.config/omarchy/current/theme/colors.toml into
        // ~/.local/share/omarchy/themes/custom/colors.toml stays inside the 3-root allowlist.
        std::fs::remove_file(theme_dir.join("colors.toml")).unwrap();
        let share_theme = home.path().join(".local/share/omarchy/themes/custom");
        std::fs::create_dir_all(&share_theme).unwrap();
        let valid_target = share_theme.join("colors.toml");
        std::fs::write(
            &valid_target,
            "mode = \"light\"\nbackground = \"#f7f5f0\"\nforeground = \"#1c1c1a\"\naccent = \"#2e6fd9\"\n",
        )
        .unwrap();
        symlink(&valid_target, theme_dir.join("colors.toml")).unwrap();

        let allowed = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Dark,
            Some(home.path()),
        );
        assert!(allowed.warning.is_none());
        assert_eq!(allowed.appearance, ThemeAppearance::Light);
        assert_eq!(allowed.palette.canvas, Rgba::rgb(0xf7, 0xf5, 0xf0));
        assert!(palette_meets_wcag_aa(&allowed.palette));
    }

    #[cfg(unix)]
    #[test]
    fn omarchy_theme_sync_rejects_fifo_without_blocking() {
        let home = tempfile::tempdir().unwrap();
        let theme_dir = home.path().join(".local/state/omarchy/current/theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        let fifo_colors = theme_dir.join("colors.toml");
        let fifo_gen = home
            .path()
            .join(".local/state/omarchy/current/theme.generation");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo_colors)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo_gen)
                .status()
                .unwrap()
                .success()
        );

        assert!(omarchy_theme_fingerprint(home.path()).is_none());
        let resolved = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Dark,
            Some(home.path()),
        );
        assert_eq!(resolved.palette, DARK);
        assert!(
            resolved
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("regular file"))
        );
    }

    #[test]
    fn numeric_classifier_identifies_numbers_for_tabular_alignment() {
        assert!(looks_numeric("42"));
        assert!(looks_numeric(" -1,204.50 "));
        assert!(looks_numeric("$1,204.50"));
        assert!(looks_numeric("-$1,204.50"));
        assert!(looks_numeric("99.5%"));
        assert!(looks_numeric("1.5e-3"));
        assert!(!looks_numeric(""));
        assert!(!looks_numeric("alpha"));
        assert!(!looks_numeric("++42"));
        assert!(!looks_numeric("99%%"));
        assert!(!looks_numeric("1,,2"));
        assert!(!looks_numeric("1,23"));
        assert!(!looks_numeric("1.2,3"));
        assert!(!looks_numeric("1.2.3"));
        assert!(!looks_numeric("2026-11-23"));
        assert!(source_looks_numeric(b"12345"));
        assert!(!source_looks_numeric(&[b'1'; 65]));
    }

    #[cfg(unix)]
    #[test]
    fn omarchy_theme_sync_rejects_escaped_allowed_root_symlink_and_white_control_on_dark() {
        use std::os::unix::fs::symlink;

        // Symlinking ~/.config/omarchy itself to an external directory must be rejected.
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_theme = outside.path().join("current/theme");
        std::fs::create_dir_all(&outside_theme).unwrap();
        std::fs::write(
            outside_theme.join("colors.toml"),
            "mode = \"dark\"\nbackground = \"#111111\"\nforeground = \"#eeeeee\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(home.path().join(".config")).unwrap();
        symlink(outside.path(), home.path().join(".config/omarchy")).unwrap();
        let escaped_root = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Light,
            Some(home.path()),
        );
        assert_eq!(escaped_root.palette, LIGHT);
        assert!(escaped_root.warning.is_some());

        // Extreme lighter_background (#ffffff) on dark mode (#000000) must still yield a
        // WCAG AA palette for control/text_secondary surfaces.
        let home2 = tempfile::tempdir().unwrap();
        let theme_dir = home2.path().join(".local/state/omarchy/current/theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::write(
            theme_dir.join("colors.toml"),
            "mode = \"dark\"\nbackground = \"#000000\"\nlighter_background = \"#ffffff\"\nforeground = \"#eeeeee\"\n",
        )
        .unwrap();
        let resolved = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Dark,
            Some(home2.path()),
        );
        assert!(resolved.warning.is_none());
        assert!(palette_meets_wcag_aa(&resolved.palette));

        // Swapping a root's ancestor directory with a symlink to an external directory AFTER
        // binding the allowed root handle must NOT redirect relative opens to the swapped target.
        let home3 = tempfile::tempdir().unwrap();
        let orig_cfg = home3.path().join(".config");
        let orig_root = orig_cfg.join("omarchy");
        let orig_theme = orig_root.join("current/theme");
        std::fs::create_dir_all(&orig_theme).unwrap();
        std::fs::write(orig_theme.join("colors.toml"), "original\n").unwrap();

        let roots = open_omarchy_roots(home3.path());
        assert_eq!(roots.len(), 1);
        let bound_root = &roots[0];

        let swapped_outside = tempfile::tempdir().unwrap();
        let evil_theme = swapped_outside.path().join("omarchy/current/theme");
        std::fs::create_dir_all(&evil_theme).unwrap();
        std::fs::write(evil_theme.join("colors.toml"), "swapped-evil\n").unwrap();

        let moved_cfg = home3.path().join(".config-moved");
        std::fs::rename(&orig_cfg, &moved_cfg).unwrap();
        symlink(swapped_outside.path(), &orig_cfg).unwrap();

        let mut content = String::new();
        bound_root
            .open_regular_file(Path::new("current/theme/colors.toml"))
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(
            content, "original\n",
            "retained root directory handle must remain bound to original inode after ancestor swap"
        );
    }

    #[test]
    fn omarchy_theme_watcher_follows_dir_swap_and_holds_last_good_palette_across_gap() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let home = tempfile::tempdir().unwrap();
        let current = home.path().join(".local/state/omarchy/current");
        let theme_dir = current.join("theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::write(current.join("theme.name"), "tokyo-night\n").unwrap();
        std::fs::write(current.join("theme.generation"), "1\n").unwrap();
        std::fs::write(
            theme_dir.join("colors.toml"),
            "mode = \"dark\"\nbackground = \"#1a1b26\"\nforeground = \"#c0caf5\"\naccent = \"#7aa2f7\"\n",
        )
        .unwrap();

        let initial = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Dark,
            Some(home.path()),
        );
        assert!(initial.warning.is_none());
        assert_eq!(initial.source_label, "Omarchy (tokyo-night)");

        let notifications = Arc::new(AtomicUsize::new(0));
        let notify_counter = Arc::clone(&notifications);
        let watcher = OmarchyThemeWatcher::start(
            home.path().to_path_buf(),
            ThemeAppearance::Dark,
            initial,
            Arc::new(move || {
                notify_counter.fetch_add(1, Ordering::AcqRel);
            }),
        );

        // Simulate `omarchy-theme-set`: remove `current/theme`, pause briefly in the gap, then
        // move `next-theme` into `current/theme` and update `theme.generation` / `theme.name`.
        let staged = home.path().join(".local/state/omarchy/next-theme");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(
            staged.join("colors.toml"),
            "mode = \"light\"\nbackground = \"#faf4ed\"\nforeground = \"#575279\"\naccent = \"#286983\"\n",
        )
        .unwrap();
        std::fs::remove_dir_all(&theme_dir).unwrap();
        thread::sleep(Duration::from_millis(60));
        // During the brief swap gap, watcher must not flash a fallback warning.
        assert!(
            watcher.take_update().is_none(),
            "watcher must retain last good palette across brief rm -rf && mv gap"
        );
        std::fs::rename(&staged, &theme_dir).unwrap();
        std::fs::write(current.join("theme.generation"), "2\n").unwrap();
        std::fs::write(current.join("theme.name"), "rose-pine-dawn\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let updated = loop {
            if let Some(theme) = watcher.take_update()
                && theme.warning.is_none()
                && theme.source_label == "Omarchy (rose-pine-dawn)"
                && theme.appearance == ThemeAppearance::Light
            {
                break theme;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for OmarchyThemeWatcher update"
            );
            thread::sleep(Duration::from_millis(15));
        };
        assert!(updated.warning.is_none());
        assert_eq!(updated.source_label, "Omarchy (rose-pine-dawn)");
        assert_eq!(updated.appearance, ThemeAppearance::Light);
        while notifications.load(Ordering::Acquire) == 0 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for OmarchyThemeWatcher on_change callback"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let drop_start = Instant::now();
        drop(watcher);
        assert!(
            drop_start.elapsed() < Duration::from_secs(1),
            "dropping OmarchyThemeWatcher must stop promptly"
        );
    }

    #[cfg(unix)]
    #[test]
    fn omarchy_watch_paths_tracks_in_root_symlinks_and_excludes_external_symlinks() {
        use std::os::unix::fs::symlink;

        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let external_theme = outside.path().join("external-theme");
        std::fs::create_dir_all(&external_theme).unwrap();

        // Symlinked `current/theme` pointing outside allowed roots must NOT be registered.
        let cfg_current = home.path().join(".config/omarchy/current");
        std::fs::create_dir_all(&cfg_current).unwrap();
        symlink(&external_theme, cfg_current.join("theme")).unwrap();

        // Symlinked `colors.toml` inside `.local/state/omarchy/current/theme` targeting
        // `.local/share/omarchy/themes/custom/colors.toml` MUST register that canonical parent.
        let share_custom = home.path().join(".local/share/omarchy/themes/custom");
        std::fs::create_dir_all(&share_custom).unwrap();
        let share_colors = share_custom.join("colors.toml");
        std::fs::write(
            &share_colors,
            "mode = \"dark\"\nbackground = \"#1a1b26\"\nforeground = \"#c0caf5\"\naccent = \"#7aa2f7\"\n",
        )
        .unwrap();
        let state_theme = home.path().join(".local/state/omarchy/current/theme");
        std::fs::create_dir_all(&state_theme).unwrap();
        symlink(&share_colors, state_theme.join("colors.toml")).unwrap();

        let watched = omarchy_watch_paths(home.path());
        let canon_external = std::fs::canonicalize(&external_theme).unwrap();
        let canon_share_custom = std::fs::canonicalize(&share_custom).unwrap();
        assert!(
            !watched.iter().any(|p| p.starts_with(&canon_external)),
            "external symlink target must never be watched: {watched:?}"
        );
        assert!(
            watched.contains(&canon_share_custom),
            "canonical parent of allowlisted symlinked colors.toml must be watched: {watched:?}"
        );

        // Editing the symlinked target file wakes OmarchyThemeWatcher cleanly.
        let initial = resolve_theme(
            ThemePreference::Omarchy,
            ThemeAppearance::Dark,
            Some(home.path()),
        );
        assert!(initial.warning.is_none());
        let watcher = OmarchyThemeWatcher::start(
            home.path().to_path_buf(),
            ThemeAppearance::Dark,
            initial,
            Arc::new(|| {}),
        );
        // Flipping system appearance mid-swap must not bypass the 400 ms grace window.
        std::fs::remove_dir_all(&state_theme).unwrap();
        watcher.set_system_appearance(ThemeAppearance::Light);
        thread::sleep(Duration::from_millis(60));
        assert!(
            watcher.take_update().is_none(),
            "system appearance change during mid-swap gap must still honor grace window"
        );
        std::fs::create_dir_all(&state_theme).unwrap();
        std::fs::write(
            &share_colors,
            "mode = \"light\"\nbackground = \"#faf4ed\"\nforeground = \"#575279\"\naccent = \"#286983\"\n",
        )
        .unwrap();
        symlink(&share_colors, state_theme.join("colors.toml")).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let updated = loop {
            if let Some(theme) = watcher.take_update() {
                break theme;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for symlinked Omarchy palette update"
            );
            thread::sleep(Duration::from_millis(15));
        };
        assert!(updated.warning.is_none());
        assert_eq!(updated.appearance, ThemeAppearance::Light);
        assert_eq!(updated.palette.canvas, Rgba::rgb(0xfa, 0xf4, 0xed));

        // When `current/theme` is a symlink to an allowlisted theme directory that is removed,
        // `omarchy_watch_paths` must keep watching its nearest existing allowlisted parent so
        // recreating the target directory wakes the watcher cleanly.
        drop(watcher);
        std::fs::remove_dir_all(&state_theme).unwrap();
        symlink(&share_custom, &state_theme).unwrap();
        std::fs::remove_dir_all(&share_custom).unwrap();
        let recovery_paths = omarchy_watch_paths(home.path());
        let canon_share_themes =
            std::fs::canonicalize(home.path().join(".local/share/omarchy/themes")).unwrap();
        assert!(
            recovery_paths.contains(&canon_share_themes),
            "dangling symlinked current/theme must retain a watch on its allowlisted parent: {recovery_paths:?}"
        );
    }

    #[test]
    fn sample_custom_theme_parses_and_passes_wcag_aa() {
        let (name, appearance, palette) =
            parse_custom_theme_toml("tokyo-night", sample_custom_theme_toml()).unwrap();
        assert_eq!(name, "Tokyo Night");
        assert_eq!(appearance, ThemeAppearance::Dark);
        assert_eq!(palette.canvas, Rgba::rgb(0x1a, 0x1b, 0x26));
        assert_eq!(palette.text, Rgba::rgb(0xc0, 0xca, 0xf5));
        assert_eq!(palette.semantic_number, Rgba::rgb(0x7a, 0xa2, 0xf7));
        assert_eq!(palette.semantic_timestamp, Rgba::rgb(0xbb, 0x9a, 0xf7));
        assert!(validate_palette_wcag_aa(&palette).is_ok());
    }

    #[test]
    fn custom_toml_minimal_theme_derives_accessible_roles() {
        let toml = r##"
name = "Rosé Pine Dawn"
[colors]
background = "#faf4ed"
foreground = "#575279"
"##;
        let (name, appearance, palette) = parse_custom_theme_toml("rose-pine-dawn", toml).unwrap();
        assert_eq!(name, "Rosé Pine Dawn");
        assert_eq!(appearance, ThemeAppearance::Light);
        assert_eq!(palette.canvas, Rgba::rgb(0xfa, 0xf4, 0xed));
        assert_eq!(palette.text, Rgba::rgb(0x57, 0x52, 0x79));
        assert!(validate_palette_wcag_aa(&palette).is_ok());
    }

    #[test]
    fn custom_toml_rejects_low_contrast_and_falls_back_to_light() {
        // Low primary text/canvas contrast (< 4.5:1).
        let low_primary = r##"
name = "Washed Out"
[colors]
canvas = "#ffffff"
text = "#999999"
"##;
        let err = parse_custom_theme_toml("washed", low_primary).unwrap_err();
        assert!(err.contains("WCAG AA"), "unexpected error: {err}");
        assert!(err.contains("4.5:1"), "unexpected error: {err}");

        // Valid primary text/canvas, but explicit low-contrast secondary/semantic override must
        // NEVER be silently altered — it must fail validation.
        let low_semantic = r##"
name = "Bad Number"
[colors]
canvas = "#1a1b26"
text = "#c0caf5"
semantic_number = "#2b2f44"
"##;
        let err = parse_custom_theme_toml("bad-number", low_semantic).unwrap_err();
        assert!(err.contains("WCAG AA"), "unexpected error: {err}");
        assert!(err.contains("semantic_number"), "unexpected error: {err}");

        // End-to-end resolution falls back to built-in LIGHT even when system is Dark.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad-number.toml"), low_semantic).unwrap();
        let resolved = resolve_theme_with_dirs(
            ThemePreference::Custom("bad-number".into()),
            ThemeAppearance::Dark,
            None,
            Some(dir.path()),
        );
        assert_eq!(resolved.appearance, ThemeAppearance::Light);
        assert_eq!(resolved.palette, LIGHT);
        assert_eq!(resolved.source_label, "Light (Custom theme fallback)");
        let warning = resolved.warning.expect("must warn on contrast failure");
        assert!(warning.contains("WCAG AA"), "unexpected warning: {warning}");
    }

    #[test]
    fn custom_toml_rejects_malformed_unknown_duplicate_and_invalid_hex() {
        assert!(
            parse_custom_theme_toml("bad", "[evil]\ncanvas = \"#000000\"\n")
                .unwrap_err()
                .contains("unsupported section")
        );
        assert!(
            parse_custom_theme_toml(
                "bad",
                "[colors]\ncanvas = \"#000000\"\ntext = \"#ffffff\"\nbogus = \"#112233\"\n"
            )
            .unwrap_err()
            .contains("unknown color key")
        );
        assert!(
            parse_custom_theme_toml(
                "bad",
                "[colors]\ncanvas = \"#000000\"\nbackground = \"#111111\"\ntext = \"#ffffff\"\n"
            )
            .unwrap_err()
            .contains("duplicate color key")
        );
        assert!(
            parse_custom_theme_toml("bad", "[colors]\ncanvas = \"#12345\"\ntext = \"#ffffff\"\n")
                .unwrap_err()
                .contains("invalid hex color")
        );
        assert!(
            parse_custom_theme_toml(
                "bad",
                "name = \"unclosed\n[colors]\ncanvas = \"#000000\"\ntext = \"#ffffff\"\n"
            )
            .unwrap_err()
            .contains("unclosed double-quoted string")
        );
        assert!(
            parse_custom_theme_toml("bad", "[colors]\ncanvas = \"#000000\"\n")
                .unwrap_err()
                .contains("missing required color `text`")
        );
    }

    #[test]
    fn custom_theme_id_validation_and_preference_round_trip() {
        assert!(is_valid_custom_theme_id("tokyo-night"));
        assert!(is_valid_custom_theme_id("gruvbox_dark"));
        assert!(is_valid_custom_theme_id("nord.v2"));
        for bad in [
            "",
            "../escape",
            "a/b",
            "a\\b",
            ".hidden",
            "foo..bar",
            "has space",
            "a:b",
        ] {
            assert!(
                !is_valid_custom_theme_id(bad),
                "expected invalid theme id: {bad:?}"
            );
            assert!(ThemePreference::parse(&format!("custom:{bad}")).is_none());
        }

        let dir = tempfile::tempdir().unwrap();
        let pref_path = dir.path().join("theme-preferences");
        let mut prefs = ThemePreferences::load_from(Some(pref_path.clone()), true);
        assert_eq!(prefs.preference, ThemePreference::System);

        prefs
            .set_preference(ThemePreference::Custom("tokyo-night".into()))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&pref_path).unwrap(),
            "theme=custom:tokyo-night\n"
        );
        let reloaded = ThemePreferences::load_from(Some(pref_path.clone()), true);
        assert_eq!(
            reloaded.preference,
            ThemePreference::Custom("tokyo-night".into())
        );

        // Corrupt preference file falls back to System cleanly.
        std::fs::write(&pref_path, "theme=custom:../etc/passwd\n").unwrap();
        let corrupt = ThemePreferences::load_from(Some(pref_path), true);
        assert_eq!(corrupt.preference, ThemePreference::System);
    }

    #[cfg(unix)]
    #[test]
    fn custom_theme_security_symlink_and_size_cap_rejected() {
        use std::os::unix::fs::symlink;

        let themes_dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_toml = outside.path().join("outside.toml");
        std::fs::write(&outside_toml, sample_custom_theme_toml()).unwrap();

        // Symlink inside themes_dir pointing outside must be refused.
        symlink(&outside_toml, themes_dir.path().join("linked.toml")).unwrap();
        let err = load_custom_theme(themes_dir.path(), "linked").unwrap_err();
        assert!(
            err.contains("non-symlink"),
            "expected symlink refusal, got: {err}"
        );

        // Oversized (> 64 KiB) TOML file must be refused.
        let mut oversized = String::from(sample_custom_theme_toml());
        while oversized.len() as u64 <= MAX_CUSTOM_THEME_BYTES {
            oversized.push_str("# padding comment line to exceed the 64 KiB cap\n");
        }
        std::fs::write(themes_dir.path().join("huge.toml"), oversized).unwrap();
        let err = load_custom_theme(themes_dir.path(), "huge").unwrap_err();
        assert!(
            err.contains("64 KiB"),
            "expected 64 KiB cap error, got: {err}"
        );

        // Importing a symlinked source file must also be refused.
        let src_link = outside.path().join("src-link.toml");
        symlink(&outside_toml, &src_link).unwrap();
        let err = import_custom_theme_file(&src_link, themes_dir.path()).unwrap_err();
        assert!(
            err.contains("non-symlink"),
            "expected import symlink refusal, got: {err}"
        );
    }

    #[test]
    fn custom_theme_install_list_and_import_workflow() {
        let dir = tempfile::tempdir().unwrap();
        let themes_dir = dir.path().join("themes");
        let import_src_dir = dir.path().join("downloads");
        std::fs::create_dir_all(&import_src_dir).unwrap();

        // Install built-in sample theme.
        let sample_id = install_sample_custom_theme(&themes_dir).unwrap();
        assert_eq!(sample_id, "tokyo-night");
        assert!(themes_dir.join("tokyo-night.toml").is_file());

        // Add a broken theme file directly on disk; list_custom_themes reports both.
        std::fs::write(
            themes_dir.join("broken.toml"),
            "[colors]\ncanvas = \"#ffffff\"\ntext = \"#cccccc\"\n",
        )
        .unwrap();

        // Import a valid custom theme from outside.
        let solarized_src = import_src_dir.join("Solarized Light.toml");
        std::fs::write(
            &solarized_src,
            r##"
name = "Solarized Light"
appearance = "light"
[colors]
canvas = "#fdf6e3"
text = "#3b4c52"
accent = "#268bd2"
"##,
        )
        .unwrap();
        let imported_id = import_custom_theme_file(&solarized_src, &themes_dir).unwrap();
        assert_eq!(imported_id, "Solarized-Light");
        assert!(themes_dir.join("Solarized-Light.toml").is_file());

        // Low-contrast import must fail BEFORE writing anything into themes_dir.
        let bad_src = import_src_dir.join("Low Contrast.toml");
        std::fs::write(
            &bad_src,
            "[colors]\ncanvas = \"#ffffff\"\ntext = \"#dddddd\"\n",
        )
        .unwrap();
        assert!(import_custom_theme_file(&bad_src, &themes_dir).is_err());
        assert!(!themes_dir.join("Low-Contrast.toml").exists());

        // Non-.toml extension is rejected.
        let txt_src = import_src_dir.join("theme.txt");
        std::fs::write(&txt_src, sample_custom_theme_toml()).unwrap();
        assert!(import_custom_theme_file(&txt_src, &themes_dir).is_err());

        let entries = list_custom_themes(&themes_dir);
        assert_eq!(entries.len(), 3);
        let tokyo = entries.iter().find(|e| e.id == "tokyo-night").unwrap();
        assert_eq!(tokyo.name, "Tokyo Night");
        assert_eq!(tokyo.appearance, Some(ThemeAppearance::Dark));
        assert!(tokyo.error.is_none());

        let solarized = entries.iter().find(|e| e.id == "Solarized-Light").unwrap();
        assert_eq!(solarized.name, "Solarized Light");
        assert_eq!(solarized.appearance, Some(ThemeAppearance::Light));
        assert!(solarized.error.is_none());

        let broken = entries.iter().find(|e| e.id == "broken").unwrap();
        assert!(broken.appearance.is_none());
        assert!(
            broken
                .error
                .as_deref()
                .is_some_and(|e| e.contains("WCAG AA"))
        );

        // Collision: a second file sanitizing to the same ID must NOT overwrite the existing file.
        let original_bytes = std::fs::read(themes_dir.join("Solarized-Light.toml")).unwrap();
        let colliding_src = import_src_dir.join("Solarized-Light.toml");
        std::fs::write(
            &colliding_src,
            "name = \"Replacement\"\n[colors]\ncanvas = \"#000000\"\ntext = \"#ffffff\"\n",
        )
        .unwrap();
        let err = import_custom_theme_file(&colliding_src, &themes_dir).unwrap_err();
        assert!(
            err.contains("already exists"),
            "expected collision error: {err}"
        );
        assert_eq!(
            std::fs::read(themes_dir.join("Solarized-Light.toml")).unwrap(),
            original_bytes
        );
    }

    #[test]
    fn custom_toml_astra_review_regressions_contrast_minimal_toml_and_cap() {
        // 1. `pressed` equal to `text` (1:1 contrast on active button) must be rejected.
        let bad_pressed = format!("{}\npressed = \"#c0caf5\"\n", sample_custom_theme_toml());
        let err = parse_custom_theme_toml("bad-pressed", &bad_pressed).unwrap_err();
        assert!(
            err.contains("text on pressed"),
            "expected text on pressed WCAG failure, got: {err}"
        );

        // 1b. `warning_text` matching dark `canvas`/`chrome` even with white `warning_fill` must
        //     be rejected (HUD draws `warning_text` directly on `chrome`).
        let bad_warning_on_chrome = r##"
name = "Invisible HUD Warning"
[colors]
canvas = "#000000"
chrome = "#000000"
text = "#ffffff"
warning_fill = "#ffffff"
warning_text = "#000000"
"##;
        let err = parse_custom_theme_toml("bad-warning", bad_warning_on_chrome).unwrap_err();
        assert!(
            err.contains("warning_text on canvas") || err.contains("warning_text on chrome"),
            "expected warning_text surface WCAG failure, got: {err}"
        );

        // 2. Minimal accessible theme right near 4.5:1 (`#767676` on `#ffffff` = 4.54:1) must
        //    succeed without Quarry deriving an inaccessible surface.
        let boundary_toml =
            "name = \"Ros\\u00e9 Boundary\"\n[colors]\ncanvas = \"#ffffff\"\ntext = \"#767676\"\n";
        let (name, appearance, palette) =
            parse_custom_theme_toml("boundary", boundary_toml).unwrap();
        assert_eq!(name, "Rosé Boundary");
        assert_eq!(appearance, ThemeAppearance::Light);
        assert!(validate_palette_wcag_aa(&palette).is_ok());

        // 3. Duplicate `[colors]` section and unquoted bare strings must be rejected.
        let dup_section = "[colors]\ncanvas = \"#000000\"\n[colors]\ntext = \"#ffffff\"\n";
        assert!(
            parse_custom_theme_toml("dup", dup_section)
                .unwrap_err()
                .contains("duplicate `[colors]`")
        );
        let unquoted = "name = Tokyo Night\n[colors]\ncanvas = \"#000000\"\ntext = \"#ffffff\"\n";
        assert!(
            parse_custom_theme_toml("bare", unquoted)
                .unwrap_err()
                .contains("quoted TOML string")
        );

        // 4. Lowercase `.toml` only on discovery + 64-theme cap preserves `active_id` and blocks
        //    65th import.
        let dir = tempfile::tempdir().unwrap();
        let themes_dir = dir.path().join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        let minimal = "[colors]\ncanvas = \"#000000\"\ntext = \"#ffffff\"\n";
        for i in 0..MAX_CUSTOM_THEMES {
            std::fs::write(themes_dir.join(format!("theme-{i:02}.toml")), minimal).unwrap();
        }
        // Uppercase `.TOML` is ignored by discovery so case-sensitive Linux never creates ghost rows.
        std::fs::write(themes_dir.join("Nord.TOML"), minimal).unwrap();
        // Add one more later-sorting theme on disk (`zzz-active.toml`) and verify `active_id`
        // keeps it visible even at the 64-theme cap.
        std::fs::write(themes_dir.join("zzz-active.toml"), minimal).unwrap();
        let listed = list_custom_themes_with_active(&themes_dir, Some("zzz-active"));
        assert_eq!(listed.len(), MAX_CUSTOM_THEMES);
        assert!(listed.iter().any(|e| e.id == "zzz-active"));
        assert!(!listed.iter().any(|e| e.id == "Nord"));

        // Importing another file when at capacity must fail cleanly without writing.
        let extra_src = dir.path().join("extra-theme.toml");
        std::fs::write(&extra_src, minimal).unwrap();
        let err = import_custom_theme_file(&extra_src, &themes_dir).unwrap_err();
        assert!(
            err.contains("maximum of 64"),
            "expected capacity error, got: {err}"
        );
        assert!(!themes_dir.join("extra-theme.toml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn custom_theme_writer_refuses_symlinked_themes_directory() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside_target = tempfile::tempdir().unwrap();
        let linked_themes_dir = dir.path().join("themes");
        symlink(outside_target.path(), &linked_themes_dir).unwrap();

        let err = install_sample_custom_theme(&linked_themes_dir).unwrap_err();
        assert!(
            err.contains("non-symlink directory"),
            "expected symlinked themes dir refusal, got: {err}"
        );
        assert!(!outside_target.path().join("tokyo-night.toml").exists());

        let valid_src = dir.path().join("valid.toml");
        std::fs::write(&valid_src, sample_custom_theme_toml()).unwrap();
        let err = import_custom_theme_file(&valid_src, &linked_themes_dir).unwrap_err();
        assert!(
            err.contains("non-symlink directory"),
            "expected import symlinked themes dir refusal, got: {err}"
        );
        assert!(!outside_target.path().join("valid.toml").exists());

        // Intermediate symlinked parent (`quarry -> outside`) must also be refused when creating `themes`.
        let linked_parent = dir.path().join("quarry");
        symlink(outside_target.path(), &linked_parent).unwrap();
        let nested_themes = linked_parent.join("themes");
        let err = install_sample_custom_theme(&nested_themes).unwrap_err();
        assert!(
            err.contains("non-symlink directory"),
            "expected intermediate symlink refusal, got: {err}"
        );
        assert!(!outside_target.path().join("themes").exists());

        // Discovery on a symlinked themes directory must surface an actionable warning.
        let disc = discover_custom_themes(&linked_themes_dir, None, None);
        assert!(disc.entries.is_empty());
        assert!(
            disc.warning
                .as_deref()
                .is_some_and(|w| w.contains("non-symlink directory"))
        );
    }

    #[test]
    fn custom_toml_coderabbit_regressions_name_controls_midgray_and_header_accent() {
        // 1. Duplicate `name` even when first is empty must be rejected.
        let dup_empty_name =
            "name = \"\"\nname = \"Second\"\n[colors]\ncanvas = \"#ffffff\"\ntext = \"#000000\"\n";
        assert!(
            parse_custom_theme_toml("dup-name", dup_empty_name)
                .unwrap_err()
                .contains("duplicate `name`")
        );

        // 2. Raw control characters (e.g. U+0001) inside quoted TOML strings must be rejected.
        let raw_ctrl_basic =
            "name = \"Bad\u{0001}Name\"\n[colors]\ncanvas = \"#ffffff\"\ntext = \"#000000\"\n";
        assert!(
            parse_custom_theme_toml("ctrl1", raw_ctrl_basic)
                .unwrap_err()
                .contains("control character")
        );
        let raw_ctrl_lit =
            "name = 'Bad\u{0001}Name'\n[colors]\ncanvas = \"#ffffff\"\ntext = \"#000000\"\n";
        assert!(
            parse_custom_theme_toml("ctrl2", raw_ctrl_lit)
                .unwrap_err()
                .contains("control character")
        );

        // 3. Mid-gray `selection_strong = "#777777"` with omitted `on_accent` derives pure black (4.69:1).
        let midgray =
            "[colors]\ncanvas = \"#ffffff\"\ntext = \"#000000\"\nselection_strong = \"#777777\"\n";
        let (_, _, palette) = parse_custom_theme_toml("midgray", midgray).unwrap();
        assert_eq!(palette.on_accent, Rgba::rgb(0, 0, 0));
        assert!(validate_palette_wcag_aa(&palette).is_ok());

        // 4. `accent_text` matching `header_fill` (1:1 on frozen preamble H1 gutter) must fail WCAG AA.
        let bad_header_accent = "[colors]\ncanvas = \"#000000\"\nchrome = \"#000000\"\ntext = \"#ffffff\"\nheader_fill = \"#767676\"\naccent_text = \"#767676\"\n";
        let err = parse_custom_theme_toml("bad-hdr-accent", bad_header_accent).unwrap_err();
        assert!(
            err.contains("accent_text on header_fill") || err.contains("text on header_fill"),
            "expected header_fill contrast failure, got: {err}"
        );

        // 5. Light Omarchy theme with boundary accent `#767676` derives readable `accent_text` on chrome & header_fill.
        let home = tempfile::tempdir().unwrap();
        let theme_dir = home.path().join(".config/omarchy/current/theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::write(
            theme_dir.join("colors.toml"),
            "mode = \"light\"\nbackground = \"#ffffff\"\nforeground = \"#000000\"\naccent = \"#767676\"\n",
        )
        .unwrap();
        let resolved = load_omarchy_theme_from_home(home.path(), ThemeAppearance::Light).unwrap();
        assert!(validate_palette_wcag_aa(&resolved.palette).is_ok());
    }
}
