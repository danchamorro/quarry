//! Versioned, opt-in, local JSON presets. A preset binds to the exact input
//! schema. It contains no rows, paths, filters or destination permissions.
use super::syntax::{Cursor, quote, quote_fits};
use super::{Control, Field, Kind, MAX_PROFILE_BYTES, Mapping, Shape};
use crate::{FilterExportOutcome, MAX_TRANSFORMATION_COLUMNS, export::ExportTarget};
use std::collections::HashMap;
use std::fmt::Write;
use std::io::Read;
use std::path::Path;

const PROFILE_LIMIT: &str = "Preset exceeds 16 MiB.";

fn quoted(out: &mut String, value: &str) -> Result<(), String> {
    if !quote_fits(value, MAX_PROFILE_BYTES.saturating_sub(out.len())) {
        return Err(PROFILE_LIMIT.into());
    }
    quote(out, value);
    Ok(())
}

fn strings(
    out: &mut String,
    values: impl Iterator<Item = Option<impl AsRef<str>>>,
) -> Result<(), String> {
    out.push('[');
    for (i, value) in values.enumerate() {
        if i != 0 {
            out.push(',');
        }
        if let Some(value) = value {
            quoted(out, value.as_ref())?;
        } else {
            if out.len() > MAX_PROFILE_BYTES - 4 {
                return Err(PROFILE_LIMIT.into());
            }
            out.push_str("null");
        }
    }
    out.push(']');
    Ok(())
}

#[test]
fn profile_bounds_header_escaping_before_appending_the_value() {
    let value = "\u{1}".repeat(MAX_PROFILE_BYTES / 6 + 1);
    let mut out = String::new();
    assert_eq!(
        strings(&mut out, [Some(&value)].into_iter()).unwrap_err(),
        PROFILE_LIMIT
    );
    assert_eq!(out, "[");
    let mapping = Mapping::new(&[Some("small".into())], [0]);
    assert!(
        mapping
            .profile_json(&[Some(value)])
            .unwrap_err()
            .contains("16 MiB")
    );
}

// Escape control characters and bound the amount of untrusted header text
// shown in a terminal or dialog. Never include data rows in preset diagnostics.
fn header_label(header: Option<&str>) -> String {
    match header {
        None => "an unnamed column".to_owned(),
        Some(name) => {
            let mut chars = name.chars();
            let mut label = chars.by_ref().take(48).collect::<String>();
            if chars.next().is_some() {
                label.push('…');
            }
            format!("{label:?}")
        }
    }
}

impl Mapping {
    pub fn profile_json(&self, headers: &[Option<String>]) -> Result<String, String> {
        self.validate(headers.len())?;
        let mut out = String::from("{\n  \"version\": 1,\n  \"headers\": ");
        strings(&mut out, headers.iter().map(Option::as_deref))?;
        write!(out, ",\n  \"format\": \"{}\",\n  \"shape\": \"{}\",\n  \"indent\": {},\n  \"keyColumn\": {},\n  \"keyStyle\": \"{}\",\n  \"nest\": ",
            self.format.as_str(), self.shape.as_str(), self.indent,
            self.key_column.map_or_else(|| "null".into(), |n| (n+1).to_string()), self.key_style.as_str()).unwrap();
        if let Some(nest) = &self.nest {
            quoted(&mut out, nest)?;
        } else {
            out.push_str("null");
        }
        write!(out, ",\n  \"empty\": \"{}\",\n  \"missing\": \"{}\",\n  \"safeIntegers\": {},\n  \"nullValues\": ",
            self.empty.as_str(),self.missing.as_str(), self.safe_integers).unwrap();
        strings(&mut out, self.null_values.iter().map(Some))?;
        out.push_str(",\n  \"fields\": [\n");
        for (i, f) in self.fields.iter().enumerate() {
            if i != 0 {
                out.push_str(",\n");
            }
            write!(out, "    {{\"column\": {}, \"key\": ", f.column + 1).unwrap();
            quoted(&mut out, &f.key)?;
            write!(
                out,
                ", \"type\": \"{}\", \"included\": {}, \"separator\": ",
                f.kind.as_str(),
                f.included
            )
            .unwrap();
            // An unfinished separator on an excluded column must neither
            // block export nor create an unusable preset when re-enabled.
            let separator = if super::valid_separator(&f.separator) {
                &f.separator
            } else {
                "|"
            };
            quoted(&mut out, separator)?;
            out.push('}');
            if out.len() > MAX_PROFILE_BYTES - 8 {
                return Err(PROFILE_LIMIT.into());
            }
        }
        out.push_str("\n  ]\n}\n");
        Ok(out)
    }

