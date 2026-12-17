use super::review::Collector;
use super::syntax::{
    embedded_bounded, finite_magnitude, integer, js_safe_integer, number, quote, quote_fits,
};
use super::{
    Empty, Field, Format, KeyStyle, Kind, MAX_INDENT, MAX_PROFILE_BYTES, Mapping, Missing, Shape,
};
use crate::MAX_TRANSFORMATION_COLUMNS;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) const MAX_PATH_DEPTH: usize = 32;
const MAX_PATH_COMPONENTS: usize = 262_144;
const MAX_RECORD_OUTPUT: usize = 64 * 1024 * 1024;

pub(super) struct Member {
    pub(super) key: String, // quoted once, reused for every record
    pub(super) value: Value,
}

#[derive(Clone, Copy)]
pub(super) enum Value {
    Field(usize),
    Object(usize),
}

/// A compact ordered field tree. Siblings retain the first occurrence order
/// even when input columns for two nested objects are interleaved.
pub(super) struct Encoder {
    pub(super) mapping: Mapping,
    pub(super) review: Option<Arc<Collector>>,
    pub(super) members: Vec<Vec<Member>>,
    pub(super) row_overhead: usize,
    pub(super) record_limit: usize,
}

pub(super) fn normalize(name: &str, style: KeyStyle) -> String {
    if style == KeyStyle::Original {
        return name.to_owned();
    }
    let mut result = String::new();
    let mut new_word = false;
    let mut lower = false;
    for ch in name.chars() {
        if !ch.is_alphanumeric() {
            new_word = true;
            lower = false;
            continue;
        }
        if !result.is_empty() && (new_word || (lower && ch.is_uppercase())) {
            if style == KeyStyle::Snake {
                result.push('_');
                result.extend(ch.to_lowercase());
            } else {
                result.extend(ch.to_uppercase());
            }
        } else {
            result.extend(ch.to_lowercase());
        }
        new_word = false;
        lower = ch.is_lowercase() || ch.is_numeric();
    }
    result
}

impl Encoder {
    pub fn compile(mapping: &Mapping, width: usize) -> Result<Self, String> {
        if mapping.fields.len() > MAX_TRANSFORMATION_COLUMNS || width > MAX_TRANSFORMATION_COLUMNS {
            return Err("Too many fields for JSON export.".into());
        }
        if mapping.field_count() == 0 {
            return Err("Include at least one column.".into());
        }
        if mapping.indent > MAX_INDENT {
            return Err(format!(
                "Choose an indent between 0 and {MAX_INDENT} spaces."
            ));
        }
        if mapping.format == Format::Ndjson && (mapping.indent != 0 || mapping.shape == Shape::Map)
        {
            return Err("JSON Lines requires compact object or array rows. Choose JSON for a keyed map or indentation.".into());
        }
        if mapping.key_column.is_some_and(|column| column >= width)
            || (mapping.shape == Shape::Map && mapping.key_column.is_none())
        {
            return Err("Choose a unique ID column for the keyed object.".into());
        }
        if let Some(nest) = &mapping.nest
            && !super::valid_separator(nest)
        {
            return Err("Use a nesting separator between 1 and 128 bytes.".into());
        }
        if mapping.shape == Shape::Arrays
            && (mapping.empty == Empty::Omit || mapping.missing == Missing::Omit)
        {
            return Err("Array rows cannot omit positions. Choose empty text or null.".into());
        }
        if mapping.null_values.len() > 64
            || mapping
                .null_values
                .iter()
                .any(|s| s.is_empty() || s.len() > 4096)
        {
            return Err("Use at most 64 nonempty null markers of up to 4096 bytes each.".into());
        }
        let mut seen = HashSet::new();
        let mut total = 0usize;
        for field in &mapping.fields {
            if field.column >= width || !seen.insert(field.column) {
                return Err("Every mapped column must exist and occur only once.".into());
            }
            if field.included
                && field.kind == Kind::List
                && !super::valid_separator(&field.separator)
            {
                return Err(format!(
                    "Column {} needs a list separator of 1 to 128 bytes.",
                    field.column + 1
                ));
            }
            total = total.saturating_add(field.key.len());
            if total > MAX_PROFILE_BYTES {
                return Err("JSON field names exceed 16 MiB.".into());
            }
        }
        let mut mapping = mapping.clone();
        mapping.fields.retain(|f| f.included);
        let mut members: Vec<Vec<Member>> = vec![Vec::new()];
        let mut paths = HashMap::new();
        let mut key_bytes = 0;
        if mapping.shape != Shape::Arrays {
            for (index, field) in mapping.fields.iter().enumerate() {
                let mut parent = 0;
                let mut segments = field
                    .key
                    .split(mapping.nest.as_deref().unwrap_or(""))
                    .peekable();
                // No nesting keeps punctuation and dots literal, including unusual headers.
                for depth in 0.. {
                    let (name, last) = if mapping.nest.is_some() {
                        let segment = segments
                            .next()
                            .expect("non-empty iterator until final component");
                        (segment, segments.peek().is_none())
                    } else {
                        (field.key.as_str(), true)
                    };
                    if depth >= MAX_PATH_DEPTH || paths.len() >= MAX_PATH_COMPONENTS {
                        return Err("Too many nested keys. Limit paths to 32 levels and the mapping to 262,144 components.".into());
                    }
                    let name = normalize(name, mapping.key_style);
                    if name.trim().is_empty() {
                        return Err(format!(
                            "Column {} has a blank key. Rename it, repair headers or choose array rows.",
                            field.column + 1
                        ));
                    }
                    let path = (parent, name);
                    if let Some(existing) = paths.get(&path) {
                        if let (Value::Object(node), false) = (*existing, last) {
                            parent = node;
                            continue;
                        }
                        return Err(format!(
                            "Column {} has a duplicate or conflicting JSON path. Rename the key or choose array rows.",
                            field.column + 1
                        ));
                    }
                    let mut key = String::new();
                    if !quote_fits(&path.1, MAX_PROFILE_BYTES - key_bytes) {
                        return Err("Escaped JSON keys exceed 16 MiB.".into());
                    }
                    quote(&mut key, &path.1);
                    key_bytes += key.len();
                    let value = if last {
                        Value::Field(index)
                    } else {
                        members.push(Vec::new());
                        Value::Object(members.len() - 1)
                    };
                    paths.insert(path, value);
                    members[parent].push(Member { key, value });
                    match value {
                        Value::Object(node) => parent = node,
                        Value::Field(_) => break,
                    }
                }
            }
        }
        // Upper bound for separators, nulls, brackets and whitespace in a projected
        // record. The parallel writer separately reserves 6 bytes per input byte.
        let units = mapping.fields.len() + members.len();
        let row_overhead =
            key_bytes + units * (16 + 2 * (MAX_PATH_DEPTH + 2) * mapping.indent as usize);
        Ok(Self {
            review: None,
            record_limit: MAX_RECORD_OUTPUT,
            mapping,
            members,
            row_overhead,
        })
    }

