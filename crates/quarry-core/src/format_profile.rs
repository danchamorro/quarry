//! Named, reusable CSV format settings in small local TOML files.
//!
//! A profile holds what a person would otherwise pick again for every file from the same
//! source: delimiter, header row, preamble rows and text encoding. It never names a file and
//! Quarry never picks one by itself. A person or a script has to ask for it.
//!
//! Files live in `quarry/formats/<name>.toml` beside `keymap.toml` and `themes/`. Unknown
//! settings are errors, so a misspelled key cannot quietly open a file the wrong way.

use std::collections::HashSet;
use std::error::Error;
use std::fmt::{self, Write as _};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::config_paths::{ConfigOs, ConfigRoots, current_os, managed_xdg_dir};
use crate::strict_toml::{TomlCursor, validate_document_chars};
use crate::{ContainedDir, Encoding, HeaderMode, MAX_FROZEN_HEADER_ROWS, OpenOptions};
use quarry_delimited::{ByteEncodingClass, ScannerDialect};

/// Schema version this build reads and writes.
pub const FORMAT_PROFILE_VERSION: u64 = 1;
/// Largest accepted profile file (64 KiB).
pub const MAX_FORMAT_PROFILE_BYTES: u64 = 64 * 1024;
/// Most profiles returned by [`FormatProfileStore::list`].
pub const MAX_FORMAT_PROFILES: usize = 200;
/// Longest profile name in bytes. Names are ASCII.
pub const MAX_FORMAT_PROFILE_NAME_BYTES: usize = 64;

const MAX_SCAN_ENTRIES: usize = 4_096;
const FORMATS_DIR: &str = "formats";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatProfileError {
    /// No profile with this name.
    NotFound(String),
    /// A profile with this name, ignoring ASCII case, is already saved.
    AlreadyExists(String),
    /// A name, setting or file Quarry refuses.
    Invalid(String),
    /// The settings folder could not be read or written.
    Io(String),
}

impl fmt::Display for FormatProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(name) => write!(f, "No format profile named \"{name}\"."),
            Self::AlreadyExists(name) => {
                write!(f, "A format profile named \"{name}\" already exists.")
            }
            Self::Invalid(message) | Self::Io(message) => f.write_str(message),
        }
    }
}

impl Error for FormatProfileError {}

/// Format settings of one profile. The default detects everything automatically.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FormatProfile {
    /// `None` detects the delimiter.
    pub delimiter: Option<u8>,
    pub header_mode: HeaderMode,
    /// Preamble rows before the header, or before the data without a header.
    pub header_offset_rows: usize,
    /// `None` uses the byte order mark, otherwise UTF-8.
    pub encoding: Option<Encoding>,
}

impl FormatProfile {
    /// Open options with these settings and default limits.
    pub fn open_options(&self) -> OpenOptions {
        OpenOptions {
            delimiter: self.delimiter,
            header_mode: self.header_mode,
            header_offset_rows: self.header_offset_rows,
            ..OpenOptions::default()
        }
    }

