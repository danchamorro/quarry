//! JSON Schema for the exact projected key tree. Like TypeScript generation,
//! this describes the choices a consumer must handle, even if the first rows
//! happen to be complete. JSON Lines describes one line, not the whole stream.
use super::writer::{Encoder, Value};
use super::{Empty, Format, Kind, Mapping, Missing, Shape};
use std::fmt::Write;

const LIMIT: usize = 2 * 1024 * 1024;
const SCHEMA: &str = "http://json-schema.org/draft-07/schema#";

impl Mapping {
    pub(super) fn may_omit(&self, kind: Kind) -> bool {
        self.missing == Missing::Omit || (self.empty == Empty::Omit && kind != Kind::Null)
    }

    pub(super) fn allows_empty_literal(&self, kind: Kind) -> bool {
        self.empty == Empty::String
            && matches!(
                kind,
                Kind::Integer | Kind::Number | Kind::Boolean | Kind::List
            )
    }

    pub(super) fn allows_null(&self) -> bool {
        self.empty == Empty::Null || self.missing == Missing::Null || !self.null_values.is_empty()
    }

    /// Draft-07 is supported by validators that also read tuple schemas.
    /// The URI names a dialect. Nothing is downloaded or resolved by Quarry.
    pub fn json_schema(&self, width: usize) -> Result<String, String> {
        let encoder = Encoder::compile(self, width)?;
        let mut out = format!("{{\n  \"$schema\": \"{SCHEMA}\",\n  ");
        let line = self.format == Format::Ndjson;
        let depth = if line {
            1
        } else {
            match self.shape {
                Shape::Map => out.push_str("\"type\": \"object\",\n  \"propertyNames\": {\"minLength\": 1},\n  \"additionalProperties\": {\n    "),
                _ => out.push_str("\"type\": \"array\",\n  \"items\": {\n    "),
            }
            2
        };
        if self.shape == Shape::Arrays {
            let len = encoder.mapping.fields.len();
            out.push_str("\"type\": \"array\",");
            newline(&mut out, depth);
            write!(out, "\"minItems\": {len}, \"maxItems\": {len},").unwrap();
            newline(&mut out, depth);
            out.push_str("\"items\": [");
            for (i, field) in encoder.mapping.fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(&mut out, depth + 1);
                self.field_schema(field.kind, &mut out);
                budget(&out)?;
            }
            newline(&mut out, depth);
            out.push(']');
        } else {
            encoder.object_schema(0, depth, &mut out)?;
        }
        if !line {
            out.push_str("\n  }");
        }
        out.push_str("\n}\n");
        budget(&out)?;
        Ok(out)
    }

    fn field_schema(&self, kind: Kind, out: &mut String) {
        let names: &[&str] = match kind {
            Kind::Text => &["string"],
            Kind::Auto => &["string", "boolean", "number"],
            Kind::Integer => &["integer"],
            Kind::Number => &["number"],
            Kind::Boolean => &["boolean"],
            Kind::List => &["array"],
            Kind::Null => {
                out.push_str(r#"{"type": "null"}"#);
                return;
            }
            Kind::Json => {
                out.push_str("{}");
                return;
            }
        };
        let empty = self.allows_empty_literal(kind);
        if empty {
            out.push_str(r#"{"anyOf": ["#);
        }
        out.push_str(r#"{"type": "#);
        let union = self.allows_null() || names.len() > 1;
        if union {
            out.push('[');
        }
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            write!(out, "\"{name}\"").unwrap();
        }
        if self.allows_null() {
            out.push_str(r#", "null""#);
        }
        if union {
            out.push(']');
        }
        if kind == Kind::List {
            out.push_str(r#", "items": {"type": "string"}, "minItems": 1"#);
        }
        if kind == Kind::Integer && self.safe_integers {
            out.push_str(r#", "minimum": -9007199254740991, "maximum": 9007199254740991"#);
        }
        out.push('}');
        if empty {
            out.push_str(r#", {"const": ""}]}"#);
        }
    }
}

impl Encoder {
    fn object_schema(&self, node: usize, depth: usize, out: &mut String) -> Result<bool, String> {
        out.push_str("\"type\": \"object\",");
        newline(out, depth);
        out.push_str("\"properties\": {");
        let mut required = vec![];
        for (i, member) in self.members[node].iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            newline(out, depth + 1);
            out.push_str(&member.key);
            out.push_str(": ");
            let optional = match member.value {
                Value::Field(idx) => {
                    let kind = self.mapping.fields[idx].kind;
                    self.mapping.field_schema(kind, out);
                    self.mapping.may_omit(kind)
                }
                Value::Object(child) => {
                    out.push('{');
                    newline(out, depth + 2);
                    let optional = self.object_schema(child, depth + 2, out)?;
                    newline(out, depth + 1);
                    out.push('}');
                    optional
                }
            };
            if !optional {
                required.push(member.key.as_str());
            }
            budget(out)?;
        }
        newline(out, depth);
        out.push_str("},");
        if !required.is_empty() {
            newline(out, depth);
            out.push_str("\"required\": [");
            for (i, key) in required.iter().enumerate() {
                if i != 0 {
                    out.push_str(", ");
                }
                out.push_str(key);
                budget(out)?;
            }
            out.push_str("],");
        } else if node != 0 {
            // An entirely omitted branch never leaves an empty placeholder.
            newline(out, depth);
            out.push_str("\"minProperties\": 1,");
        }
        newline(out, depth);
        out.push_str("\"additionalProperties\": false");
        Ok(required.is_empty())
    }
}

fn newline(out: &mut String, depth: usize) {
    out.push('\n');
    out.extend(std::iter::repeat_n(' ', depth * 2));
}

fn budget(out: &str) -> Result<(), String> {
    if out.len() > LIMIT {
        Err("JSON Schema exceeds 2 MiB. Select fewer fields.".into())
    } else {
        Ok(())
    }
}
