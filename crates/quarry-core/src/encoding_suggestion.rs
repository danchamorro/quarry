//! Encoding suggestions from bytes that opening a file already read.
//!
//! A suggestion never changes how a file is read. It only gives a person something to
//! check, so it stays silent unless the sample speaks clearly for an encoding.

use std::io::Read;
use std::path::Path;

use crate::{Encoding, QuarryError};

/// Characters shown on each side of the first character that reads differently.
const PREVIEW_CONTEXT: usize = 24;
/// The rest of a longer sample is not checked, so a huge first record stays cheap.
pub(crate) const MAX_SAMPLE: usize = 1024 * 1024;
/// Fewer NUL bytes than this say nothing about UTF-16.
const MIN_UTF16_NULS: usize = 4;

/// Encodings that fit the first bytes of a file that does not look like UTF-8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodingSuggestion {
    /// The encodings to offer. Several entries read the sample identically and are equals.
    pub encodings: Vec<Encoding>,
    /// Part of one real cell as UTF-8 shows it.
    pub before: String,
    /// The same bytes in the suggested encodings.
    pub after: String,
}

impl EncodingSuggestion {
    /// Completes "This file …" with what the sample shows.
    pub fn reason(&self) -> &'static str {
        if self.encodings.iter().any(|encoding| encoding.is_utf16()) {
            "looks like UTF-16 without a byte-order mark"
        } else {
            "is not valid UTF-8"
        }
    }

    /// The offered encodings as a phrase, such as "Windows-1252 or ISO-8859-1".
    pub fn names(&self) -> String {
        let names: Vec<_> = self
            .encodings
            .iter()
            .map(|encoding| encoding.label())
            .collect();
        names.join(" or ")
    }

    /// Checks the start of an uncompressed file, also when it cannot be split into rows.
    pub fn from_file(path: impl AsRef<Path>, delimiter: u8) -> Result<Option<Self>, QuarryError> {
        let mut sample = Vec::new();
        crate::source_stamp::open_regular_file(path.as_ref())?
            .take(MAX_SAMPLE as u64 + 1)
            .read_to_end(&mut sample)?;
        let complete = sample.len() <= MAX_SAMPLE;
        Ok(Self::from_sample(&sample, complete, delimiter))
    }

    /// Checks a sample that starts at byte 0 of a file read as UTF-8 without anyone
    /// choosing it. `complete` tells whether the sample is the whole file.
    pub(crate) fn from_sample(sample: &[u8], complete: bool, delimiter: u8) -> Option<Self> {
        let marked = [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be]
            .iter()
            .any(|encoding| sample.starts_with(encoding.bom()));
        if marked {
            return None;
        }
        let complete = complete && sample.len() <= MAX_SAMPLE;
        let sample = &sample[..sample.len().min(MAX_SAMPLE)];
        if sample.contains(&0) {
            return utf16_suggestion(sample, complete, delimiter);
        }
        let first = first_misfit(sample, complete)?;
        let has_c1 = sample.iter().any(|byte| (0x80..=0x9f).contains(byte));
        let encodings = if has_c1 {
            // ISO-8859-1 has only invisible control characters there.
            vec![Encoding::Windows1252]
        } else {
            vec![Encoding::Windows1252, Encoding::Latin1]
        };
        // Bytes that Windows-1252 leaves undefined rule it out.
        if has_c1
            && sample
                .iter()
                .any(|byte| matches!(byte, 0x81 | 0x8d | 0x8f | 0x90 | 0x9d))
        {
            return None;
        }
        let cell = cell_around(sample, first, delimiter);
        let after = decoded(encodings[0], cell)?;
        Some(Self {
            encodings,
            before: shown(&String::from_utf8_lossy(cell)),
            after: shown(&after),
        })
    }
}

/// Names UTF-16 when text without a byte-order mark could not even be split into rows, such
/// as with quoted cells. `sample` starts at byte 0 of a file nobody chose an encoding for.
pub(crate) fn explain_failure(error: QuarryError, sample: &[u8], complete: bool) -> QuarryError {
    let structural = matches!(
        error,
        QuarryError::Parse(_)
            | QuarryError::BootstrapLimitExceeded { .. }
            | QuarryError::RecordTooLarge { .. }
    );
    match EncodingSuggestion::from_sample(sample, complete, b',') {
        Some(suggestion) if structural && suggestion.encodings[0].is_utf16() => {
            QuarryError::Encoding(format!(
                "This file {}. Use File > Open with Encoding > {}, or --encoding {} in the CLI. Reading it as UTF-8 failed: {error}",
                suggestion.reason(),
                suggestion.names(),
                suggestion.encodings[0].option_name(),
            ))
        }
        _ => error,
    }
}