    /// Checks the limits that apply when a file is opened with these settings.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(delimiter) = self.delimiter {
            ScannerDialect::rfc4180(delimiter)
                .validate(ByteEncodingClass::Utf8)
                .map_err(|_| DELIMITER_HELP.to_owned())?;
        }
        if self.header_offset_rows > MAX_FROZEN_HEADER_ROWS {
            return Err(format!(
                "`header_offset` can be at most {MAX_FROZEN_HEADER_ROWS}."
            ));
        }
        if self.header_mode == HeaderMode::FirstRow
            && self.header_offset_rows >= MAX_FROZEN_HEADER_ROWS
        {
            return Err(format!(
                "`header_offset` can be at most {} with a header row.",
                MAX_FROZEN_HEADER_ROWS - 1
            ));
        }
        Ok(())
    }

    /// Parses a version 1 profile. Errors name `file_name`, the line and the setting.
    pub fn parse_toml(file_name: &str, content: &str) -> Result<Self, String> {
        validate_document_chars(file_name, content)?;
        let settings = read_settings(file_name, content)?;

        // A newer version explains its own unknown settings, so it is checked first.
        let at = |line: usize| format!("{file_name} line {line}");
        match settings.iter().find(|setting| setting.key == "version") {
            None => {
                return Err(format!(
                    "{file_name}: missing `version = {FORMAT_PROFILE_VERSION}`."
                ));
            }
            Some(Setting {
                value: Value::Integer(FORMAT_PROFILE_VERSION),
                ..
            }) => {}
            Some(Setting {
                line,
                value: Value::Integer(version),
                ..
            }) => {
                return Err(format!(
                    "{}: version {version} is not supported. This version of Quarry reads version {FORMAT_PROFILE_VERSION}.",
                    at(*line)
                ));
            }
            Some(Setting { line, .. }) => {
                return Err(format!("{}: `version` must be a whole number.", at(*line)));
            }
        }

        let mut profile = Self::default();
        for Setting { key, line, value } in &settings {
            let result = match (key.as_str(), value) {
                ("version", _) => Ok(()),
                ("delimiter", Value::Text(text)) => {
                    parse_delimiter(text).map(|delimiter| profile.delimiter = delimiter)
                }
                ("header", Value::Text(text)) => {
                    parse_header_mode(text).map(|mode| profile.header_mode = mode)
                }
                ("header_offset", Value::Integer(rows)) => usize::try_from(*rows)
                    .map(|rows| profile.header_offset_rows = rows)
                    .map_err(|_| "the number is too large.".to_owned()),
                ("encoding", Value::Text(text)) => {
                    parse_encoding(text).map(|encoding| profile.encoding = encoding)
                }
                // The scanner underneath can split on other quote and escape bytes, but
                // searching, editing and saving cannot. Reject these instead of ignoring them.
                ("quote", Value::Text(text)) if text == "\"" => Ok(()),
                ("escape", Value::Text(text)) if text == "doubled" => Ok(()),
                ("quote", Value::Text(_)) => {
                    Err("Quarry reads only `\"` as the quote character.".to_owned())
                }
                ("escape", Value::Text(_)) => Err(
                    "Quarry reads only `\"doubled\"`, which writes a quote inside a field as two quotes."
                        .to_owned(),
                ),
                ("header_offset", Value::Text(_)) => Err("use a whole number.".to_owned()),
                ("delimiter" | "header" | "encoding" | "quote" | "escape", Value::Integer(_)) => {
                    Err("use a quoted value.".to_owned())
                }
                _ => return Err(format!("{}: unknown setting `{key}`.", at(*line))),
            };
            result.map_err(|error| format!("{} (`{key}`): {error}", at(*line)))?;
        }
        profile.validate().map_err(|error| {
            // Each value was checked on its own above, so only the offset can still be wrong.
            let line = settings.iter().find(|s| s.key == "header_offset");
            format!("{}: {error}", at(line.map_or(1, |setting| setting.line)))
        })?;
        Ok(profile)
    }

    /// Writes the profile as version 1 TOML. Automatic settings are left out.
    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "# Quarry format profile. Settings left out are detected automatically.\nversion = {FORMAT_PROFILE_VERSION}\n"
        );
        if let Some(delimiter) = self.delimiter {
            let text = match delimiter {
                b'\t' => "\\t".to_owned(),
                b'"' | b'\\' => format!("\\{}", delimiter as char),
                b' '..=b'~' => (delimiter as char).to_string(),
                other => format!("\\u{other:04X}"),
            };
            let _ = writeln!(out, "delimiter = \"{text}\"");
        }
        if self.header_mode != HeaderMode::Auto {
            let _ = writeln!(out, "header = \"{}\"", header_mode_id(self.header_mode));
        }
        if self.header_offset_rows > 0 {
            let _ = writeln!(out, "header_offset = {}", self.header_offset_rows);
        }
        if let Some(encoding) = self.encoding {
            let _ = writeln!(out, "encoding = \"{}\"", encoding_id(encoding));
        }
        out
    }
}

const DELIMITER_HELP: &str =
    "delimiter must be auto, tab, or one ASCII character other than a quote or line break";

/// Reads a delimiter setting: `auto`, `tab`, `\t` or a single ASCII character.
pub fn parse_delimiter(value: &str) -> Result<Option<u8>, String> {
    let delimiter = match value {
        "auto" => return Ok(None),
        "tab" | "\\t" => b'\t',
        _ => match value.as_bytes() {
            [byte] => *byte,
            _ => return Err(DELIMITER_HELP.into()),
        },
    };
    ScannerDialect::rfc4180(delimiter)
        .validate(ByteEncodingClass::Utf8)
        .map_err(|_| DELIMITER_HELP.to_owned())?;
    Ok(Some(delimiter))
}

