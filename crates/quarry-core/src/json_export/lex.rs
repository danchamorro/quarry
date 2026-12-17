//! Shared JSON token boundaries for cell inspection and export.

#[doc(hidden)]
pub fn scan_json_string(bytes: &[u8], start: usize) -> Result<usize, (usize, &'static str)> {
    if bytes.get(start) != Some(&b'"') {
        return Err((start, "expected a JSON string"));
    }
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return Ok(i + 1);
        }
        if b < 0x20 {
            return Err((i, "unescaped control character in JSON string"));
        }
        if b == b'\\' {
            i += 1;
            let Some(&esc) = bytes.get(i) else {
                return Err((i, "unterminated escape sequence in JSON string"));
            };
            match esc {
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                    i += 1;
                }
                b'u' => {
                    if i + 4 >= bytes.len() {
                        return Err((i, "incomplete \\uXXXX escape in JSON string"));
                    }
                    for j in 1..=4 {
                        if !bytes[i + j].is_ascii_hexdigit() {
                            return Err((i + j, "invalid hex digit in \\uXXXX escape"));
                        }
                    }
                    i += 5;
                }
                _ => {
                    return Err((i, "invalid escape sequence in JSON string"));
                }
            }
        } else {
            i += 1;
        }
    }
    Err((start, "unterminated JSON string"))
}

#[doc(hidden)]
pub fn scan_json_number(bytes: &[u8], start: usize) -> Result<usize, (usize, &'static str)> {
    let mut i = start;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    match bytes.get(i) {
        Some(&b'0') => {
            i += 1;
            if bytes.get(i).is_some_and(u8::is_ascii_digit) {
                return Err((i, "leading zeros are not allowed in JSON numbers"));
            }
        }
        Some(b'1'..=b'9') => {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
        _ => return Err((i, "expected digit in JSON number")),
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
            return Err((i, "expected digit after decimal point in JSON number"));
        }
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
            return Err((i, "expected digit in JSON number exponent"));
        }
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    Ok(i)
}
