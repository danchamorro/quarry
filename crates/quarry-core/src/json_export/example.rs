//! Infer the layout of a row from one example payload. Examples supply key
//! names, ordering and type hints only. No literal values survive parsing.
use super::syntax::Cursor;
use super::{Control, KeyStyle, Kind, Mapping, Shape, Source};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

pub const MAX_EXAMPLE_BYTES: usize = 256 * 1024;
const MAX_FIELDS: usize = 4096;
const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug)]
pub struct Example {
    pub fields: Vec<Binding>,
    separator: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub key: String,
    pub column: Option<usize>,
    pub kind: Kind,
}

impl Example {
    pub fn read(path: &Path) -> Result<String, String> {
        let file = crate::open_regular_file_nofollow(path).map_err(|e| e.to_string())?;
        let mut text = String::new();
        file.take(MAX_EXAMPLE_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        check_size(&text)?;
        Ok(text)
    }

    /// Preserve settings unrelated to the example (format, whitespace, value
    /// policies). Keep other columns available but explicitly unchecked.
    pub fn apply(&self, base: &Mapping, width: usize) -> Result<Mapping, String> {
        let mut by_column = HashMap::new();
        for field in &base.fields {
            if field.included && by_column.insert(field.column, field).is_some() {
                return Err("Choose each source column only once.".into());
            }
        }
        let mut mapping = base.clone();
        mapping.shape = Shape::Objects;
        mapping.key_column = None;
        mapping.key_style = KeyStyle::Original;
        mapping.nest = self.separator.clone();
        mapping.fields.clear();
        let mut assigned = HashMap::new();
        for binding in &self.fields {
            let Some(column) = binding.column else {
                return Err(format!(
                    "Choose a source column for {}.",
                    label(&binding.key)
                ));
            };
            if let Some(previous) = assigned.insert(column, binding.key.as_str()) {
                return Err(format!(
                    "{} and {} both use column {}. Choose a different source for one of them.",
                    label(previous),
                    label(&binding.key),
                    column + 1
                ));
            }
            let mut field = (*by_column
                .get(&column)
                .ok_or("Choose an included source column.")?)
            .clone();
            field.key.clone_from(&binding.key);
            field.kind = binding.kind;
            mapping.fields.push(field);
        }
        for source in &base.fields {
            if !assigned.contains_key(&source.column) {
                let mut field = source.clone();
                field.included = false;
                mapping.fields.push(field);
            }
        }
        mapping.validate(width)?;
        Ok(mapping)
    }
}

fn label(key: &str) -> String {
    let mut chars = key.chars();
    let mut value = chars.by_ref().take(80).collect::<String>();
    if chars.next().is_some() {
        value.push('…');
    }
    format!("{value:?}")
}

fn check_size(text: &str) -> Result<(), String> {
    if text.len() > MAX_EXAMPLE_BYTES {
        return Err("Use an example JSON object up to 256 KiB.".into());
    }
    Ok(())
}

fn canonical(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Retain ambiguity rather than letting a later header win. A full path
/// always takes precedence over a leaf name, even when ambiguous.
#[derive(Default)]
struct Names<'a> {
    exact: HashMap<&'a str, Option<usize>>,
    folded: HashMap<String, Option<usize>>,
    json: HashSet<usize>,
}

impl<'a> Names<'a> {
    fn insert(&mut self, name: &'a str, column: usize) {
        self.exact
            .entry(name)
            .and_modify(|slot| {
                if *slot != Some(column) {
                    *slot = None;
                }
            })
            .or_insert(Some(column));
        let normalized = canonical(name);
        if !normalized.is_empty() {
            self.folded
                .entry(normalized)
                .and_modify(|slot| {
                    if *slot != Some(column) {
                        *slot = None;
                    }
                })
                .or_insert(Some(column));
        }
    }
    fn lookup(&self, name: &str) -> Option<Option<usize>> {
        self.exact
            .get(name)
            .or_else(|| self.folded.get(&canonical(name)))
            .copied()
    }
}

struct Target {
    path: Vec<String>,
    column: Option<usize>,
    kind: Kind,
}

#[derive(Default)]
struct Layout {
    fields: Vec<Target>,
    path: String,
    parts: Vec<String>,
    bytes: usize,
}

impl Layout {
    fn object(&mut self, c: &mut Cursor<'_>, names: &Names<'_>) -> Result<(), String> {
        if self.parts.len() >= MAX_DEPTH {
            return Err("Example paths support up to 32 levels.".into());
        }
        c.object(|key, c| {
            if key.trim().is_empty() {
                return Err("Example keys must not be blank.".into());
            }
            let length = self.path.len();
            if length != 0 {
                self.path.push('.');
            }
            self.path.push_str(key);
            self.parts.push(key.to_owned());
            self.bytes = self.bytes.saturating_add(self.path.len());
            if self.bytes > MAX_PATH_BYTES {
                return Err("The expanded example paths exceed 4 MiB.".into());
            }
            let column = names
                .lookup(&self.path)
                .or_else(|| names.lookup(key))
                .flatten();
            let json = column.is_some_and(|i| names.json.contains(&i));
            let kind = match c.peek() {
                Some(b'{') if !json => {
                    let before = self.fields.len();
                    self.object(c, names)?;
                    (self.fields.len() == before).then_some(Kind::Json)
                }
                Some(b'[') if !json => {
                    let mut strings = true;
                    let mut sink = String::new();
                    c.array(|c| {
                        strings &= c.peek() == Some(b'"');
                        sink.clear();
                        c.compact(&mut sink, self.parts.len() + 1)
                    })?;
                    Some(if strings { Kind::List } else { Kind::Json })
                }
                first => {
                    c.compact(&mut String::new(), self.parts.len())?;
                    Some(match first {
                        Some(b'{' | b'[') => Kind::Json,
                        Some(b't' | b'f') => Kind::Boolean,
                        Some(b'-' | b'0'..=b'9') => Kind::Number,
                        // An example null carries no positive type information.
                        _ => Kind::Text,
                    })
                }
            };
            if let Some(kind) = kind {
                if self.fields.len() >= MAX_FIELDS {
                    return Err("Use an example with at most 4,096 fields.".into());
                }
                self.fields.push(Target {
                    path: self.parts.clone(),
                    column,
                    kind,
                });
            }
            self.parts.pop();
            self.path.truncate(length);
            Ok(())
        })
    }