/// Reads a header setting: `auto`, `first-row` or `none`.
pub fn parse_header_mode(value: &str) -> Result<HeaderMode, String> {
    match value {
        "auto" => Ok(HeaderMode::Auto),
        "first-row" => Ok(HeaderMode::FirstRow),
        "none" => Ok(HeaderMode::NoHeader),
        _ => Err("header must be auto, first-row, or none".into()),
    }
}

/// Reads an encoding setting: `auto` or a supported encoding.
pub fn parse_encoding(value: &str) -> Result<Option<Encoding>, String> {
    if value.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    value.parse().map(Some)
}

/// The value [`parse_header_mode`] reads back as `mode`.
pub fn header_mode_id(mode: HeaderMode) -> &'static str {
    match mode {
        HeaderMode::Auto => "auto",
        HeaderMode::FirstRow => "first-row",
        HeaderMode::NoHeader => "none",
    }
}

/// The value [`parse_encoding`] reads back as `encoding`.
pub fn encoding_id(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::Utf8 => "utf8",
        Encoding::Utf16Le => "utf16le",
        Encoding::Utf16Be => "utf16be",
        Encoding::Windows1252 => "windows1252",
        Encoding::Latin1 => "latin1",
    }
}

struct Setting {
    key: String,
    line: usize,
    value: Value,
}

enum Value {
    Text(String),
    Integer(u64),
}

/// Reads top-level `key = value` lines, where a value is a quoted string or whole number.
fn read_settings(file_name: &str, content: &str) -> Result<Vec<Setting>, String> {
    let mut cursor = TomlCursor::new(content);
    let mut settings: Vec<Setting> = Vec::new();
    let mut seen = HashSet::new();
    loop {
        cursor.skip_ws_comments_and_newlines();
        let Some(first) = cursor.peek_byte() else {
            return Ok(settings);
        };
        let line = cursor.line;
        let error = |message: &str| format!("{file_name} line {line}: {message}");
        if first == b'[' {
            return Err(error("sections are not used in a format profile."));
        }
        let key = if matches!(first, b'"' | b'\'') {
            cursor.parse_quoted_string().map_err(|e| error(&e))?
        } else {
            take_while(&mut cursor, |b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
            })
            .to_owned()
        };
        cursor.skip_horizontal_ws();
        if key.is_empty() || cursor.peek_byte() != Some(b'=') {
            return Err(error("expected `setting = value`."));
        }
        cursor.pos += 1;
        cursor.skip_horizontal_ws();
        let value = match cursor.peek_byte() {
            Some(b'"' | b'\'') => Value::Text(
                cursor
                    .parse_quoted_string()
                    .map_err(|e| error(&format!("`{key}`: {e}")))?,
            ),
            Some(b'0'..=b'9') => {
                let digits = take_while(&mut cursor, |b| b.is_ascii_digit());
                match digits.parse() {
                    // TOML does not allow leading zeros.
                    Ok(number) if digits == "0" || !digits.starts_with('0') => {
                        Value::Integer(number)
                    }
                    _ => return Err(error(&format!("`{key}`: invalid whole number."))),
                }
            }
            _ => {
                return Err(error(&format!(
                    "`{key}`: use a quoted value or a whole number."
                )));
            }
        };
        cursor
            .expect_end_of_line_or_eof()
            .map_err(|_| error(&format!("`{key}`: unexpected text after the value.")))?;
        if !seen.insert(key.clone()) {
            return Err(error(&format!("`{key}` is set twice.")));
        }
        settings.push(Setting { key, line, value });
    }
}

fn take_while<'a>(cursor: &mut TomlCursor<'a>, accept: impl Fn(u8) -> bool) -> &'a str {
    let start = cursor.pos;
    while cursor.peek_byte().is_some_and(&accept) {
        cursor.pos += 1;
    }
    &cursor.src[start..cursor.pos]
}

/// Names the desktop app shows for something other than a saved profile.
const RESERVED_NAMES: [&str; 2] = ["Automatic", "Custom settings"];