/// The first byte that is not UTF-8, unless valid UTF-8 characters are at least as common
/// as misfits: then the file is damaged UTF-8, and any other encoding would garble it.
fn first_misfit(sample: &[u8], complete: bool) -> Option<usize> {
    let (mut first, mut misfits, mut characters) = (None, 0_usize, 0_usize);
    let mut position = 0;
    while position < sample.len() {
        let rest = &sample[position..];
        let error = std::str::from_utf8(rest).err();
        let valid = error.map_or(rest.len(), |error| error.valid_up_to());
        // Every non-ASCII character has exactly one lead byte.
        characters += rest[..valid].iter().filter(|&&byte| byte >= 0xc0).count();
        let Some(error) = error else { break };
        let length = match error.error_len() {
            Some(length) => length,
            // The sample ends inside a character.
            None if !complete => break,
            None => rest.len() - valid,
        };
        first.get_or_insert(position + valid);
        misfits += 1;
        position += valid + length;
    }
    first.filter(|_| misfits > characters)
}

fn utf16_suggestion(sample: &[u8], complete: bool, delimiter: u8) -> Option<EncodingSuggestion> {
    if complete && !sample.len().is_multiple_of(2) {
        return None;
    }
    let mut nuls = [0_usize; 2];
    for (position, _) in sample.iter().enumerate().filter(|(_, byte)| **byte == 0) {
        nuls[position % 2] += 1;
    }
    let (encoding, dominant, other) = if nuls[1] > nuls[0] {
        (Encoding::Utf16Le, nuls[1], nuls[0])
    } else {
        (Encoding::Utf16Be, nuls[0], nuls[1])
    };
    let units = sample.len() / 2;
    // Even text without Latin letters has delimiters and line breaks, one NUL each.
    if dominant < MIN_UTF16_NULS || other * 50 > dominant || dominant * 16 < units {
        return None;
    }
    let mut sample = &sample[..units * 2];
    if !complete && ends_with_high_surrogate(sample, encoding) {
        // The other half of this character comes after the sample.
        sample = &sample[..sample.len() - 2];
    }
    let text = decoded(encoding, sample)?;
    // The delimiter was detected in misread text, so other common ones end a cell too.
    let is_boundary = |character| {
        is_boundary(character, delimiter) || matches!(character, ',' | ';' | '\t' | '|')
    };
    // Text beyond ASCII proves more than a header such as "id".
    let telling = text
        .find(|character: char| !character.is_ascii())
        .or_else(|| text.find(|character| !is_boundary(character)))?;
    let start = text[..telling]
        .char_indices()
        .rev()
        .take(PREVIEW_CONTEXT)
        .take_while(|(_, character)| !is_boundary(*character))
        .last()
        .map_or(telling, |(position, _)| position);
    let cell = &text[start..];
    let cell = &cell[..cell.find(is_boundary).unwrap_or(cell.len())];
    let units_before = text[..start].encode_utf16().count();
    let bytes = &sample[units_before * 2..(units_before + cell.encode_utf16().count()) * 2];
    Some(EncodingSuggestion {
        encodings: vec![encoding],
        before: shown(&String::from_utf8_lossy(bytes)),
        after: shown(cell),
    })
}

fn ends_with_high_surrogate(sample: &[u8], encoding: Encoding) -> bool {
    let high_byte = match (encoding, sample) {
        (Encoding::Utf16Le, [.., high]) | (Encoding::Utf16Be, [.., high, _]) => *high,
        _ => return false,
    };
    (0xd8..=0xdb).contains(&high_byte)
}

/// Characters that end a cell. The preview needs a readable part of one cell, not exact
/// parsing.
fn is_boundary(character: char, delimiter: u8) -> bool {
    character == char::from(delimiter) || matches!(character, '"' | '\r' | '\n')
}

fn cell_around(sample: &[u8], misfit: usize, delimiter: u8) -> &[u8] {
    let boundary = |byte: &u8| is_boundary(char::from(*byte), delimiter);
    let continues = |position: usize| matches!(sample.get(position), Some(0x80..=0xbf));
    let mut start = sample[..misfit]
        .iter()
        .rposition(boundary)
        .map_or(0, |position| position + 1)
        .max(misfit.saturating_sub(PREVIEW_CONTEXT));
    let mut end = sample[misfit..]
        .iter()
        .position(boundary)
        .map_or(sample.len(), |length| misfit + length)
        .min(misfit + PREVIEW_CONTEXT);
    // The shortened context must not cut a valid character in two.
    while start < misfit && continues(start) {
        start += 1;
    }
    while end > misfit + 1 && continues(end) {
        end -= 1;
    }
    &sample[start..end]
}