    fn finish(self) -> Result<Example, String> {
        if self.fields.is_empty() {
            return Err("Use one nonempty JSON object as the example.".into());
        }
        let separator = if self.fields.iter().any(|f| f.path.len() > 1) {
            let sep = [".", "/", "|", "→", "⁄", "›"]
                .into_iter()
                .find(|sep| {
                    self.fields
                        .iter()
                        .all(|field| field.path.iter().all(|part| !part.contains(sep)))
                })
                .ok_or("Cannot find a separator for these nested example keys.")?;
            Some(sep.to_string())
        } else {
            None
        };
        let mut fields: Vec<_> = self
            .fields
            .into_iter()
            .map(|t| Binding {
                key: t.path.join(separator.as_deref().unwrap_or("")),
                column: t.column,
                kind: t.kind,
            })
            .collect();
        // Never reuse one source silently. Keep unique matches, and ask
        // the caller to choose for every competing path.
        let mut seen = HashSet::new();
        let mut duplicates = HashSet::new();
        for column in fields.iter().filter_map(|f| f.column) {
            if !seen.insert(column) {
                duplicates.insert(column);
            }
        }
        for field in &mut fields {
            if field.column.is_some_and(|c| duplicates.contains(&c)) {
                field.column = None;
            }
        }
        Ok(Example { fields, separator })
    }
}

impl Source {
    /// The sample only disambiguates embedded containers from nested paths
    /// and delimited lists. Scalar types come from the example, not the CSV.
    pub fn match_example(
        &self,
        base: &Mapping,
        headers: &[Option<String>],
        text: &str,
        control: &Control,
    ) -> Result<Example, String> {
        check_size(text)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut c = Cursor::new(text);
        let message = "Use one JSON object, or an array containing exactly one object.";
        if !matches!(c.peek(), Some(b'{' | b'[')) {
            return Err(message.into());
        }
        let mut names = Names::default();
        let mut included = HashSet::new();
        for field in base.fields.iter().filter(|f| f.included) {
            if !included.insert(field.column) {
                return Err("Choose each source column only once.".into());
            }
            if let Some(name) = headers.get(field.column).and_then(Option::as_deref) {
                names.insert(name, field.column);
            }
            // Preserve user-supplied bindings when revisiting a mapping or
            // starting from a preset. A second spelling of the same column is
            // not a conflict. Two different columns still require a choice.
            if !field.key.is_empty()
                && headers.get(field.column).and_then(Option::as_deref) != Some(field.key.as_str())
            {
                names.insert(&field.key, field.column);
            }
            if field.kind == Kind::Json {
                names.json.insert(field.column);
            }
        }
        let types = self.suggest_types(base, headers, control)?;
        names.json.extend(
            types
                .fields
                .iter()
                .filter(|s| s.kind == Kind::Json)
                .map(|s| s.column),
        );
        let mut layout = Layout::default();
        if c.peek() == Some(b'[') {
            let mut seen = false;
            c.array(|c| {
                if seen || c.peek() != Some(b'{') {
                    return Err(message.into());
                }
                seen = true;
                layout.object(c, &names)
            })?;
        } else {
            layout.object(&mut c, &names)?;
        }
        c.finish()?;
        control.check()?;
        layout.finish()
    }
}