/// Checks a profile name, which is also its file name without `.toml`.
///
/// Names stay plain ASCII so the same file works on case-sensitive and case-insensitive
/// disks and cannot name a path.
pub fn validate_profile_name(name: &str) -> Result<(), FormatProfileError> {
    if RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(name)) {
        return Err(FormatProfileError::Invalid(format!(
            "\"{name}\" is reserved. Choose another profile name."
        )));
    }
    let bytes = name.as_bytes();
    let ends_are_alphanumeric = bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric);
    if ends_are_alphanumeric
        && bytes.len() <= MAX_FORMAT_PROFILE_NAME_BYTES
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'_'))
    {
        return Ok(());
    }
    Err(FormatProfileError::Invalid(format!(
        "Profile names use up to {MAX_FORMAT_PROFILE_NAME_BYTES} letters, digits, spaces, hyphens or underscores, and start and end with a letter or digit."
    )))
}

/// One file in the profile folder. An unreadable file keeps its name and its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatProfileEntry {
    pub name: String,
    pub profile: Result<FormatProfile, FormatProfileError>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormatProfileList {
    /// Sorted by name, ignoring ASCII case.
    pub entries: Vec<FormatProfileEntry>,
    /// The folder holds more entries than Quarry lists.
    pub truncated: bool,
}

/// The profile folder of one user. Symbolic links are followed only up to `root`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatProfileStore {
    root: PathBuf,
    components: Vec<&'static str>,
}

impl FormatProfileStore {
    /// The current user's profile folder. `None` without a home folder.
    pub fn for_current_user() -> Option<Self> {
        Self::in_config(&ConfigRoots::from_env(), current_os())
    }

    pub fn in_config(roots: &ConfigRoots, os: ConfigOs) -> Option<Self> {
        let (root, managed) = managed_xdg_dir(roots, os)?;
        let mut components = managed.to_vec();
        components.push(FORMATS_DIR);
        Some(Self { root, components })
    }

    /// Folder that holds the profiles. It may not exist yet.
    pub fn directory(&self) -> PathBuf {
        self.components
            .iter()
            .fold(self.root.clone(), |dir, name| dir.join(name))
    }

    /// Reads and checks one profile.
    pub fn load(&self, name: &str) -> Result<FormatProfile, FormatProfileError> {
        validate_profile_name(name)?;
        let not_found = || FormatProfileError::NotFound(name.to_owned());
        let dir = self.open()?.ok_or_else(not_found)?;
        read_profile(&dir, name)
    }

    /// Lists saved profiles. A missing folder is an empty list.
    pub fn list(&self) -> Result<FormatProfileList, FormatProfileError> {
        let Some(dir) = self.open()? else {
            return Ok(FormatProfileList::default());
        };
        let (mut names, mut truncated) = self.names(&dir)?;
        truncated |= names.len() > MAX_FORMAT_PROFILES;
        names.truncate(MAX_FORMAT_PROFILES);
        let entries = names
            .into_iter()
            .map(|name| FormatProfileEntry {
                profile: validate_profile_name(&name)
                    .map_err(|error| FormatProfileError::Invalid(format!("{name}.toml: {error}")))
                    .and_then(|()| read_profile(&dir, &name)),
                name,
            })
            .collect();
        Ok(FormatProfileList { entries, truncated })
    }

