//! Versioned, opt-in, local JSON presets. A preset binds to the exact input
//! schema. It contains no rows, paths, filters or destination permissions.
use super::syntax::{Cursor, quote};
use super::{Field, Kind, MAX_PROFILE_BYTES, Mapping};
use crate::{FilterExportOutcome, MAX_TRANSFORMATION_COLUMNS, export::ExportTarget};
use std::fmt::Write;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::AtomicBool;

fn strings(out: &mut String, values: impl Iterator<Item = Option<impl AsRef<str>>>) {
    out.push('[');
    for (i, value) in values.enumerate() {
        if i != 0 {
            out.push(',');
        }
        if let Some(value) = value {
            quote(out, value.as_ref());
        } else {
            out.push_str("null");
        }
    }
    out.push(']');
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
        strings(&mut out, headers.iter().map(Option::as_deref));
        write!(out, ",\n  \"format\": \"{}\",\n  \"shape\": \"{}\",\n  \"indent\": {},\n  \"keyColumn\": {},\n  \"keyStyle\": \"{}\",\n  \"nest\": ",
            self.format.as_str(), self.shape.as_str(), self.indent,
            self.key_column.map_or_else(|| "null".into(), |n| (n+1).to_string()), self.key_style.as_str()).unwrap();
        if let Some(nest) = &self.nest {
            quote(&mut out, nest);
        } else {
            out.push_str("null");
        }
        write!(out, ",\n  \"empty\": \"{}\",\n  \"missing\": \"{}\",\n  \"safeIntegers\": {},\n  \"nullValues\": ",
            self.empty.as_str(),self.missing.as_str(), self.safe_integers).unwrap();
        strings(&mut out, self.null_values.iter().map(Some));
        out.push_str(",\n  \"fields\": [\n");
        for (i, f) in self.fields.iter().enumerate() {
            if i != 0 {
                out.push_str(",\n");
            }
            write!(out, "    {{\"column\": {}, \"key\": ", f.column + 1).unwrap();
            quote(&mut out, &f.key);
            write!(
                out,
                ", \"type\": \"{}\", \"included\": {}, \"separator\": ",
                f.kind.as_str(),
                f.included
            )
            .unwrap();
            quote(&mut out, &f.separator);
            out.push('}');
            if out.len() > MAX_PROFILE_BYTES - 8 {
                return Err("Preset exceeds 16 MiB.".into());
            }
        }
        out.push_str("\n  ]\n}\n");
        Ok(out)
    }

    pub fn from_profile_json(text: &str, headers: &[Option<String>]) -> Result<Self, String> {
        if text.len() > MAX_PROFILE_BYTES {
            return Err("Preset exceeds 16 MiB.".into());
        }
        let mut parser = Cursor::for_profile(text);
        let mut mapping = Self::new(headers, []);
        let mut version = None;
        let mut bound = false;
        parser.object(|name, c| {
            match name {
                "version" => version = Some(c.unsigned()?),
                "headers" => {
                    let mut n = 0;
                    c.array(|c| {
                        let item = if c.null() { None } else { Some(c.string()?) };
                        if headers.get(n).map(Option::as_deref) != Some(item.as_deref()) {
                            return Err(format!(
                                "Preset header mismatch at column {}. Expected {}, found {}.",
                                n + 1,
                                header_label(item.as_deref()),
                                headers
                                    .get(n)
                                    .map(|s| header_label(s.as_deref()))
                                    .unwrap_or_else(|| "a missing column".into())
                            ));
                        }
                        n += 1;
                        Ok(())
                    })?;
                    if n != headers.len() {
                        return Err(format!(
                            "The input has an extra column {} ({}). Review the preset.",
                            n + 1,
                            header_label(headers[n].as_deref())
                        ));
                    }
                    bound = true;
                }
                "format" => mapping.format = c.string()?.parse()?,
                "shape" => mapping.shape = c.string()?.parse()?,
                "keyStyle" => mapping.key_style = c.string()?.parse()?,
                "keyColumn" => {
                    mapping.key_column = if c.null() {
                        None
                    } else {
                        Some(column(c, headers.len())?)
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
                            "column" => index = Some(column(c, headers.len())?),
                            "key" => key = Some(c.string()?.into_owned()),
                            "included" => included = c.boolean()?,
                            "type" => kind = c.string()?.parse()?,
                            "separator" => separator = c.string()?.into_owned(),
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
        if version != Some(1) || !bound {
            return Err(
                "Expected a Quarry JSON export preset with version 1 and input headers.".into(),
            );
        }
        mapping.validate(headers.len())?;
        Ok(mapping)
    }

    pub fn load_profile(path: &Path, headers: &[Option<String>]) -> Result<Self, String> {
        let input = crate::open_regular_file_nofollow(path).map_err(|e| e.to_string())?;
        let mut text = String::new();
        input
            .take(MAX_PROFILE_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        Self::from_profile_json(&text, headers)
    }

    pub fn save_profile(&self, path: &Path, headers: &[Option<String>]) -> Result<(), String> {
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
            .publish(0, data.len() as u64, &AtomicBool::new(false))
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
