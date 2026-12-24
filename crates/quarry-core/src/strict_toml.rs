//! Strict lexical pieces of TOML shared by Quarry's small hand-edited settings files.
//!
//! Each file format keeps its own grammar and rejects everything it does not define. This
//! module only covers what must behave the same everywhere: allowed characters, comments,
//! line endings and quoted strings. It is not a general TOML parser.

fn is_prohibited_toml_doc_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{0000}'..='\u{0008}' | '\u{000B}' | '\u{000C}' | '\u{000E}'..='\u{001F}' | '\u{007F}'
    )
}

fn is_prohibited_toml_raw_char(ch: char) -> bool {
    matches!(ch, '\u{0000}'..='\u{0008}' | '\u{000A}'..='\u{001F}' | '\u{007F}')
}

fn is_toml_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}

pub fn trim_ws(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t'))
}

/// Rejects bare carriage returns and control characters that TOML forbids anywhere in a file.
pub fn validate_document_chars(file_name: &str, content: &str) -> Result<(), String> {
    let bytes = content.as_bytes();
    let mut line_no = 1usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = content[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if ch == '\r' {
            if bytes.get(i + 1) != Some(&b'\n') {
                return Err(format!(
                    "{file_name} line {line_no}: bare carriage return (`\\r`) is not valid TOML."
                ));
            }
            i += 1;
            continue;
        }
        if ch == '\n' {
            line_no += 1;
            i += 1;
            continue;
        }
        if is_prohibited_toml_doc_char(ch) {
            return Err(format!(
                "{file_name} line {line_no}: prohibited control character `U+{:04X}` is not allowed in TOML.",
                ch as u32
            ));
        }
        i += ch_len;
    }
    Ok(())
}

/// Byte cursor over one TOML document that tracks the current line for diagnostics.
pub struct TomlCursor<'a> {
    pub src: &'a str,
    pub pos: usize,
    pub line: usize,
}

impl<'a> TomlCursor<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            line: 1,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    pub fn peek_byte(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    pub fn skip_horizontal_ws(&mut self) {
        while let Some(b) = self.peek_byte() {
            if is_toml_ws(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_comment(&mut self) {
        if self.peek_byte() == Some(b'#') {
            while let Some(b) = self.peek_byte() {
                if b == b'\n' || b == b'\r' {
                    break;
                }
                self.pos += 1;
            }
        }
    }

    fn consume_newline(&mut self) -> bool {
        match self.peek_byte() {
            Some(b'\n') => {
                self.pos += 1;
                self.line += 1;
                true
            }
            Some(b'\r') if self.src.as_bytes().get(self.pos + 1) == Some(&b'\n') => {
                self.pos += 2;
                self.line += 1;
                true
            }
            _ => false,
        }
    }

    pub fn skip_ws_comments_and_newlines(&mut self) {
        loop {
            self.skip_horizontal_ws();
            self.skip_comment();
            if !self.consume_newline() {
                break;
            }
        }
    }

    pub fn expect_end_of_line_or_eof(&mut self) -> Result<(), String> {
        self.skip_horizontal_ws();
        self.skip_comment();
        if self.peek_byte().is_none() || self.consume_newline() {
            Ok(())
        } else {
            Err("unexpected trailing tokens after value.".into())
        }
    }

    pub fn parse_quoted_string(&mut self) -> Result<String, String> {
        let before = self.rest();
        let (decoded, after) = parse_quoted_toml_string_prefix(before)?;
        let consumed = before.len() - after.len();
        self.pos += consumed;
        Ok(decoded)
    }
}

fn parse_toml_unicode_escape(
    chars: &mut std::str::Chars<'_>,
    hex_digits: usize,
) -> Result<char, String> {
    let mut hex = String::with_capacity(hex_digits);
    for _ in 0..hex_digits {
        let Some(ch) = chars.next() else {
            return Err("incomplete unicode escape sequence.".into());
        };
        if !ch.is_ascii_hexdigit() {
            return Err(format!("invalid hex digit `{ch}` in unicode escape."));
        }
        hex.push(ch);
    }
    let code = u32::from_str_radix(&hex, 16)
        .map_err(|_| "invalid unicode escape scalar value.".to_owned())?;
    char::from_u32(code)
        .ok_or_else(|| format!("unicode escape `U+{code:04X}` is not a valid scalar value."))
}

/// Parses one quoted TOML string at the start of `input`, returning `(decoded, remainder)`.
fn parse_quoted_toml_string_prefix(input: &str) -> Result<(String, &str), String> {
    if let Some(rest) = input.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('b') => out.push('\u{0008}'),
                    Some('f') => out.push('\u{000C}'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('u') => out.push(parse_toml_unicode_escape(&mut chars, 4)?),
                    Some('U') => out.push(parse_toml_unicode_escape(&mut chars, 8)?),
                    Some(other) => {
                        return Err(format!("unsupported escape sequence `\\{other}`."));
                    }
                    None => return Err("unterminated escape sequence.".into()),
                }
            } else if ch == '"' {
                closed = true;
                break;
            } else if is_prohibited_toml_raw_char(ch) {
                return Err(format!(
                    "unescaped control character `U+{:04X}` is not allowed in TOML strings.",
                    ch as u32
                ));
            } else {
                out.push(ch);
            }
        }
        if !closed {
            return Err("unclosed double-quoted string.".into());
        }
        return Ok((out, chars.as_str()));
    }

    if let Some(rest) = input.strip_prefix('\'') {
        let Some(end) = rest.find('\'') else {
            return Err("unclosed single-quoted string.".into());
        };
        let val = &rest[..end];
        if let Some(bad) = val.chars().find(|&c| is_prohibited_toml_raw_char(c)) {
            return Err(format!(
                "unescaped control character `U+{:04X}` is not allowed in TOML strings.",
                bad as u32
            ));
        }
        return Ok((val.to_owned(), &rest[end + 1..]));
    }

    Err("expected a quoted TOML string (`\"...\"` or `'...'`).".into())
}