    /// Saves a profile atomically. Without `replace`, an existing name is an error, also
    /// when only its capitalization differs. Returns the name it was saved under, which
    /// keeps the capitalization of a replaced profile.
    pub fn save(
        &self,
        name: &str,
        profile: &FormatProfile,
        replace: bool,
    ) -> Result<String, FormatProfileError> {
        validate_profile_name(name)?;
        profile.validate().map_err(FormatProfileError::Invalid)?;
        let dir = self.create()?;
        let content = profile.to_toml();
        let existing = self.existing_name(&dir, name)?;
        let written = match &existing {
            Some(saved) if !replace => {
                return Err(FormatProfileError::AlreadyExists(saved.clone()));
            }
            Some(saved) => {
                let file_name = file_name(saved);
                // Renaming over the entry would also replace a symbolic link or a folder.
                dir.open_regular_file(Path::new(&file_name)).and_then(|_| {
                    dir.replace_regular_file_atomically(&file_name, content.as_bytes())
                })
            }
            None => dir.write_new_regular_file_atomically(&file_name(name), content.as_bytes()),
        };
        written.map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => FormatProfileError::AlreadyExists(name.to_owned()),
            _ => self.io_error("save the profile in", &error),
        })?;
        Ok(existing.unwrap_or_else(|| name.to_owned()))
    }

    /// The saved spelling of `name`: the same one if it exists, else the only one that
    /// differs in capitalization.
    fn existing_name(
        &self,
        dir: &ContainedDir,
        name: &str,
    ) -> Result<Option<String>, FormatProfileError> {
        let (names, incomplete) = self.names(dir)?;
        let mut variants = names
            .iter()
            .filter(|saved| saved.eq_ignore_ascii_case(name));
        if names.iter().any(|saved| saved == name) {
            return Ok(Some(name.to_owned()));
        }
        // Files beyond the scan could have this name or another spelling of it.
        if incomplete {
            return Err(FormatProfileError::Invalid(format!(
                "{} holds too many files to tell whether \"{name}\" is taken.",
                self.directory().display()
            )));
        }
        match (variants.next(), variants.next()) {
            (None, _) => Ok(None),
            (Some(only), None) => Ok(Some(only.clone())),
            (Some(first), Some(second)) => Err(FormatProfileError::Invalid(format!(
                "\"{first}\" and \"{second}\" differ only in capitalization. Use one of these names."
            ))),
        }
    }

    pub fn delete(&self, name: &str) -> Result<(), FormatProfileError> {
        validate_profile_name(name)?;
        let not_found = || FormatProfileError::NotFound(name.to_owned());
        let dir = self.open()?.ok_or_else(not_found)?;
        dir.remove_regular_file(&file_name(name))
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => not_found(),
                _ => self.io_error("delete the profile in", &error),
            })
    }

    fn open(&self) -> Result<Option<ContainedDir>, FormatProfileError> {
        match ContainedDir::open_directory_under_root(&self.root, &self.components) {
            Ok(dir) => Ok(Some(dir)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(self.io_error("open", &error)),
        }
    }

    fn create(&self) -> Result<ContainedDir, FormatProfileError> {
        let opened = match std::fs::symlink_metadata(&self.root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ContainedDir::ensure_directory(&self.root).map(drop)
            }
            Err(error) => Err(error),
            Ok(_) => Ok(()),
        }
        .and_then(|()| ContainedDir::ensure_directory_under_root(&self.root, &self.components));
        opened.map_err(|error| self.io_error("create", &error))
    }

    /// Names of the visible TOML files in `dir`, sorted, and whether the scan stopped early.
    /// Files that break the naming rules are included, so a list can explain them.
    fn names(&self, dir: &ContainedDir) -> Result<(Vec<String>, bool), FormatProfileError> {
        let entries = std::fs::read_dir(dir.path()).map_err(|e| self.io_error("read", &e))?;
        let mut names = Vec::new();
        let mut truncated = false;
        for (scanned, entry) in entries.enumerate() {
            if scanned == MAX_SCAN_ENTRIES {
                truncated = true;
                break;
            }
            let entry = entry.map_err(|e| self.io_error("read", &e))?;
            if let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".toml"))
                .filter(|name| !name.starts_with('.') && !name.chars().any(char::is_control))
            {
                names.push(name.to_owned());
            }
        }
        names.sort_by_cached_key(|name| (name.to_ascii_lowercase(), name.clone()));
        Ok((names, truncated))
    }

    fn io_error(&self, action: &str, error: &io::Error) -> FormatProfileError {
        FormatProfileError::Io(format!(
            "Could not {action} {}: {error}. Symbolic links are not followed there.",
            self.directory().display()
        ))
    }
}

fn file_name(name: &str) -> String {
    format!("{name}.toml")
}

