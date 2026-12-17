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
const SEPARATORS: [&str; 6] = [".", "/", "|", "→", "⁄", "›"];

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
        for field in &mut mapping.fields {
            if !super::valid_separator(&field.separator) {
                field.separator = "|".into();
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

/// Keep object boundaries until explicit bindings and child matches are known.
/// An inferred JSON column is a fallback, never a reason to skip its children.
#[derive(Clone)]
struct Target {
    path: Vec<String>,
    kind: Kind,
    children: Vec<Target>,
    column: Option<usize>,
    explicit: bool,
}

impl Target {
    fn bind(
        &mut self,
        rules: &mut HashMap<&str, (usize, bool)>,
        separator: &str,
    ) -> Result<(), String> {
        let key = self.path.join(separator);
        if let Some((column, used)) = rules.get_mut(key.as_str()) {
            if *used {
                return Err(format!(
                    "Ambiguous example path {}. Use distinct example keys.",
                    label(&key)
                ));
            }
            if self.explicit {
                return Err(format!("Multiple --bind rules for {}.", label(&key)));
            }
            self.column = Some(*column);
            self.explicit = true;
            *used = true;
        }
        for child in &mut self.children {
            child.bind(rules, separator)?;
        }
        Ok(())
    }

    fn selected(
        targets: impl IntoIterator<Item = Self>,
        names: &Names<'_>,
    ) -> Result<Vec<Self>, String> {
        let mut selected = Vec::new();
        for target in targets {
            target.collect(names, &mut selected)?;
        }
        Ok(selected)
    }

    fn separator(selected: &[Self]) -> Option<&'static str> {
        SEPARATORS.into_iter().find(|sep| {
            selected
                .iter()
                .flat_map(|t| &t.path)
                .all(|part| !part.contains(sep))
        })
    }

    /// Return whether any source matched this path, even ambiguously. The
    /// caller must not discard those matches in favor of a broader JSON cell.
    fn collect(mut self, names: &Names<'_>, fields: &mut Vec<Self>) -> Result<bool, String> {
        let found = names
            .lookup(&self.path.join("."))
            .or_else(|| names.lookup(self.path.last().unwrap()));
        self.column = self.column.or(found.flatten());
        let embedded = self.column.is_some_and(|col| names.json.contains(&col));
        if !self.children.is_empty() {
            let start = fields.len();
            let mut matched = false;
            for child in std::mem::take(&mut self.children) {
                matched |= child.collect(names, fields)?;
            }
            if self.explicit {
                if fields[start..].iter().any(|t| t.explicit) {
                    return Err(format!(
                        "Cannot bind both {} and one of its children.",
                        label(&self.path.join("."))
                    ));
                }
            } else if matched || !embedded {
                // Even an ambiguous or partial child match needs review.
                return Ok(matched || found.is_some());
            }
            fields.truncate(start);
        }
        if self.kind == Kind::List && embedded {
            self.kind = Kind::Json;
        }
        let matched = self.explicit || found.is_some();
        fields.push(self);
        Ok(matched)
    }
}

struct Layout {
    parts: Vec<String>,
    bytes: usize,
    leaves: usize,
    has_literal_dot: bool,
}

impl Layout {
    fn object(&mut self, c: &mut Cursor<'_>, path_bytes: usize) -> Result<Vec<Target>, String> {
        if self.parts.len() >= MAX_DEPTH {
            return Err("Example paths support up to 32 levels.".into());
        }
        let mut targets = Vec::new();
        c.object(|key, c| {
            if key.trim().is_empty() {
                return Err("Example keys must not be blank.".into());
            }
            let bytes = path_bytes + key.len() + usize::from(!self.parts.is_empty());
            self.bytes += bytes;
            if self.bytes > MAX_PATH_BYTES {
                return Err("The expanded example paths exceed 4 MiB.".into());
            }
            self.parts.push(key.to_owned());
            self.has_literal_dot |= key.contains('.');
            let mut children = Vec::new();
            let kind = match c.peek() {
                Some(b'{') => {
                    children = self.object(c, bytes)?;
                    Kind::Json
                }
                Some(b'[') => {
                    let mut strings = true;
                    let mut sink = String::new();
                    c.array(|c| {
                        strings &= c.peek() == Some(b'"');
                        sink.clear();
                        c.compact(&mut sink, self.parts.len() + 1)
                    })?;
                    if strings { Kind::List } else { Kind::Json }
                }
                first => {
                    c.compact(&mut String::new(), self.parts.len())?;
                    match first {
                        Some(b't' | b'f') => Kind::Boolean,
                        Some(b'-' | b'0'..=b'9') => Kind::Number,
                        // An example null carries no positive type information.
                        _ => Kind::Text,
                    }
                }
            };
            if children.is_empty() {
                self.leaves += 1;
                if self.leaves > MAX_FIELDS {
                    return Err("Use an example with at most 4,096 fields.".into());
                }
            }
            targets.push(Target {
                path: self.parts.clone(),
                kind,
                children,
                column: None,
                explicit: false,
            });
            self.parts.pop();
            Ok(())
        })?;
        Ok(targets)
    }

    fn finish(
        self,
        mut targets: Vec<Target>,
        names: &Names<'_>,
        bindings: &[(&str, usize)],
    ) -> Result<Example, String> {
        if targets.is_empty() {
            return Err("Use one nonempty JSON object as the example.".into());
        }
        if !bindings.is_empty() {
            let mut rules = HashMap::new();
            for &(path, column) in bindings {
                if rules.insert(path, (column, false)).is_some() {
                    return Err(format!("Multiple --bind rules for {}.", label(path)));
                }
            }
            // A literal top-level key owns its spelling regardless of order.
            // A binding here can also turn a parent into a single JSON field.
            for target in &mut targets {
                if let Some((column, _)) = rules.remove(target.path[0].as_str()) {
                    target.column = Some(column);
                    target.explicit = true;
                }
            }
            // If dots collide, resolve the displayed paths before dotted
            // aliases. Use only visible fields, just as the desktop does.
            if self.has_literal_dot && !rules.is_empty() {
                let shown = Target::selected(targets.iter().cloned(), names)?;
                if let Some(separator) = Target::separator(&shown).filter(|&s| s != ".") {
                    for target in &mut targets {
                        target.bind(&mut rules, separator)?;
                    }
                    rules.retain(|_, (_, used)| !*used);
                }
            }
            if !rules.is_empty() {
                for target in &mut targets {
                    target.bind(&mut rules, ".")?;
                }
            }
            for (path, (_, used)) in rules {
                if !used {
                    return Err(format!(
                        "Unknown example path {}. Use dotted paths such as customer.name.",
                        label(path)
                    ));
                }
            }
        }
        let selected = Target::selected(targets, names)?;
        let separator = if selected.iter().any(|t| t.path.len() > 1) {
            Some(
                Target::separator(&selected)
                    .ok_or("Cannot find a separator for these nested example keys.")?
                    .to_string(),
            )
        } else {
            None
        };
        // Resolve conflicts between inferred matches only. Explicit bindings
        // outrank guesses, and apply() diagnoses two explicit uses by name.
        let mut seen = HashSet::new();
        let mut duplicates = HashSet::new();
        for column in selected.iter().filter_map(|t| t.column) {
            if !seen.insert(column) {
                duplicates.insert(column);
            }
        }
        let fields = selected
            .into_iter()
            .map(|t| Binding {
                key: t.path.join(separator.as_deref().unwrap_or("")),
                column: t.column.filter(|c| t.explicit || !duplicates.contains(c)),
                kind: t.kind,
            })
            .collect();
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
        self.match_example_with_bindings(base, headers, text, &[], control)
    }

    /// Bind requested paths before inferring whether to embed an entire JSON cell.
    pub fn match_example_with_bindings(
        &self,
        base: &Mapping,
        headers: &[Option<String>],
        text: &str,
        bindings: &[(&str, usize)],
        control: &Control,
    ) -> Result<Example, String> {
        check_size(text)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut c = Cursor::for_example(text);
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
        let mut layout = Layout {
            parts: Vec::new(),
            bytes: 0,
            leaves: 0,
            has_literal_dot: false,
        };
        let mut targets = Vec::new();
        if c.peek() == Some(b'[') {
            let mut seen = false;
            c.array(|c| {
                if seen || c.peek() != Some(b'{') {
                    return Err(message.into());
                }
                seen = true;
                targets = layout.object(c, 0)?;
                Ok(())
            })?;
        } else {
            targets = layout.object(&mut c, 0)?;
        }
        c.finish()?;
        control.check()?;
        layout.finish(targets, &names, bindings)
    }
}
