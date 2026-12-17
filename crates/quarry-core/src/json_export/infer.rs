//! Conservative, opt-in suggestions for a fixed set of output types.
//! A suggestion is derived from complete rows of the chosen scope. It never
//! stores a cell value or changes how later mismatches are handled.
use super::syntax::{embedded, finite_magnitude, integer, js_safe_integer, number};
use super::{Control, Kind, Mapping, Shape, Source};

const SAMPLE_ROWS: u64 = 1_000;
const SAMPLE_CELLS: u64 = 1_000_000;
const SAMPLE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Suggestions {
    pub rows: u64,
    pub fields: Vec<Suggestion>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// Physical source column, independent of output ordering.
    pub column: usize,
    pub kind: Kind,
    pub values: u64,
}

impl Suggestions {
    /// Only update included text fields the user accepted. The confirmed
    /// mapping (including any list separator) can be reused without sampling.
    pub fn apply(&self, mapping: &mut Mapping, mut accept: impl FnMut(usize) -> bool) {
        let selected: std::collections::HashMap<_, _> = self
            .fields
            .iter()
            .filter(|s| accept(s.column))
            .map(|s| (s.column, s.kind))
            .collect();
        for field in &mut mapping.fields {
            if field.included
                && field.kind == Kind::Text
                && let Some(&kind) = selected.get(&field.column)
            {
                field.kind = kind;
                if kind == Kind::List {
                    field.separator = "|".into();
                }
            }
        }
    }
}

enum Stop {
    Budget,
    Read(String),
}

impl From<String> for Stop {
    fn from(message: String) -> Self {
        Self::Read(message)
    }
}

// Names are a veto, never a reason to coerce a value. Match tokens in
// customer_id, customerId, and "Postal Code" without matching "paid".
fn identifier(name: &str) -> bool {
    let mut token = String::new();
    let matched = |word: &str| {
        matches!(
            word,
            "id" | "identifier"
                | "uuid"
                | "sku"
                | "code"
                | "zip"
                | "zipcode"
                | "postal"
                | "postcode"
                | "phone"
                | "mobile"
                | "tel"
                | "telephone"
                | "account"
                | "ssn"
                | "isbn"
                | "ean"
                | "upc"
                | "barcode"
                | "pin"
        )
    };
    let mut chars = name.chars().peekable();
    let mut upper = false;
    while let Some(ch) = chars.next() {
        // In customerIDNumber the N starts a new word after the acronym.
        let boundary =
            ch.is_uppercase() && (!upper || chars.peek().is_some_and(|c| c.is_lowercase()));
        if !ch.is_alphanumeric() || boundary {
            if matched(&token) {
                return true;
            }
            token.clear();
        }
        if ch.is_alphanumeric() {
            token.push(ch.to_ascii_lowercase());
        }
        upper = ch.is_uppercase();
    }
    matched(&token)
}

struct Candidate {
    column: usize,
    kind: Option<Kind>,
    values: u64,
}

impl Candidate {
    fn observe(&mut self, text: &str) {
        if self.kind == Some(Kind::Text) {
            return;
        }
        self.values += 1;
        let next = if text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("false") {
            Kind::Boolean
        } else if number(text) && finite_magnitude(text) && js_safe_integer(text) {
            if integer(text) {
                Kind::Integer
            } else {
                Kind::Number
            }
        } else if text.trim_start().starts_with(['[', '{']) {
            if embedded(&mut String::new(), text, true).is_ok() {
                Kind::Json
            } else {
                Kind::Text
            }
        } else if text.contains('|') && text.split('|').all(|s| !s.is_empty() && s.trim() == s) {
            Kind::List
        } else {
            Kind::Text
        };
        self.kind = Some(match (self.kind, next) {
            (None, kind) => kind,
            (Some(Kind::Integer), Kind::Number) | (Some(Kind::Number), Kind::Integer) => {
                Kind::Number
            }
            (Some(prev), kind) if prev == kind => kind,
            _ => Kind::Text,
        });
    }
}

impl Source {
    /// At most 1,000 rows, one million cells or 8 MiB of decoded cell data,
    /// whichever comes first. The normal writer still validates every row.
    pub fn suggest_types(
        &self,
        mapping: &Mapping,
        headers: &[Option<String>],
        control: &Control,
    ) -> Result<Suggestions, String> {
        control.check()?;
        if headers.len() != self.width() || mapping.fields.len() > self.width() {
            return Err("Input width changed. Open the document again.".into());
        }
        let mut candidates: Vec<_> = mapping
            .fields
            .iter()
            .filter(|f| {
                f.included
                    && f.kind == Kind::Text
                    && !(mapping.shape == Shape::Map && mapping.key_column == Some(f.column))
                    && !identifier(&f.key)
                    && !headers
                        .get(f.column)
                        .and_then(Option::as_deref)
                        .is_some_and(identifier)
            })
            .map(|f| Candidate {
                column: f.column,
                kind: None,
                values: 0,
            })
            .collect();
        let rows = self
            .row_count()
            .min(SAMPLE_ROWS)
            .min(SAMPLE_CELLS / (self.width().max(1) as u64));
        let mut remaining = SAMPLE_BYTES;
        let mut sampled = 0;
        let visit = self
            .clone()
            .range(0, rows)?
            .visit::<Stop>(control, |physical, fields| {
                let get = |column| self.cell(physical, fields, column);
                let input_size = fields.iter().map(|value| value.len()).sum::<usize>();
                let size = candidates
                    .iter()
                    .filter_map(|c| get(c.column))
                    .map(<[u8]>::len)
                    .sum::<usize>();
                remaining = remaining
                    .checked_sub(input_size.max(size))
                    .ok_or(Stop::Budget)?;
                for c in &mut candidates {
                    let Some(bytes) = get(c.column) else {
                        continue;
                    };
                    if bytes.is_empty() {
                        continue;
                    }
                    let Ok(value) = std::str::from_utf8(bytes) else {
                        c.kind = Some(Kind::Text);
                        continue;
                    };
                    if mapping.null_values.iter().any(|v| v == value) {
                        continue;
                    }
                    c.observe(value);
                }
                sampled += 1;
                Ok(())
            });
        match visit {
            Err(Stop::Budget) => self.verify()?,
            Err(Stop::Read(message)) => return Err(message),
            Ok(()) => {}
        }
        control.check()?;
        let fields = candidates
            .into_iter()
            .filter_map(|c| {
                let kind = c.kind?;
                // A single pipe in a single row is not enough evidence for a list.
                if kind == Kind::Text || (kind == Kind::List && c.values < 2) {
                    return None;
                }
                Some(Suggestion {
                    column: c.column,
                    kind,
                    values: c.values,
                })
            })
            .collect();
        Ok(Suggestions {
            rows: sampled,
            fields,
        })
    }
}
