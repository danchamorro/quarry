//! Streaming JSON conversion shared by the command line and desktop.
//!
//! A Source fixes the input snapshot and the row scope. A Mapping only describes
//! the output, so it can be previewed, checked, saved and reused independently.
mod capture;
mod example;
mod infer;
mod keys;
mod lex;
mod parallel;
mod profile;
mod review;
mod schema;
mod stream;
mod syntax;
mod typescript;
mod writer;

pub use capture::StreamInput;
pub use example::{Binding, Example, MAX_EXAMPLE_BYTES};
pub use infer::{Suggestion, Suggestions};
#[doc(hidden)]
pub use lex::{scan_json_number, scan_json_string};
pub use review::{Problem, Problems, Review};
pub use stream::{Control, Report, Sample, Source, SourceLink, Staged};

use std::collections::HashSet;
use std::str::FromStr;

use crate::{MAX_TRANSFORMATION_COLUMNS, Session};

/// Limit the configurable part of a mapping separately from the data stream.
pub const MAX_PROFILE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PREVIEW_BYTES: usize = 256 * 1024;
pub const MAX_PREVIEW_ROWS: u64 = 100;
pub const MAX_INDENT: u8 = 8;

macro_rules! choice {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }
        impl FromStr for $name {
            type Err = String;

            fn from_str(value: &str) -> Result<Self, String> {
                match value {
                    $($text => Ok(Self::$variant),)+
                    _ => Err(format!("Invalid {}. Expected {}.", stringify!($name), [$($text),+].join(", "))),
                }
            }
        }
    };
}

choice!(Format { Json => "json", Ndjson => "ndjson" });
choice!(Shape { Objects => "objects", Arrays => "arrays", Map => "map" });
choice!(KeyStyle { Original => "original", Camel => "camel", Snake => "snake" });
choice!(Kind {
    Text => "string", Auto => "auto", Integer => "integer", Number => "number",
    Boolean => "boolean", Json => "json-raw", List => "list", Null => "null",
});
choice!(Empty { String => "string", Null => "null", Omit => "omit" });
choice!(Missing { Null => "null", Omit => "omit" });

/// Source indices are always zero-based physical columns, even after display reordering.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Field {
    pub column: usize,
    pub key: String,
    pub kind: Kind,
    pub separator: String,
    pub included: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mapping {
    pub format: Format,
    pub shape: Shape,
    pub indent: u8,
    pub key_column: Option<usize>,
    pub key_style: KeyStyle,
    pub nest: Option<String>,
    pub empty: Empty,
    pub missing: Missing,
    pub null_values: Vec<String>,
    pub safe_integers: bool,
    pub fields: Vec<Field>,
}

impl Mapping {
    pub fn new(headers: &[Option<String>], columns: impl IntoIterator<Item = usize>) -> Self {
        let fields: Vec<_> = columns
            .into_iter()
            .map(|column| Field {
                column,
                key: headers.get(column).cloned().flatten().unwrap_or_default(),
                kind: Kind::Text,
                separator: "|".into(),
                included: true,
            })
            .collect();
        let has_headers = fields
            .iter()
            .any(|f| headers.get(f.column).is_some_and(Option::is_some));
        Self {
            format: Format::Json,
            shape: if has_headers {
                Shape::Objects
            } else {
                Shape::Arrays
            },
            indent: 0,
            key_column: None,
            key_style: KeyStyle::Original,
            nest: None,
            empty: Empty::String,
            missing: Missing::Null,
            null_values: Vec::new(),
            safe_integers: false,
            fields,
        }
    }

    pub fn field_count(&self) -> usize {
        self.fields.iter().filter(|f| f.included).count()
    }

    /// Explicit repair only, never rename output fields during serialization.
    /// Reserve genuine names first, including later names such as "id_2".
    pub fn repair_keys(&mut self) {
        use std::collections::HashMap;
        let mut reserved: HashSet<_> = self
            .fields
            .iter()
            .filter(|f| f.included)
            .map(|f| f.key.clone())
            .collect();
        let mut seen = HashSet::new();
        let mut next = HashMap::new();
        for field in self.fields.iter_mut().filter(|f| f.included) {
            if !field.key.trim().is_empty() && seen.insert(field.key.clone()) {
                continue;
            }
            let base = if field.key.trim().is_empty() {
                format!("column_{}", field.column + 1)
            } else {
                field.key.clone()
            };
            let suffix = next.entry(base.clone()).or_insert(2usize);
            let mut name = base.clone();
            while reserved.contains(&name) {
                name = format!("{base}_{suffix}");
                *suffix += 1;
            }
            seen.insert(name.clone());
            reserved.insert(name.clone());
            field.key = name;
        }
    }

    /// Checks schema errors without opening the source or a destination.
    pub fn validate(&self, width: usize) -> Result<(), String> {
        writer::Encoder::compile(self, width).map(drop)
    }
}

pub fn headers_for_session(session: &Session, width: usize) -> Result<Vec<Option<String>>, String> {
    if width > MAX_TRANSFORMATION_COLUMNS {
        return Err("Too many input columns for JSON export.".into());
    }
    let headers = session.header_row().map(|row| &row.fields);
    (0..width).map(|col| {
        headers.and_then(|row| row.get(col)).map(|value| {
            std::str::from_utf8(value).map(str::to_owned)
                .map_err(|_| format!("Column {} has an invalid UTF-8 header. Reopen with the correct encoding.", col + 1))
        }).transpose()
    }).collect()
}

/// Resolve a CLI column by header or by a one-based physical column number.
/// The #N spelling always denotes a position, including with duplicate headers.
pub fn resolve_column(headers: &[Option<String>], value: &str) -> Result<usize, String> {
    if !value.starts_with('#') {
        let mut found = headers
            .iter()
            .enumerate()
            .filter(|(_, h)| h.as_deref() == Some(value));
        if let Some((index, _)) = found.next() {
            if found.next().is_some() {
                return Err(format!(
                    "Ambiguous column {value:?}. Use a #N column number."
                ));
            }
            return Ok(index);
        }
    }
    value
        .strip_prefix('#')
        .unwrap_or(value)
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|n| *n < headers.len())
        .ok_or_else(|| format!("Unknown column {value:?}. Use a header or a #N column number."))
}

#[cfg(test)]
mod tests;
