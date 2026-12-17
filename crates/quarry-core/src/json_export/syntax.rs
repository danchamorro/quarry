//! The inspector's lexer preserves numeric spellings. Here we also require
//! unambiguous object keys, paired surrogates and one complete JSON value.
//! Profiles read the same strict tokens as embedded values, without a DOM.
use super::{scan_json_number, scan_json_string};
use std::borrow::Cow;
use std::collections::HashSet;

const MAX_DEPTH: usize = 64;
const MAX_OBJECT_KEYS: usize = 65_536;
const MAX_KEY_BYTES: usize = 8 * 1024 * 1024;

/// Avoid growing an oversized row up to six times its input length before
/// rejecting it. Ordinary short values avoid the extra scan entirely.
pub(super) fn quote_fits(value: &str, allowance: usize) -> bool {
    let Some(budget) = allowance.checked_sub(2) else {
        return false;
    };
    if value.len() > budget {
        return false;
    }
    if value.len() <= budget / 6 {
        return true;
    }
    let mut extra = budget - value.len();
    for b in value.bytes() {
        let cost = match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 1,
            0..=31 => 5,
            _ => continue,
        };
        if extra < cost {
            return false;
        }
        extra -= cost;
    }
    true
}

/// Escape only the characters JSON requires, copying ordinary UTF-8 in spans.
pub(super) fn quote(out: &mut String, value: &str) {
    const HEX: &[u8] = b"0123456789abcdef";
    out.push('"');
    let mut start = 0;
    for (i, &byte) in value.as_bytes().iter().enumerate() {
        if byte >= b' ' && !matches!(byte, b'"' | b'\\') {
            continue;
        }
        out.push_str(&value[start..i]);
        match byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            8 => out.push_str("\\b"),
            12 => out.push_str("\\f"),
            n => {
                out.push_str("\\u00");
                out.push(HEX[(n >> 4) as usize] as char);
                out.push(HEX[(n & 15) as usize] as char);
            }
        }
        start = i + 1;
    }
    out.push_str(&value[start..]);
    out.push('"');
}

pub(super) fn number(value: &str) -> bool {
    scan_json_number(value.as_bytes(), 0) == Ok(value.len())
}

/// Call only on a valid JSON number. Common short decimals are always finite.
/// Probe range only for potential overflow. The encoder copies the original
/// spelling, including all significant digits, regardless of parsing precision.
pub(super) fn finite_magnitude(value: &str) -> bool {
    (value.len() < 309 && !value.contains(['e', 'E']))
        || value.parse::<f64>().is_ok_and(f64::is_finite)
}

pub(super) fn integer(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    !digits.is_empty()
        && (digits == "0" || !digits.starts_with('0'))
        && digits.as_bytes().iter().all(u8::is_ascii_digit)
}

/// True for non-integral JSON numbers and integers in -(2^53-1)..=2^53-1.
/// Work on the spelling. Parsing as f64 could round a fraction to an integer
/// or turn two distinct IDs into the same value before we check their range.
pub(super) fn js_safe_integer(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if !digits.contains(['.', 'e', 'E']) {
        return digits.len() < 16 || (digits.len() == 16 && digits <= "9007199254740991");
    }
    let (mantissa, exponent) = digits
        .split_once(['e', 'E'])
        .map_or((digits, 0i64), |(m, e)| {
            let exp = e.parse::<i64>().unwrap_or(if e.starts_with('-') {
                i64::MIN
            } else {
                i64::MAX
            });
            (m, exp)
        });
    let point = mantissa.find('.').unwrap_or(mantissa.len()) as i64;
    let mut leading = 0i64;
    let mut significant = 0i64;
    let mut last_nonzero = 0;
    let mut prefix = 0u64;
    for b in mantissa.bytes().filter(|&b| b != b'.') {
        if b == b'0' && significant == 0 {
            leading += 1;
            continue;
        }
        significant += 1;
        if b != b'0' {
            last_nonzero = significant;
        }
        if significant <= 16 {
            prefix = prefix * 10 + u64::from(b - b'0');
        }
    }
    let positions = exponent.saturating_add(point - leading);
    if significant == 0 || positions < last_nonzero || positions < 16 {
        return true;
    }
    positions == 16
        && prefix * 10_u64.pow(16u32.saturating_sub(significant as u32)) <= 9_007_199_254_740_991
}

pub(super) struct Cursor<'a> {
    input: &'a str,
    pos: usize,
    key_bytes: usize,
    keys: usize,
    key_limit: usize,
    // Examples consume only the type hint. Exported values must also fit
    // the numeric range of JSON consumers.
    numbers: Numbers,
    output_limit: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Numbers {
    SyntaxOnly,
    Finite,
    SafeIntegers,
}