fn read_profile(dir: &ContainedDir, name: &str) -> Result<FormatProfile, FormatProfileError> {
    let file_name = file_name(name);
    let file = dir
        .open_regular_file(Path::new(&file_name))
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => FormatProfileError::NotFound(name.to_owned()),
            _ => FormatProfileError::Io(format!(
                "Could not open {file_name}: {error}. A profile must be a regular file."
            )),
        })?;
    let mut raw = Vec::new();
    file.take(MAX_FORMAT_PROFILE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|error| FormatProfileError::Io(format!("Could not read {file_name}: {error}")))?;
    if raw.len() as u64 > MAX_FORMAT_PROFILE_BYTES {
        return Err(FormatProfileError::Invalid(format!(
            "{file_name} is larger than {} KiB.",
            MAX_FORMAT_PROFILE_BYTES / 1024
        )));
    }
    let content = String::from_utf8(raw)
        .map_err(|_| FormatProfileError::Invalid(format!("{file_name} is not UTF-8 text.")))?;
    FormatProfile::parse_toml(&file_name, &content).map_err(FormatProfileError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(content: &str) -> Result<FormatProfile, String> {
        FormatProfile::parse_toml("bank.toml", content)
    }

    fn store(home: &Path) -> FormatProfileStore {
        let roots = ConfigRoots {
            home: Some(home.to_path_buf()),
            ..ConfigRoots::default()
        };
        FormatProfileStore::in_config(&roots, ConfigOs::Unix).unwrap()
    }

    const BANK: FormatProfile = FormatProfile {
        delimiter: Some(b';'),
        header_mode: HeaderMode::FirstRow,
        header_offset_rows: 2,
        encoding: Some(Encoding::Windows1252),
    };

    #[test]
    fn every_setting_round_trips_and_automatic_settings_are_left_out() {
        for delimiter in (0..=127u8).filter(|b| !matches!(b, b'"' | b'\r' | b'\n')) {
            let profile = FormatProfile {
                delimiter: Some(delimiter),
                ..BANK
            };
            assert_eq!(parse(&profile.to_toml()), Ok(profile), "{delimiter:#x}");
        }
        for encoding in Encoding::ALL {
            let profile = FormatProfile {
                encoding: Some(encoding),
                ..FormatProfile::default()
            };
            assert_eq!(parse(&profile.to_toml()), Ok(profile));
        }
        for header_mode in [HeaderMode::Auto, HeaderMode::FirstRow, HeaderMode::NoHeader] {
            let profile = FormatProfile {
                header_mode,
                ..FormatProfile::default()
            };
            assert_eq!(parse(&profile.to_toml()), Ok(profile));
        }
        let automatic = FormatProfile::default().to_toml();
        assert_eq!(automatic.lines().count(), 2, "{automatic}");
        assert_eq!(parse(&automatic), Ok(FormatProfile::default()));
    }

    #[test]
    fn hand_written_spellings_are_accepted() {
        let written = "\u{20}# ours\r\nversion = 1 # schema\r\n\"delimiter\"='tab'\nheader = \"auto\"\nencoding = \"UTF-16LE\"\nquote = '\"'\nescape = \"doubled\"";
        let profile = parse(written).unwrap();
        assert_eq!(profile.delimiter, Some(b'\t'));
        assert_eq!(profile.header_mode, HeaderMode::Auto);
        assert_eq!(profile.encoding, Some(Encoding::Utf16Le));
    }

    #[test]
    fn anything_unexpected_is_an_error_that_names_the_line() {
        for (content, expected) in [
            ("", "bank.toml: missing `version = 1`."),
            ("delimiter = \";\"\n", "missing `version = 1`"),
            (
                "version = 2\nlocale = \"de\"\n",
                "version 2 is not supported",
            ),
            ("version = \"1\"", "`version` must be a whole number"),
            ("version = 01", "invalid whole number"),
            ("version = 1.0", "unexpected text after the value"),
            (
                "version = 1\ndelimeter = \";\"",
                "line 2: unknown setting `delimeter`",
            ),
            (
                "version = 1\npath = \"/tmp/a.csv\"",
                "line 2: unknown setting `path`",
            ),
            ("version = 1\nversion = 1", "line 2: `version` is set twice"),
            ("version = 1\n[format]", "line 2: sections are not used"),
            (
                "version = 1\ndelimiter = \"||\"",
                "line 2 (`delimiter`): delimiter must be",
            ),
            ("version = 1\ndelimiter = \"\\\"\"", "delimiter must be"),
            ("version = 1\ndelimiter = \"\\n\"", "delimiter must be"),
            ("version = 1\ndelimiter = \"é\"", "delimiter must be"),
            ("version = 1\ndelimiter = 9", "use a quoted value"),
            (
                "version = 1\nheader = \"yes\"",
                "header must be auto, first-row, or none",
            ),
            ("version = 1\nheader_offset = \"2\"", "use a whole number"),
            (
                "version = 1\nheader_offset = -1",
                "use a quoted value or a whole number",
            ),
            (
                "version = 1\nheader_offset = 17",
                "line 2: `header_offset` can be at most 16",
            ),
            (
                "version = 1\nheader = \"first-row\"\nheader_offset = 16",
                "line 3: `header_offset` can be at most 15 with a header row",
            ),
            (
                "version = 1\nheader_offset = 99999999999999999999",
                "invalid whole number",
            ),
            ("version = 1\nencoding = \"ebcdic\"", "encoding must be"),
            (
                "version = 1\nquote = \"'\"",
                "reads only `\"` as the quote character",
            ),
            ("version = 1\nescape = \"\\\\\"", "reads only `\"doubled\"`"),
            (
                "version = 1\nheader = \"none",
                "unclosed double-quoted string",
            ),
            ("version = 1\nheader", "expected `setting = value`"),
            (
                "version = 1\nheader = true",
                "use a quoted value or a whole number",
            ),
            ("version = 1\rheader = \"none\"", "bare carriage return"),
        ] {
            let error = parse(content).unwrap_err();
            assert!(error.starts_with("bank.toml"), "{content:?}: {error}");
            assert!(error.contains(expected), "{content:?}: {error}");
        }
    }

    #[test]
    fn names_cannot_leave_the_folder() {
        for name in ["Bank export 2026", "a", "x_y-z", &"n".repeat(64)] {
            assert_eq!(validate_profile_name(name), Ok(()), "{name:?}");
        }
        for name in [
            "",
            " ",
            "a ",
            " a",
            "-a",
            ".hidden",
            "../a",
            "/tmp/a",
            "a/b",
            "a\\b",
            "a.b",
            "a\0b",
            "Größe",
            &"n".repeat(65),
            "automatic",
            "Custom Settings",
        ] {
            assert!(validate_profile_name(name).is_err(), "{name:?}");
        }
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        for result in [
            store.load("../a").map(drop),
            store.delete("../a"),
            store.save("../a", &BANK, true).map(drop),
        ] {
            assert!(matches!(result, Err(FormatProfileError::Invalid(_))));
        }
        assert!(!store.directory().exists());
    }

    #[test]
    fn saving_replaces_only_when_asked_and_ignores_case() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        assert_eq!(store.list(), Ok(FormatProfileList::default()));
        assert_eq!(
            store.load("Bank"),
            Err(FormatProfileError::NotFound("Bank".into()))
        );

        store.save("Bank", &BANK, false).unwrap();
        assert_eq!(store.load("Bank"), Ok(BANK));
        let tab = FormatProfile {
            delimiter: Some(b'\t'),
            ..FormatProfile::default()
        };
        for name in ["Bank", "bank"] {
            assert_eq!(
                store.save(name, &tab, false),
                Err(FormatProfileError::AlreadyExists("Bank".into()))
            );
        }
        assert_eq!(store.load("Bank"), Ok(BANK));
        assert_eq!(store.save("bank", &tab, true), Ok("Bank".into()));
        store.save("Archive", &BANK, false).unwrap();
        let list = store.list().unwrap();
        assert_eq!(
            list.entries,
            [
                FormatProfileEntry {
                    name: "Archive".into(),
                    profile: Ok(BANK)
                },
                FormatProfileEntry {
                    name: "Bank".into(),
                    profile: Ok(tab)
                },
            ]
        );
        // Publishing leaves no staging files behind.
        assert_eq!(std::fs::read_dir(store.directory()).unwrap().count(), 2);

        store.delete("Bank").unwrap();
        assert_eq!(
            store.delete("Bank"),
            Err(FormatProfileError::NotFound("Bank".into()))
        );
        assert_eq!(store.list().unwrap().entries.len(), 1);
    }

    #[test]
    fn a_broken_file_stays_listed_with_its_reason() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        store.save("good", &BANK, false).unwrap();
        let dir = store.directory();
        std::fs::write(dir.join("typo.toml"), "version = 1\nheeder = \"none\"\n").unwrap();
        std::fs::write(dir.join("huge.toml"), vec![b'#'; 64 * 1024 + 1]).unwrap();
        std::fs::write(dir.join("binary.toml"), b"version = 1\n# \xff\n").unwrap();
        std::fs::write(dir.join("Größe.toml"), "version = 1\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "not a profile").unwrap();
        std::fs::write(dir.join(".hidden.toml"), "version = 1\n").unwrap();
        std::fs::create_dir(dir.join("folder.toml")).unwrap();

        let list = store.list().unwrap();
        let broken: Vec<_> = list
            .entries
            .iter()
            .filter(|entry| entry.profile.is_err())
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(broken, ["binary", "folder", "Größe", "huge", "typo"]);
        assert_eq!(list.entries.len(), 6);
        assert!(!list.truncated);
    }

    #[test]
    fn long_lists_say_that_they_are_cut() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        store.save("000", &BANK, false).unwrap();
        for index in 1..=MAX_FORMAT_PROFILES {
            std::fs::write(
                store.directory().join(format!("{index:03}.toml")),
                "version = 1\n",
            )
            .unwrap();
        }
        let list = store.list().unwrap();
        assert!(list.truncated);
        assert_eq!(list.entries.len(), MAX_FORMAT_PROFILES);
        assert_eq!(list.entries[0].name, "000");
    }

    #[test]
    fn a_full_folder_does_not_hide_a_taken_name() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        store.save("Bank", &BANK, false).unwrap();
        for index in 0..=MAX_SCAN_ENTRIES {
            std::fs::write(store.directory().join(format!("{index}.txt")), "").unwrap();
        }
        // Whether the scan saw "Bank" depends on the disk, but it never writes a second one.
        assert!(store.save("bank", &BANK, false).is_err());
        assert!(store.save("bank", &FormatProfile::default(), true).is_err());
        assert!(store.save("Other", &BANK, false).is_err());
        assert_eq!(store.load("Bank"), Ok(BANK));
    }

    #[cfg(unix)]
    #[test]
    fn replacing_needs_one_regular_file_with_that_name() {
        use std::os::unix::fs::symlink;

        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        store.save("Bank", &BANK, false).unwrap();
        let dir = store.directory();
        let outside = home.path().join("outside.toml");
        std::fs::write(&outside, "version = 1\n").unwrap();
        symlink(&outside, dir.join("live.toml")).unwrap();
        symlink(home.path().join("gone"), dir.join("dangling.toml")).unwrap();
        std::fs::create_dir(dir.join("folder.toml")).unwrap();
        for name in ["live", "dangling", "folder"] {
            assert!(store.save(name, &BANK, true).is_err(), "{name}");
        }
        for name in ["live", "dangling"] {
            let entry = std::fs::symlink_metadata(dir.join(format!("{name}.toml"))).unwrap();
            assert!(entry.is_symlink(), "{name}");
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "version = 1\n");

        // Two spellings can only exist side by side on a case-sensitive disk.
        if dir.join("bank.toml").exists() {
            return;
        }
        std::fs::write(dir.join("bank.toml"), "version = 1\n").unwrap();
        let tab = FormatProfile {
            delimiter: Some(b'\t'),
            ..FormatProfile::default()
        };
        store.save("bank", &tab, true).unwrap();
        assert_eq!(store.load("bank"), Ok(tab));
        assert_eq!(store.load("Bank"), Ok(BANK));
        assert!(matches!(
            store.save("BANK", &tab, true),
            Err(FormatProfileError::Invalid(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn links_below_the_home_folder_are_refused() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        store.save("real", &BANK, false).unwrap();
        let dir = store.directory();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.join("real.toml")), 0o600);
        assert_eq!(mode(&dir), 0o700);

        let outside = home.path().join("outside.toml");
        std::fs::write(&outside, "version = 1\n").unwrap();
        symlink(&outside, dir.join("linked.toml")).unwrap();
        assert!(matches!(
            store.load("linked"),
            Err(FormatProfileError::Io(_))
        ));
        assert!(matches!(
            store.delete("linked"),
            Err(FormatProfileError::Io(_))
        ));
        assert!(outside.exists());

        std::fs::rename(&dir, home.path().join("moved")).unwrap();
        symlink(home.path().join("moved"), &dir).unwrap();
        assert!(matches!(store.list(), Err(FormatProfileError::Io(_))));
        assert!(matches!(
            store.save("new", &BANK, false),
            Err(FormatProfileError::Io(_))
        ));
    }
}