fn decoded(encoding: Encoding, bytes: &[u8]) -> Option<String> {
    let text = encoding.decode(bytes, usize::MAX).ok()?;
    String::from_utf8(text.into_owned()).ok()
}

/// Bounds the text and makes control characters visible.
fn shown(text: &str) -> String {
    text.chars()
        .take(PREVIEW_CONTEXT * 2)
        .map(|character| match character {
            '\0'..='\x1f' => char::from_u32(0x2400 + character as u32).unwrap_or(' '),
            character if character.is_control() => char::REPLACEMENT_CHARACTER,
            character => character,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggest(sample: &[u8]) -> Option<EncodingSuggestion> {
        EncodingSuggestion::from_sample(sample, true, b',')
    }

    fn utf16(text: &str, encoding: Encoding) -> Vec<u8> {
        encoding
            .encode(text.as_bytes(), usize::MAX)
            .unwrap()
            .into_owned()
    }

    #[test]
    fn readable_utf8_gets_no_suggestion() {
        for sample in [
            &b""[..],
            b"id,city\n1,Boston\n",
            "id,city\n1,Málaga €\n".as_bytes(),
            b"\xef\xbb\xbfid\n\xe9\n",
        ] {
            assert_eq!(suggest(sample), None);
        }
    }

    #[test]
    fn single_byte_text_suggests_equals_unless_windows_punctuation_occurs() {
        let both = suggest(b"id,city\n1,\"M\xe1laga\"\n").unwrap();
        assert_eq!(both.encodings, [Encoding::Windows1252, Encoding::Latin1]);
        assert_eq!(both.before, "M\u{fffd}laga");
        assert_eq!(both.after, "Málaga");
        let cell = &b"M\xe1laga"[..];
        for encoding in &both.encodings {
            assert_eq!(decoded(*encoding, cell).unwrap(), both.after);
        }

        let windows = suggest(b"id,price\n1,\x80 5\n2,caf\xe9\n").unwrap();
        assert_eq!(windows.encodings, [Encoding::Windows1252]);
        assert_eq!(windows.after, "€ 5");
    }

    #[test]
    fn bytes_undefined_in_windows_1252_give_no_suggestion() {
        for byte in [0x81, 0x8d, 0x8f, 0x90, 0x9d] {
            assert_eq!(suggest(&[b'a', b',', byte, 0xe9, b'\n']), None);
        }
    }

    #[test]
    fn damaged_utf8_gets_no_suggestion() {
        let mut sample = "id,city\n1,Málaga\n2,Córdoba\n".as_bytes().to_vec();
        sample.extend_from_slice(b"3,Le\xf3n\n");
        assert_eq!(suggest(&sample), None);
    }

    #[test]
    fn a_character_cut_by_the_sample_end_is_not_a_misfit() {
        let sample = &b"id,city\n1,M\xc3"[..];
        assert_eq!(EncodingSuggestion::from_sample(sample, false, b','), None);
        assert!(EncodingSuggestion::from_sample(sample, true, b',').is_some());
    }

    #[test]
    fn utf16_without_a_mark_is_suggested_from_nul_positions() {
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
            let plain = suggest(&utf16("name,city\nAda,Bonn\n", encoding)).unwrap();
            assert_eq!(plain.after, "name");
            let sample = utf16("name,city\nMálaga,1\n🦀,Łódź\n", encoding);
            let suggestion = suggest(&sample).unwrap();
            assert_eq!(suggestion.encodings, [encoding]);
            assert_eq!(suggestion.after, "Málaga");
            assert!(suggestion.before.contains('␀'), "{}", suggestion.before);

            // Also when the sample stops in the middle of the crab.
            let cut = utf16("name,city\n张,Málaga\n🦀", encoding);
            let cut = &cut[..cut.len() - 2];
            assert_eq!(suggest(cut), None);
            assert!(EncodingSuggestion::from_sample(cut, false, b',').is_some());
        }
    }

    #[test]
    fn binary_and_nul_padded_data_get_no_suggestion() {
        for sample in [
            &b"id,name\n1,ab\0\0\0\0\0\0\n2,cd\0\0\0\0\0\0\n"[..],
            b"id,name\n1,a\0b\n",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x01\0\0\0\x01\0\x08\x06\0\0",
            &[0; 64],
        ] {
            assert_eq!(suggest(sample), None);
        }
    }

    #[test]
    fn a_lone_low_surrogate_rules_utf16_out() {
        let mut sample = utf16("id,city\n1,Bonn\n", Encoding::Utf16Le);
        sample.extend_from_slice(&[0x01, 0xdc]);
        assert_eq!(EncodingSuggestion::from_sample(&sample, false, b','), None);
    }

    #[test]
    fn previews_stay_in_one_cell_and_keep_whole_characters() {
        let caret = EncodingSuggestion::from_sample(b"1^M\xe1laga^Spain\n", true, b'^');
        assert_eq!(caret.unwrap().after, "Málaga");

        // The context starts and ends inside a two-byte character.
        let mut sample = b"id\n\xe9\xe9\n".to_vec();
        sample.extend_from_slice("ñ".repeat(2).as_bytes());
        sample.extend_from_slice(&[b'x'; 23]);
        sample.push(0xe9);
        sample.extend_from_slice(&[b'y'; 22]);
        sample.extend_from_slice("ñ".as_bytes());
        let misfit = sample.len() - 25;
        assert_eq!(sample[misfit], 0xe9);
        let cell = cell_around(&sample, misfit, b',');
        assert_eq!(String::from_utf8_lossy(cell).matches('\u{fffd}').count(), 1);
    }

    #[test]
    fn a_utf16_preview_ignores_a_delimiter_found_in_misread_text() {
        // One byte of this character is a comma.
        let sample = utf16("AB;本CD\nx;y\n", Encoding::Utf16Le);
        assert_eq!(suggest(&sample).unwrap().after, "本CD");
    }

    #[test]
    fn a_long_sample_is_checked_only_at_its_start() {
        let mut sample = b"id,city\n1,M\xe1laga\n".to_vec();
        sample.resize(MAX_SAMPLE, b'x');
        sample.push(0x81);
        let suggestion = suggest(&sample).unwrap();
        assert_eq!(suggestion.encodings.len(), 2);
    }

    #[test]
    fn previews_are_bounded_and_show_control_characters() {
        let mut sample = vec![b'x'; 5000];
        sample.push(0xe9);
        sample.push(1);
        sample.extend_from_slice(&[b'y'; 5000]);
        let suggestion = suggest(&sample).unwrap();
        assert!(suggestion.after.chars().count() <= PREVIEW_CONTEXT * 2);
        assert!(suggestion.after.contains("é␁y"));
    }

    #[test]
    fn a_utf16_file_that_cannot_open_names_the_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let text = utf16("id,name\n1,\"Ada, B\"\n", Encoding::Utf16Le);
        let plain = dir.path().join("quoted.csv");
        std::fs::write(&plain, &text).unwrap();
        let options = crate::OpenOptions::default();
        let error = crate::Session::open(&plain, options)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--encoding utf-16le"), "{error}");
        // The original reason stays visible.
        assert!(error.contains("failed: "), "{error}");
        let broken = dir.path().join("broken.csv");
        std::fs::write(&broken, [&text[..], &[0x01, 0xd8]].concat()).unwrap();
        let unhelped = crate::Session::open(&broken, options)
            .unwrap_err()
            .to_string();
        assert!(!unhelped.contains("--encoding"), "{unhelped}");
        let session =
            crate::Session::open_with_encoding(&plain, options, Some(Encoding::Utf16Le)).unwrap();
        assert_eq!(session.first_rows[1].fields[1], b"Ada, B");

        let compressed = dir.path().join("quoted.csv.gz");
        std::fs::write(&compressed, gzip(&text)).unwrap();
        let error = crate::CompressedBootstrap::open(&compressed, options, None, None)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("--encoding utf-16le"), "{error}");
    }

    #[test]
    fn a_compressed_sample_knows_when_it_is_the_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = b"id,city\n1,Bonn\n".to_vec();
        bytes.resize(511, b'x');
        // Alone at the end this byte could start a longer UTF-8 character.
        bytes.push(0xe9);
        let path = dir.path().join("edge.csv.gz");
        std::fs::write(&path, gzip(&bytes)).unwrap();
        let options = crate::OpenOptions {
            delimiter: Some(b','),
            rows: 1,
            ..Default::default()
        };
        let bootstrap = crate::CompressedBootstrap::open(&path, options, None, None).unwrap();
        assert!(bootstrap.encoding_suggestion().is_some());
        assert!(bootstrap.preview_session().encoding_suggestion().is_some());
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }
}