impl<'a> Cursor<'a> {
    pub fn new(input: &'a str) -> Self {
        Self {
            input,
            pos: 0,
            key_bytes: 0,
            keys: 0,
            key_limit: MAX_OBJECT_KEYS,
            numbers: Numbers::Finite,
            output_limit: usize::MAX,
        }
    }

    pub fn for_example(input: &'a str) -> Self {
        Self {
            numbers: Numbers::SyntaxOnly,
            ..Self::new(input)
        }
    }

    pub fn for_profile(input: &'a str) -> Self {
        Self {
            key_limit: 5 * crate::MAX_TRANSFORMATION_COLUMNS + 16,
            ..Self::new(input)
        }
    }

    fn fail(&self, message: &str) -> String {
        format!("{message} at byte {}", self.pos + 1)
    }

    pub(super) fn peek(&mut self) -> Option<u8> {
        let bytes = self.input.as_bytes();
        while matches!(bytes.get(self.pos), Some(b' ' | b'\r' | b'\n' | b'\t')) {
            self.pos += 1;
        }
        bytes.get(self.pos).copied()
    }

    fn take(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), String> {
        if self.take(expected) {
            return Ok(());
        }
        Err(self.fail(&format!("Expected '{}'", expected as char)))
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if self.peek().is_some() {
            return Err(self.fail("Unexpected trailing content"));
        }
        Ok(())
    }

    pub fn null(&mut self) -> bool {
        self.peek();
        if self.input[self.pos..].starts_with("null") {
            self.pos += 4;
            return true;
        }
        false
    }

    pub fn boolean(&mut self) -> Result<bool, String> {
        self.peek();
        for (name, value) in [("true", true), ("false", false)] {
            if self.input[self.pos..].starts_with(name) {
                self.pos += name.len();
                return Ok(value);
            }
        }
        Err(self.fail("Expected true or false"))
    }