    pub fn from_profile_json(text: &str, headers: &[Option<String>]) -> Result<Self, String> {
        Profile::parse(text)?.strict(headers)
    }

    pub fn load_profile(path: &Path, headers: &[Option<String>]) -> Result<Self, String> {
        Profile::read(path)?.strict(headers)
    }

    /// Prepare a proposed mapping for explicit review if the schema changed.
    /// Exact positional matches keep supporting headerless and duplicate inputs.
    pub fn review_profile(path: &Path, headers: &[Option<String>]) -> Result<ProfileMatch, String> {
        let profile = Profile::read(path)?;
        if profile.headers == headers {
            return Ok(ProfileMatch {
                mapping: profile.mapping,
                changes: Vec::new(),
            });
        }
        profile.by_name(headers)
    }

    /// A CLI caller opting into matching by name always requires unique names,
    /// even when this particular file happens to have the same column order.
    pub fn load_profile_by_name(path: &Path, headers: &[Option<String>]) -> Result<Self, String> {
        Ok(Profile::read(path)?.by_name(headers)?.mapping)
    }
}

/// All column numbers in this model are zero-based. A moved or newly ignored
/// column points into the current headers. A removed name has no such index.
#[derive(Debug, Eq, PartialEq)]
pub enum HeaderChange {
    Moved { from: usize, to: usize },
    Added(usize),
    Removed { from: usize, name: String },
}

#[derive(Debug)]
pub struct ProfileMatch {
    pub mapping: Mapping,
    pub changes: Vec<HeaderChange>,
}

struct Profile {
    headers: Vec<Option<String>>,
    mapping: Mapping,
}

