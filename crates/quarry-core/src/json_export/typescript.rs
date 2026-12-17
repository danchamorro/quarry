//! Derive a consumer contract from the compiled mapping. Looking at a few
//! example rows would miss omitted keys, nulls and mixed auto-typed values.
use super::writer::{Encoder, Value};
use super::{Empty, Format, Kind, Mapping, Missing, Shape};

const LIMIT: usize = 2 * 1024 * 1024;
const JSON_VALUE: &str = "export type JsonValue =\n  | string | number | boolean | null\n  | JsonValue[]\n  | { [key: string]: JsonValue };\n\n";

impl Mapping {
    /// Generate TypeScript for the output shape, including JSON Lines and maps.
    pub fn typescript(&self, width: usize) -> Result<String, String> {
        let encoder = Encoder::compile(self, width)?;
        let mut text = String::new();
        if encoder.mapping.fields.iter().any(|f| f.kind == Kind::Json) {
            text.push_str(JSON_VALUE);
        }
        text.push_str("export type Row = ");
        if self.shape == Shape::Arrays {
            text.push_str("[\n");
            for field in &encoder.mapping.fields {
                text.push_str("  ");
                self.write_type(field.kind, &mut text);
                text.push_str(",\n");
                check(&text)?;
            }
            text.push(']');
        } else {
            encoder.type_object(0, 0, &mut text)?;
        }
        text.push_str(";\n\n");
        text.push_str(match (self.format, self.shape) {
            (Format::Ndjson, _) => "export type JsonLine = Row;\n",
            (_, Shape::Map) => "export type Output = Record<string, Row>;\n",
            _ => "export type Output = Row[];\n",
        });
        check(&text)?;
        Ok(text)
    }

    fn write_type(&self, kind: Kind, out: &mut String) {
        let base = match kind {
            Kind::Text => "string",
            Kind::Auto => "string | number | boolean",
            Kind::Boolean => "boolean",
            Kind::Integer | Kind::Number => "number",
            Kind::List => "string[]",
            Kind::Null => "null",
            Kind::Json => "JsonValue",
        };
        out.push_str(base);
        if kind == Kind::Null {
            return;
        }
        if self.empty == Empty::String && !matches!(kind, Kind::Text | Kind::Auto | Kind::Json) {
            out.push_str(" | \"\"");
        }
        if kind != Kind::Json
            && (self.empty == Empty::Null
                || self.missing == Missing::Null
                || !self.null_values.is_empty())
        {
            out.push_str(" | null");
        }
    }
}

impl Encoder {
    // A parent disappears if every descendant is omitted.
    fn type_object(&self, node: usize, depth: usize, text: &mut String) -> Result<bool, String> {
        let mut all_optional = true;
        text.push_str("{\n");
        for member in &self.members[node] {
            text.extend(std::iter::repeat_n(' ', (depth + 1) * 2));
            // JSON quoting is safe for TypeScript string-literal keys. Keep
            // Unicode line separators out of generated source as well.
            for c in member.key.chars() {
                match c {
                    '\u{2028}' => text.push_str("\\u2028"),
                    '\u{2029}' => text.push_str("\\u2029"),
                    _ => text.push(c),
                }
                check(text)?;
            }
            let marker = text.len();
            text.push_str(": ");
            let optional = match member.value {
                Value::Field(index) => {
                    let kind = self.mapping.fields[index].kind;
                    self.mapping.write_type(kind, text);
                    self.mapping.missing == Missing::Omit
                        || (self.mapping.empty == Empty::Omit && kind != Kind::Null)
                }
                Value::Object(child) => self.type_object(child, depth + 1, text)?,
            };
            if optional {
                text.insert(marker, '?');
            } else {
                all_optional = false;
            }
            text.push_str(";\n");
            check(text)?;
        }
        text.extend(std::iter::repeat_n(' ', depth * 2));
        text.push('}');
        Ok(all_optional)
    }
}

fn check(text: &str) -> Result<(), String> {
    if text.len() > LIMIT {
        Err("TypeScript output exceeds 2 MiB. Select fewer fields.".into())
    } else {
        Ok(())
    }
}
