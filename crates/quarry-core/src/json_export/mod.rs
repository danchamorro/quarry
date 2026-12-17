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
pub use profile::{HeaderChange, ProfileMatch};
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
const MAX_SEPARATOR_BYTES: usize = 128;

/// Nesting and list values both use nonempty, literal UTF-8 separators.
pub fn valid_separator(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_SEPARATOR_BYTES
}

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
        // A projection of unnamed late columns still belongs to a file
        // with headers. Require explicit names or a choice of array rows.
        let has_headers = headers.iter().any(Option::is_some);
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

    fn named(headers: &[Option<String>], column: usize) -> bool {
        headers
            .get(column)
            .and_then(Option::as_deref)
            .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn unnamed_count(&self, headers: &[Option<String>]) -> usize {
        self.fields
            .iter()
            .filter(|f| f.included && !Self::named(headers, f.column))
            .count()
    }

    /// Explicitly skip blank and absent source headers, including fields that
    /// occur only in a preamble or a late ragged record. Keep prior exclusions.
    pub fn skip_unnamed(&mut self, headers: &[Option<String>]) -> Result<usize, String> {
        if self.shape == Shape::Map
            && self
                .key_column
                .is_some_and(|col| !Self::named(headers, col))
        {
            return Err("The map key uses an unnamed column. Choose a named ID first.".into());
        }
        let skipped = self.unnamed_count(headers);
        if skipped == self.field_count() {
            return Err(
                "Include at least one named column before skipping unnamed columns.".into(),
            );
        }
        for field in &mut self.fields {
            field.included &= Self::named(headers, field.column);
        }
        Ok(skipped)
    }

    pub fn field_count(&self) -> usize {
        self.fields.iter().filter(|f| f.included).count()
    }

    /// Explicit repair only, never rename output fields during serialization.
    /// Reserve genuine names first, including later names such as "id_2".
    pub fn repair_keys(&mut self) -> usize {
        use std::collections::{BTreeSet, HashMap};

        // Compare the paths as the encoder sees them. Two distinct source
        // headers can collapse to one key after converting to camelCase.
        let style = self.key_style;
        let nest = self.nest.as_deref().filter(|s| !s.is_empty());
        let path = |name: &str| match nest {
            None => vec![writer::normalize(name, style)],
            Some(sep) => name
                .split(sep)
                .take(writer::MAX_PATH_DEPTH + 1)
                .map(|part| writer::normalize(part, style))
                .collect(),
        };
        let mut reserved: BTreeSet<_> = self
            .fields
            .iter()
            .filter(|f| f.included)
            .map(|f| path(&f.key))
            .collect();
        let mut seen = HashSet::new();
        let mut next = HashMap::new();
        // Keep generated components free of the separator's first character,
        // even for input with a digit or an underscore as the separator.
        let avoid = nest.and_then(|s| s.chars().next());
        let stem = if avoid.is_some_and(|ch| "column".contains(ch)) {
            "key"
        } else {
            "column"
        };
        let suffix = |n: usize| {
            let mut s = format!("_{n}");
            if let Some(ch) = avoid {
                s = s.replace(ch, if ch == '_' { "-" } else { "x" });
            }
            s
        };
        let mut repaired = 0;
        for field in self.fields.iter_mut().filter(|f| f.included) {
            let parts = path(&field.key);
            if parts.len() > writer::MAX_PATH_DEPTH {
                continue; // Leave invalid nesting to schema validation.
            }
            let blank = parts.iter().position(|part| part.trim().is_empty());
            if blank.is_none() && seen.insert(parts.clone()) {
                continue;
            }
            let mut raw = match nest {
                Some(sep) => field.key.split(sep).collect::<Vec<_>>(),
                None => vec![field.key.as_str()],
            };
            let generated;
            if blank.is_some() {
                generated = format!("{stem}{}", suffix(field.column + 1));
                for (segment, normalized) in raw.iter_mut().zip(&parts) {
                    if normalized.trim().is_empty() {
                        *segment = &generated;
                    }
                }
            }
            // Claim a fresh prefix at the first missing component. A generated
            // parent must neither shadow a scalar nor merge with a real object.
            let at = blank.unwrap_or(parts.len() - 1);
            let mut base = raw[at];
            let mut prefix = parts[..at].to_vec();
            prefix.push(writer::normalize(base, style));
            let number = next.entry(prefix.clone()).or_insert(2usize);
            let mut replacement = base.to_owned();
            let mut retry = false;
            loop {
                if !reserved
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|p| p.starts_with(&prefix))
                {
                    let mut candidate = raw.clone();
                    candidate[at] = &replacement;
                    let name = candidate.join(nest.unwrap_or(""));
                    if nest.is_none_or(|sep| name.split(sep).eq(candidate.iter().copied())) {
                        reserved.insert(path(&name));
                        field.key = name;
                        repaired += 1;
                        break;
                    }
                    // A separator can straddle the base and suffix ("a_2").
                    // Try the next number. If the overlap persists ("a_"),
                    // switch to a stem free of the separator's first character.
                    if retry {
                        base = stem;
                    }
                    retry = true;
                }
                replacement = format!("{base}{}", suffix(*number));
                *number += 1;
                prefix[at] = writer::normalize(&replacement, style);
            }
        }
        repaired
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
/// Only headerless inputs accept a bare number as a position. A missing
/// numeric header must never silently redirect a mapping to a different field.
pub fn resolve_column(headers: &[Option<String>], value: &str) -> Result<usize, String> {
    let position = value
        .strip_prefix('#')
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if position.is_none() {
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
    position
        .or_else(|| headers.iter().all(Option::is_none).then_some(value))
        .and_then(|n| n.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
        .filter(|n| *n < headers.len())
        .ok_or_else(|| format!("Unknown column {value:?}. Use a header or a #N column number."))
}

#[cfg(test)]
mod tests;