impl Profile {
    fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_PROFILE_BYTES {
            return Err("Preset exceeds 16 MiB.".into());
        }
        let mut parser = Cursor::for_profile(text);
        // JSON object member order is immaterial. Decode indices against the
        // preset's own width before attempting a match against the new file.
        let mut mapping = Mapping::new(&[], []);
        let mut version = None;
        let mut headers = None;
        let mut shape = None;
        parser.object(|name, c| {
            match name {
                "version" => version = Some(c.unsigned()?),
                "headers" => {
                    let mut saved = Vec::new();
                    c.array(|c| {
                        if saved.len() >= MAX_TRANSFORMATION_COLUMNS {
                            return Err("Too many preset headers.".into());
                        }
                        let item = if c.null() {
                            None
                        } else {
                            Some(c.string()?.into_owned())
                        };
                        saved.push(item);
                        Ok(())
                    })?;
                    headers = Some(saved);
                }
                "format" => mapping.format = c.string()?.parse()?,
                "shape" => shape = Some(c.string()?.parse()?),
                "keyStyle" => mapping.key_style = c.string()?.parse()?,
                "keyColumn" => {
                    mapping.key_column = if c.null() {
                        None
                    } else {
                        Some(column(c, MAX_TRANSFORMATION_COLUMNS)?)
                    }
                }
                "nest" => {
                    mapping.nest = if c.null() {
                        None
                    } else {
                        Some(c.string()?.into_owned())
                    }
                }
                "indent" => {
                    mapping.indent = c.unsigned()?.try_into().map_err(|_| "Invalid indent.")?
                }
                "empty" => mapping.empty = c.string()?.parse()?,
                "missing" => mapping.missing = c.string()?.parse()?,
                "safeIntegers" => mapping.safe_integers = c.boolean()?,
                "nullValues" => c.array(|c| {
                    if mapping.null_values.len() >= 64 {
                        return Err("Too many null markers.".into());
                    }
                    mapping.null_values.push(c.string()?.into_owned());
                    Ok(())
                })?,
                "fields" => c.array(|c| {
                    if mapping.fields.len() >= MAX_TRANSFORMATION_COLUMNS {
                        return Err("Too many mapped fields.".into());
                    }
                    let mut index = None;
                    let mut key = None;
                    let mut kind = Kind::Text;
                    let mut included = true;
                    let mut separator = "|".to_owned();
                    c.object(|key_name, c| {
                        match key_name {
                            "column" => index = Some(column(c, MAX_TRANSFORMATION_COLUMNS)?),
                            "key" => key = Some(c.string()?.into_owned()),
                            "included" => included = c.boolean()?,
                            "type" => kind = c.string()?.parse()?,
                            "separator" => {
                                let value = c.string()?;
                                if value.len() > super::MAX_SEPARATOR_BYTES {
                                    return Err("Preset list separator exceeds 128 bytes.".into());
                                }
                                separator = value.into_owned();
                            }
                            _ => return Err(format!("Unknown field setting {key_name:?}.")),
                        }
                        Ok(())
                    })?;
                    mapping.fields.push(Field {
                        column: index.ok_or("Preset field needs a column.")?,
                        key: key.ok_or("Preset field needs an output key.")?,
                        kind,
                        included,
                        separator,
                    });
                    Ok(())
                })?,
                _ => return Err(format!("Unknown JSON preset setting {name:?}.")),
            }
            Ok(())
        })?;
        parser.finish()?;
        let (Some(1), Some(headers)) = (version, headers) else {
            return Err(
                "Expected a Quarry JSON export preset with version 1 and input headers.".into(),
            );
        };
        mapping.shape = shape.unwrap_or_else(|| Mapping::new(&headers, []).shape);
        mapping.validate(headers.len())?;
        Ok(Self { headers, mapping })
    }

    fn read(path: &Path) -> Result<Self, String> {
        let input = crate::open_regular_file_nofollow(path).map_err(|e| e.to_string())?;
        let mut text = String::new();
        input
            .take(MAX_PROFILE_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        Self::parse(&text)
    }

    fn strict(self, headers: &[Option<String>]) -> Result<Mapping, String> {
        for (n, saved) in self.headers.iter().enumerate() {
            if headers.get(n) != Some(saved) {
                return Err(format!(
                    "Preset header mismatch at column {}. Expected {}, found {}. Review the input or use --match-headers for reordered columns.",
                    n + 1,
                    header_label(saved.as_deref()),
                    headers
                        .get(n)
                        .map(|s| header_label(s.as_deref()))
                        .unwrap_or_else(|| "a missing column".into())
                ));
            }
        }
        if headers.len() > self.headers.len() {
            let n = self.headers.len();
            return Err(format!(
                "The input has an extra column {} ({}). Review the preset or use --match-headers to exclude new columns.",
                n + 1,
                header_label(headers[n].as_deref())
            ));
        }
        Ok(self.mapping)
    }

    fn by_name(self, headers: &[Option<String>]) -> Result<ProfileMatch, String> {
        let previous = positions(&self.headers, "preset")?;
        let current = positions(headers, "input")?;
        let mut changes = Vec::new();
        let mut lookup = Vec::with_capacity(self.headers.len());
        for (from, name) in self.headers.iter().enumerate() {
            let name = name.as_deref().expect("checked by positions");
            let destination = current.get(name).copied();
            lookup.push(destination);
            match destination {
                Some(to) if to != from => changes.push(HeaderChange::Moved { from, to }),
                None => changes.push(HeaderChange::Removed {
                    from,
                    name: name.to_owned(),
                }),
                _ => {}
            }
        }
        let missing = |index: usize| {
            format!(
                "Missing required header {} from preset column {}. Check the spelling or update the mapping.",
                header_label(self.headers[index].as_deref()),
                index + 1
            )
        };
        let mut mapping = self.mapping;
        if let Some(key) = mapping.key_column {
            mapping.key_column = lookup[key];
            if mapping.shape == Shape::Map && mapping.key_column.is_none() {
                return Err(missing(key));
            }
        }
        let mut fields = Vec::with_capacity(headers.len());
        for mut field in mapping.fields {
            if let Some(to) = lookup[field.column] {
                field.column = to;
                fields.push(field);
            } else if field.included {
                return Err(missing(field.column));
            }
        }
        // Never opt a newly arrived column into an export. Keep it available
        // as an unchecked field if the user later wants to edit the mapping.
        for (to, name) in headers.iter().enumerate() {
            let name = name.as_deref().expect("checked by positions");
            if !previous.contains_key(name) {
                changes.push(HeaderChange::Added(to));
                fields.push(Field {
                    column: to,
                    key: name.to_owned(),
                    included: false,
                    kind: Kind::Text,
                    separator: "|".into(),
                });
            }
        }
        mapping.fields = fields;
        mapping.validate(headers.len())?;
        Ok(ProfileMatch { mapping, changes })
    }
}