    pub fn start(&self) -> &'static str {
        match (self.mapping.format, self.mapping.shape) {
            (Format::Ndjson, _) => "",
            (_, Shape::Map) => "{",
            _ => "[",
        }
    }

    pub fn end(&self, count: u64) -> &'static str {
        let newline = self.mapping.indent != 0 && count != 0;
        match (self.mapping.format, self.mapping.shape, newline) {
            (Format::Ndjson, _, _) => "",
            (_, Shape::Map, true) => "\n}\n",
            (_, Shape::Map, false) => "}\n",
            (_, _, true) => "\n]\n",
            _ => "]\n",
        }
    }

    fn line(&self, out: &mut String, depth: usize) {
        if self.mapping.indent != 0 {
            out.push('\n');
            out.extend(std::iter::repeat_n(
                ' ',
                depth * self.mapping.indent as usize,
            ));
        }
    }

    fn colon(&self, out: &mut String) {
        out.push(':');
        if self.mapping.indent != 0 {
            out.push(' ');
        }
    }

    pub fn row<'a>(
        &self,
        out: &mut String,
        ordinal: u64,
        row: u64,
        id: Option<&str>,
        get: impl Fn(usize) -> Option<&'a [u8]>,
        links: &mut impl FnMut(usize, std::ops::Range<usize>),
    ) -> Result<(), String> {
        let start = out.len();
        if self.mapping.format == Format::Json && ordinal != 0 {
            out.push(',');
        }
        self.line(out, 1);
        if let Some(id) = id {
            self.quoted(out, id, row)?;
            self.colon(out);
        }
        if self.mapping.shape == Shape::Arrays {
            out.push('[');
            for (i, field) in self.mapping.fields.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                self.line(out, 2);
                let start_value = out.len();
                self.field(out, field, get(i), row)?;
                links(field.column, start_value..out.len());
                self.check_size(out.len() - start, row)?;
            }
            self.line(out, 1);
            out.push(']');
        } else {
            self.object(out, 0, 1, row, &get, links)?;
        }
        if self.mapping.format == Format::Ndjson {
            out.push('\n');
        }
        self.check_size(out.len() - start, row)
    }

    fn object<'a>(
        &self,
        out: &mut String,
        node: usize,
        depth: usize,
        row: u64,
        get: &impl Fn(usize) -> Option<&'a [u8]>,
        links: &mut impl FnMut(usize, std::ops::Range<usize>),
    ) -> Result<bool, String> {
        let start = out.len();
        out.push('{');
        let mut any = false;
        for member in &self.members[node] {
            let mark = out.len();
            if any {
                out.push(',');
            }
            self.line(out, depth + 1);
            let start_member = out.len();
            out.push_str(&member.key);
            self.colon(out);
            let keep = match member.value {
                Value::Object(child) => self.object(out, child, depth + 1, row, get, links)?,
                Value::Field(index) => {
                    let field = &self.mapping.fields[index];
                    let keep = self.field(out, field, get(index), row)?;
                    if keep {
                        links(field.column, start_member..out.len());
                    }
                    keep
                }
            };
            if keep {
                any = true;
            } else {
                out.truncate(mark);
            }
            self.check_size(out.len() - start, row)?;
        }
        if any {
            self.line(out, depth);
        }
        out.push('}');
        Ok(any)
    }

    fn field(
        &self,
        out: &mut String,
        field: &Field,
        data: Option<&[u8]>,
        row: u64,
    ) -> Result<bool, String> {
        let mark = out.len();
        match self.encode_field(out, field, data, row) {
            Err(error) if self.review.is_some() => {
                // Only Source::review installs a collector. Its sink discards every
                // output byte and only reports a size if all values were valid.
                self.review
                    .as_ref()
                    .unwrap()
                    .record(field.column, row, error);
                out.truncate(mark);
                Ok(false)
            }
            result => result,
        }
    }

    fn encode_field(
        &self,
        out: &mut String,
        field: &Field,
        data: Option<&[u8]>,
        row: u64,
    ) -> Result<bool, String> {
        let invalid = |why: &str| {
            // Don't echo user values into errors or logs.
            let key: String = field.key.chars().take(80).collect();
            format!(
                "Data row {row}, column {} ({key:?}): {why}",
                field.column + 1
            )
        };
        let Some(bytes) = data else {
            if self.mapping.missing == Missing::Omit {
                return Ok(false);
            }
            out.push_str("null");
            return Ok(true);
        };
        let text = std::str::from_utf8(bytes)
            .map_err(|_| invalid("invalid UTF-8. Check the input encoding."))?;
        if field.kind == Kind::Null || self.mapping.null_values.iter().any(|v| v == text) {
            out.push_str("null");
            return Ok(true);
        }
        if text.is_empty() {
            match self.mapping.empty {
                Empty::Omit => return Ok(false),
                Empty::String => out.push_str("\"\""),
                Empty::Null => out.push_str("null"),
            }
            return Ok(true);
        }
        let kind = match field.kind {
            Kind::Auto if text == "true" || text == "false" => Kind::Boolean,
            Kind::Auto if matches!(text, "NaN" | "Infinity" | "-Infinity" | "+Infinity") => {
                return Err(invalid(
                    "non-finite numbers are not valid JSON. Choose string to preserve this value.",
                ));
            }
            Kind::Auto if number(text) => {
                if !finite_magnitude(text) || (self.mapping.safe_integers && !js_safe_integer(text))
                {
                    Kind::Text
                } else {
                    Kind::Number
                }
            }
            Kind::Auto => Kind::Text,
            explicit => explicit,
        };
        match kind {
            Kind::Text => self.quoted(out, text, row)?,
            Kind::Integer | Kind::Number => {
                if kind == Kind::Integer && !integer(text) {
                    return Err(invalid(
                        "expected an integer without leading zeros. Use string for IDs.",
                    ));
                }
                if field.kind != Kind::Auto {
                    if !number(text) {
                        return Err(invalid("expected a JSON number without leading zeros."));
                    }
                    if !finite_magnitude(text) {
                        return Err(invalid(
                            "number exceeds the finite 64-bit floating-point range. Use string to preserve the value.",
                        ));
                    }
                    if self.mapping.safe_integers && !js_safe_integer(text) {
                        return Err(invalid(
                            "integer exceeds the JavaScript safe range. Use string to keep every digit.",
                        ));
                    }
                }
                self.check_size(out.len().saturating_add(text.len()), row)?;
                out.push_str(text);
            }
            Kind::Boolean if text.eq_ignore_ascii_case("true") => out.push_str("true"),
            Kind::Boolean if text.eq_ignore_ascii_case("false") => out.push_str("false"),
            Kind::Boolean => return Err(invalid("expected true or false.")),
            Kind::Json => {
                embedded_bounded(out, text, self.mapping.safe_integers, self.record_limit)
                    .map_err(|why| invalid(&why))?
            }
            Kind::List => {
                let start = out.len();
                out.push('[');
                for (i, part) in text.split(&field.separator).enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    self.quoted(out, part, row)?;
                    self.check_size(out.len() - start, row)?;
                }
                out.push(']');
            }
            Kind::Auto | Kind::Null => unreachable!(),
        }
        Ok(true)
    }

    fn quoted(&self, out: &mut String, value: &str, row: u64) -> Result<(), String> {
        // Worker batches are capped below the per-record budget. Sequential
        // and preview encoders start a fresh string for every record.
        if !quote_fits(value, self.record_limit.saturating_sub(out.len())) {
            return self.check_size(self.record_limit + 1, row);
        }
        quote(out, value);
        Ok(())
    }

    fn check_size(&self, n: usize, row: u64) -> Result<(), String> {
        if n > self.record_limit {
            if self.record_limit == super::MAX_PREVIEW_BYTES {
                return Err(super::stream::PREVIEW_LIMIT.into());
            }
            return Err(format!(
                "Data row {row} exceeds 64 MiB after JSON encoding."
            ));
        }
        Ok(())
    }
}