    fn numeric(&mut self) -> Result<&'a str, String> {
        self.peek();
        let start = self.pos;
        self.pos = scan_json_number(self.input.as_bytes(), start)
            .map_err(|(i, msg)| format!("{msg} at byte {}", i + 1))?;
        Ok(&self.input[start..self.pos])
    }

    pub fn unsigned(&mut self) -> Result<usize, String> {
        self.numeric()?
            .parse()
            .map_err(|_| self.fail("Expected an unsigned integer"))
    }

    fn string_token(&mut self) -> Result<&'a str, String> {
        if self.peek() != Some(b'"') {
            return Err(self.fail("Expected a JSON string"));
        }
        let start = self.pos;
        self.pos = scan_json_string(self.input.as_bytes(), start)
            .map_err(|(i, msg)| format!("{msg} at byte {}", i + 1))?;
        Ok(&self.input[start + 1..self.pos - 1])
    }

    pub fn string(&mut self) -> Result<Cow<'a, str>, String> {
        let token = self.string_token()?;
        unescape(token).map_err(|s| self.fail(s))
    }

    pub fn object(
        &mut self,
        mut field: impl FnMut(&str, &mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        self.expect(b'{')?;
        if self.take(b'}') {
            return Ok(());
        }
        let mut seen = HashSet::new();
        loop {
            let key = self.string()?;
            self.keys += 1;
            self.key_bytes += key.len();
            if self.keys > self.key_limit || self.key_bytes > MAX_KEY_BYTES {
                return Err(self.fail("Too many JSON keys or key bytes"));
            }
            self.expect(b':')?;
            if seen.contains(&key) {
                return Err(self.fail("Duplicate JSON object key"));
            }
            field(&key, self)?;
            seen.insert(key);
            if self.take(b'}') {
                return Ok(());
            }
            self.expect(b',')?;
        }
    }

    pub fn array(
        &mut self,
        mut element: impl FnMut(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        self.expect(b'[')?;
        if self.take(b']') {
            return Ok(());
        }
        loop {
            element(self)?;
            if self.take(b']') {
                return Ok(());
            }
            self.expect(b',')?;
        }
    }

    // Use a bounded recursive walk. A row with embedded newlines must still be
    // exactly one physical line in NDJSON. Never convert numbers through f64.
    pub(super) fn compact(&mut self, out: &mut String, depth: usize) -> Result<(), String> {
        match self.peek() {
            Some(b'{' | b'[') if depth >= MAX_DEPTH => {
                return Err(self.fail("Embedded JSON exceeds 64 levels"));
            }
            Some(b'{') => {
                self.append(out, "{")?;
                let mut first = true;
                self.object(|key, c| {
                    if !first {
                        c.append(out, ",")?;
                    }
                    first = false;
                    if !quote_fits(key, c.output_limit.saturating_sub(out.len())) {
                        return Err(c.size_error());
                    }
                    quote(out, key);
                    c.append(out, ":")?;
                    c.compact(out, depth + 1)
                })?;
                self.append(out, "}")?;
            }
            Some(b'[') => {
                self.append(out, "[")?;
                let mut first = true;
                self.array(|c| {
                    if !first {
                        c.append(out, ",")?;
                    }
                    first = false;
                    c.compact(out, depth + 1)
                })?;
                self.append(out, "]")?;
            }
            Some(b'"') => {
                let token = self.string_token()?;
                if token.len() + 2 > self.output_limit.saturating_sub(out.len()) {
                    return Err(self.size_error());
                }
                if token.contains("\\u") {
                    unescape(token).map_err(|s| self.fail(s))?;
                }
                out.push('"');
                out.push_str(token);
                out.push('"');
            }
            Some(b't' | b'f') => {
                let value = if self.boolean()? { "true" } else { "false" };
                self.append(out, value)?;
            }
            Some(b'n') if self.null() => self.append(out, "null")?,
            Some(b'-' | b'0'..=b'9') => {
                let value = self.numeric()?;
                if self.numbers != Numbers::SyntaxOnly && !finite_magnitude(value) {
                    return Err(
                        self.fail("Embedded number exceeds the finite 64-bit floating-point range")
                    );
                }
                if self.numbers == Numbers::SafeIntegers && !js_safe_integer(value) {
                    return Err(self.fail("Embedded integer exceeds the JavaScript safe range"));
                }
                self.append(out, value)?;
            }
            _ => return Err(self.fail("Expected a JSON value")),
        }
        Ok(())
    }

    fn append(&self, out: &mut String, value: &str) -> Result<(), String> {
        if value.len() > self.output_limit.saturating_sub(out.len()) {
            return Err(self.size_error());
        }
        out.push_str(value);
        Ok(())
    }

    fn size_error(&self) -> String {
        if self.output_limit == super::MAX_PREVIEW_BYTES {
            super::stream::PREVIEW_LIMIT.into()
        } else {
            "value exceeds 64 MiB after JSON encoding.".into()
        }
    }
}

pub(super) fn embedded(out: &mut String, input: &str, safe_integers: bool) -> Result<(), String> {
    embedded_bounded(out, input, safe_integers, usize::MAX)
}

pub(super) fn embedded_bounded(
    out: &mut String,
    input: &str,
    safe_integers: bool,
    limit: usize,
) -> Result<(), String> {
    let mut cursor = Cursor::new(input);
    if safe_integers {
        cursor.numbers = Numbers::SafeIntegers;
    }
    cursor.output_limit = limit;
    cursor.compact(out, 0)?;
    cursor.finish()
}

// The lexer has already verified the escape alphabet and lengths.
fn unescape(token: &str) -> Result<Cow<'_, str>, &'static str> {
    if !token.contains('\\') {
        return Ok(Cow::Borrowed(token));
    }
    let mut result = String::with_capacity(token.len());
    let mut rest = token;
    while let Some(i) = rest.find('\\') {
        result.push_str(&rest[..i]);
        let escaped = rest.as_bytes()[i + 1];
        rest = &rest[i + 2..];
        result.push(match escaped {
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let first =
                    u16::from_str_radix(&rest[..4], 16).map_err(|_| "Invalid Unicode escape")?;
                rest = &rest[4..];
                if (0xd800..=0xdbff).contains(&first) {
                    rest = rest.strip_prefix("\\u").ok_or("Unpaired high surrogate")?;
                    let last = u16::from_str_radix(&rest[..4], 16)
                        .map_err(|_| "Invalid Unicode escape")?;
                    if !(0xdc00..=0xdfff).contains(&last) {
                        return Err("Unpaired high surrogate");
                    }
                    rest = &rest[4..];
                    char::from_u32(0x10000 + ((first as u32 - 0xd800) << 10) + last as u32 - 0xdc00)
                        .ok_or("Invalid Unicode code point")?
                } else {
                    char::from_u32(first as u32).ok_or("Unpaired low surrogate")?
                }
            }
            v => v as char,
        });
    }
    result.push_str(rest);
    Ok(Cow::Owned(result))
}