fn positions<'a>(
    headers: &'a [Option<String>],
    source: &str,
) -> Result<HashMap<&'a str, usize>, String> {
    if headers.len() > MAX_TRANSFORMATION_COLUMNS {
        return Err("Too many headers for JSON export.".into());
    }
    let mut by_name = HashMap::with_capacity(headers.len());
    for (i, header) in headers.iter().enumerate() {
        let Some(name) = header.as_deref().filter(|h| !h.trim().is_empty()) else {
            return Err(format!(
                "Cannot match by name. The {source} has a blank header at column {}.",
                i + 1
            ));
        };
        if let Some(first) = by_name.insert(name, i) {
            return Err(format!(
                "Cannot match by name. The {source} has duplicate header {} at columns {} and {}.",
                header_label(Some(name)),
                first + 1,
                i + 1
            ));
        }
    }
    Ok(by_name)
}

impl Mapping {
    pub fn save_profile(&self, path: &Path, headers: &[Option<String>]) -> Result<(), String> {
        self.save_profile_with_control(path, headers, &Control::default())
    }

    /// Cancellation remains possible until the staged preset is published.
    pub fn save_profile_with_control(
        &self,
        path: &Path,
        headers: &[Option<String>],
        control: &Control,
    ) -> Result<(), String> {
        let data = self.profile_json(headers)?;
        crate::reject_compressed_destination(path).map_err(|e| e.to_string())?;
        if path.try_exists().map_err(|e| e.to_string())? {
            return Err("A file already exists. Choose a new preset name.".into());
        }
        let mut target =
            ExportTarget::new_combined(vec![], path.to_path_buf()).map_err(|e| e.to_string())?;
        target
            .write_raw_all(data.as_bytes())
            .map_err(|e| e.to_string())?;
        match target
            .publish(0, data.len() as u64, &control.cancel)
            .map_err(|e| e.to_string())?
        {
            FilterExportOutcome::Complete(_) => Ok(()),
            FilterExportOutcome::Cancelled => Err("Preset write cancelled.".into()),
        }
    }
}

fn column(cursor: &mut Cursor<'_>, width: usize) -> Result<usize, String> {
    cursor
        .unsigned()?
        .checked_sub(1)
        .filter(|&n| n < width)
        .ok_or_else(|| "Invalid one-based column in JSON preset.".into())
}
