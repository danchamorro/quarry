//! Split the current backing generation at logical record boundaries. Planning retains
//! one extent per part and one per edited record; unchanged records of any size stream.
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

use crate::destination::Directory;
use crate::encoding::RecordScanner;
use crate::export::{open_unchanged_source, source_starts_with_bom};
use crate::positional_io::read_at_exact_or_eof;
use crate::sort::serialize_fields;
use crate::split_publish::SplitStaging;
use crate::storage::{output_parent, storage_error};
use crate::{
    BoundaryTrust, DEFAULT_MAX_RECORD_BYTES, DEFAULT_READ_CHUNK, FilterEdits, FrozenHeaderEdits,
    MAX_TRANSFORMATION_COLUMNS, QuarryError, Session, SourceGuard,
};

const PART_LIMIT: usize = 10_000;
const OVERFLOW: QuarryError =
    QuarryError::InvalidOption("Split output exceeds the supported size.");

#[derive(Clone, Debug)]
pub enum SplitFileMode {
    Rows(u64),
    /// (Local physical row, verified byte offset in the active backing file).
    Bookmarks(Vec<(u64, u64)>),
}

/// Selects which parts receive the document's frozen header band.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitFileHeaders {
    #[default]
    EveryFile,
    FirstFileOnly,
    NoHeaders,
}

impl SplitFileHeaders {
    fn include_in(self, part_index: usize) -> bool {
        match self {
            Self::EveryFile => true,
            Self::FirstFileOnly => part_index == 0,
            Self::NoHeaders => false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SplitFileOptions {
    pub mode: SplitFileMode,
    pub headers: SplitFileHeaders,
    pub footer: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct SplitFileProgress {
    pub bytes_scanned: u64,
    pub total_bytes: u64,
    pub done: bool,
}

struct Progress {
    bytes: AtomicU64,
    cancel: AtomicBool,
}

impl Progress {
    fn check(&self) -> Result<(), QuarryError> {
        if self.cancel.load(Ordering::Acquire) {
            Err(io::Error::new(io::ErrorKind::Interrupted, "Split cancelled.").into())
        } else {
            Ok(())
        }
    }
}

pub struct SplitFileJob<T> {
    progress: Arc<Progress>,
    total: u64,
    handle: Option<JoinHandle<Result<Option<T>, QuarryError>>>,
}

impl<T: Send + 'static> SplitFileJob<T> {
    fn spawn(
        total: u64,
        work: impl FnOnce(&Progress) -> Result<T, QuarryError> + Send + 'static,
    ) -> Result<Self, QuarryError> {
        let progress = Arc::new(Progress {
            bytes: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
        });
        let worker = Arc::clone(&progress);
        let handle = thread::Builder::new()
            .name("quarry-split".into())
            .spawn(move || {
                let result = work(&worker);
                if worker.cancel.load(Ordering::Acquire) {
                    Ok(None)
                } else {
                    result.map(Some)
                }
            })?;
        Ok(Self {
            progress,
            total,
            handle: Some(handle),
        })
    }

    pub fn wait(mut self) -> Result<Option<T>, QuarryError> {
        self.handle
            .take()
            .expect("split worker exists")
            .join()
            .map_err(|_| QuarryError::WorkerPanicked)?
    }
}

impl<T> SplitFileJob<T> {
    pub fn progress(&self) -> SplitFileProgress {
        SplitFileProgress {
            bytes_scanned: self.progress.bytes.load(Ordering::Relaxed),
            total_bytes: self.total,
            done: self
                .handle
                .as_ref()
                .is_none_or(|handle| handle.is_finished()),
        }
    }

    pub fn cancel(&self) {
        self.progress.cancel.store(true, Ordering::Release);
    }
}

impl<T> Drop for SplitFileJob<T> {
    fn drop(&mut self) {
        // A detached worker retains its session and owns its unpublished staging folder.
        // Dropping a job never waits for a slow disk on the UI thread.
        self.cancel();
    }
}

struct Input {
    session: Arc<Session>,
    original: Option<(PathBuf, SourceGuard)>,
    frozen: FrozenHeaderEdits,
    cells: FilterEdits,
}

impl Input {
    fn check(&self) -> Result<(), QuarryError> {
        self.session.ensure_source_unchanged()?;
        self.session.ensure_compressed_source_unchanged()?;
        if let Some((path, guard)) = &self.original
            && !guard.matches_path(path)?
        {
            return Err(QuarryError::SourceChanged);
        }
        Ok(())
    }

    fn open(&self) -> Result<File, QuarryError> {
        self.check()?;
        open_unchanged_source(&self.session.path, &self.session.source_stamp)
    }

    /// Only edited records are materialized. The byte range excludes any file signature.
    fn rewrite(&self, file: &File, edit: &Edit) -> Result<Vec<u8>, QuarryError> {
        let length = edit.bytes.end - edit.bytes.start;
        if length > DEFAULT_MAX_RECORD_BYTES as u64 {
            return Err(QuarryError::RecordTooLarge {
                limit: DEFAULT_MAX_RECORD_BYTES,
            });
        }
        let mut raw = vec![0; length as usize];
        read_exact_at(file, edit.bytes.start, &mut raw)?;
        let session = &self.session;
        let decoded = session.encoding.decode(&raw, DEFAULT_MAX_RECORD_BYTES)?;
        let ending: &[u8] = if decoded.ends_with(b"\r\n") {
            b"\r\n"
        } else if decoded.ends_with(b"\n") {
            b"\n"
        } else {
            b""
        };
        // The input range has already had its physical file signature removed.
        let mut fields = quarry_delimited::parse_record_with_dialect_and_field_limit(
            &decoded,
            quarry_delimited::ScannerDialect::rfc4180(session.dialect.delimiter),
            quarry_delimited::ByteEncodingClass::SingleByteAsciiSuperset,
            MAX_TRANSFORMATION_COLUMNS,
        )?;
        if edit.row < session.data_start_row() {
            if session.dialect.has_header && edit.row + 1 == session.data_start_row() {
                for (&col, value) in &self.frozen.headers {
                    overlay(&mut fields, col, value)?;
                }
            } else {
                for (&(_, col), value) in self
                    .frozen
                    .preamble
                    .range((edit.row, 0)..=(edit.row, usize::MAX))
                {
                    overlay(&mut fields, col, value)?;
                }
            }
        } else {
            for (&(_, col), value) in self.cells.range((edit.row, 0)..=(edit.row, usize::MAX)) {
                overlay(&mut fields, col, value)?;
            }
        }
        let data = serialize_fields(
            &fields,
            session.dialect.delimiter,
            ending,
            DEFAULT_MAX_RECORD_BYTES,
        )?;
        Ok(session
            .encoding
            .encode(&data, DEFAULT_MAX_RECORD_BYTES)?
            .into_owned())
    }
}

fn overlay<'a>(
    fields: &mut [Cow<'a, [u8]>],
    column: usize,
    value: &'a [u8],
) -> Result<(), QuarryError> {
    let field = fields.get_mut(column).ok_or(QuarryError::InvalidOption(
        "Split edit refers to a missing column.",
    ))?;
    *field = Cow::Borrowed(value);
    Ok(())
}

#[derive(Debug)]
struct Edit {
    row: u64,
    bytes: Range<u64>,
}

#[derive(Default)]
struct Span {
    bytes: Range<u64>,
    edits: Vec<Edit>,
    output_bytes: u64,
}

impl Span {
    fn append(
        &mut self,
        file: &File,
        input: &Input,
        row: u64,
        bytes: Range<u64>,
        edited: bool,
    ) -> Result<(), QuarryError> {
        if self.bytes.is_empty() {
            self.bytes.start = bytes.start;
        }
        self.bytes.end = bytes.end;
        let length = if edited {
            let edit = Edit { row, bytes };
            let len = input.rewrite(file, &edit)?.len() as u64;
            self.edits.push(edit);
            len
        } else {
            bytes.end - bytes.start
        };
        self.output_bytes = self.output_bytes.checked_add(length).ok_or(OVERFLOW)?;
        Ok(())
    }

    fn write(
        &self,
        input: &Input,
        source: &File,
        target: &mut File,
        buffer: &mut [u8],
        progress: &Progress,
    ) -> Result<(), QuarryError> {
        let mut cursor = self.bytes.start;
        for edit in &self.edits {
            copy(source, cursor..edit.bytes.start, target, buffer, progress)?;
            progress.check()?;
            let data = input.rewrite(source, edit)?;
            target.write_all(&data)?;
            progress
                .bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
            cursor = edit.bytes.end;
        }
        copy(source, cursor..self.bytes.end, target, buffer, progress)
    }
}

fn copy(
    source: &File,
    range: Range<u64>,
    target: &mut File,
    buffer: &mut [u8],
    progress: &Progress,
) -> Result<(), QuarryError> {
    let mut offset = range.start;
    while offset < range.end {
        progress.check()?;
        let length = (range.end - offset).min(buffer.len() as u64) as usize;
        read_exact_at(source, offset, &mut buffer[..length])?;
        target.write_all(&buffer[..length])?;
        offset += length as u64;
        progress.bytes.fetch_add(length as u64, Ordering::Relaxed);
    }
    Ok(())
}

fn begins_with_literal_bom(
    file: &File,
    record: &Range<u64>,
    encoding: crate::Encoding,
) -> Result<bool, QuarryError> {
    let bom = encoding.bom();
    if bom.is_empty() || record.end - record.start < bom.len() as u64 {
        return Ok(false);
    }
    let mut head = [0; 3];
    read_exact_at(file, record.start, &mut head[..bom.len()])?;
    Ok(&head[..bom.len()] == bom)
}

fn read_exact_at(source: &File, offset: u64, buffer: &mut [u8]) -> Result<(), QuarryError> {
    if read_at_exact_or_eof(source, offset, buffer)? != buffer.len() {
        return Err(QuarryError::SourceChanged);
    }
    Ok(())
}

struct Part {
    data: Span,
    include_headers: bool,
    bom: bool,
    footer_separator: Vec<u8>,
}

pub struct SplitFilePlan {
    pub part_count: usize,
    pub data_rows: u64,
    pub output_bytes: u64,
    input: Input,
    prefix: Span,
    // Interior sections inherit the parent header even when it is outside the window.
    section_header: Vec<u8>,
    parts: Vec<Part>,
    footer: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitFileSummary {
    /// Verified after publication. None means the split committed but its path could not be confirmed.
    pub destination: Option<PathBuf>,
    pub part_count: usize,
    pub data_rows: u64,
    pub bytes_written: u64,
}

pub struct SplitFileStaged {
    staging: SplitStaging,
    input: Input,
    summary: SplitFileSummary,
}

impl SplitFileStaged {
    /// Call after checking the document generation, keeping its read lease through publication.
    /// Dropping this result instead removes all unpublished parts.
    pub fn publish(mut self) -> Result<SplitFileSummary, QuarryError> {
        self.summary.destination = self.staging.publish(|| self.input.check())?;
        Ok(self.summary)
    }
}

impl Session {
    pub fn plan_split_file(
        self: &Arc<Self>,
        options: SplitFileOptions,
        frozen: FrozenHeaderEdits,
        cells: FilterEdits,
        original: Option<(PathBuf, SourceGuard)>,
    ) -> Result<SplitFileJob<SplitFilePlan>, QuarryError> {
        let input = Input {
            session: Arc::clone(self),
            original,
            frozen,
            cells,
        };
        SplitFileJob::spawn(self.active_byte_len(), move |progress| {
            plan(input, options, progress)
        })
    }
}

fn prepare_mode(mode: &mut SplitFileMode, session: &Session) -> Result<(), QuarryError> {
    if session
        .section_bounds()
        .is_some_and(|bounds| bounds.trust == BoundaryTrust::Speculative)
    {
        return Err(QuarryError::InvalidOption(
            "Verify the section boundary before splitting this section.",
        ));
    }
    match mode {
        SplitFileMode::Rows(0) => Err(QuarryError::InvalidOption(
            "Rows per part must be at least 1.",
        )),
        SplitFileMode::Rows(_) => Ok(()),
        SplitFileMode::Bookmarks(targets) => {
            targets.retain(|&(row, _)| row > session.data_start_row());
            targets.sort_unstable();
            targets.dedup();
            if targets.is_empty() {
                return Err(QuarryError::InvalidOption(
                    "Bookmark a data row after the first before splitting.",
                ));
            }
            if targets.len() >= PART_LIMIT {
                return Err(part_limit());
            }
            Ok(())
        }
    }
}

fn part_limit() -> QuarryError {
    QuarryError::InvalidOption("A split can create at most 10,000 parts.")
}

fn footer_bytes(session: &Session, footer: Option<&str>) -> Result<Vec<u8>, QuarryError> {
    let Some(footer) = footer else {
        return Ok(Vec::new());
    };
    if footer.is_empty() || footer.contains(['\r', '\n']) {
        return Err(QuarryError::InvalidOption(
            "Enter a single nonempty footer record without newlines.",
        ));
    }
    if footer.len() >= DEFAULT_MAX_RECORD_BYTES {
        return Err(QuarryError::RecordTooLarge {
            limit: DEFAULT_MAX_RECORD_BYTES,
        });
    }
    quarry_delimited::parse_record_with_dialect_and_field_limit(
        footer.as_bytes(),
        quarry_delimited::ScannerDialect::rfc4180(session.dialect.delimiter),
        quarry_delimited::ByteEncodingClass::SingleByteAsciiSuperset,
        MAX_TRANSFORMATION_COLUMNS,
    )?;
    let mut bytes = footer.as_bytes().to_vec();
    bytes.push(b'\n');
    Ok(session
        .encoding
        .encode(&bytes, DEFAULT_MAX_RECORD_BYTES)?
        .into_owned())
}

fn plan(
    input: Input,
    mut options: SplitFileOptions,
    progress: &Progress,
) -> Result<SplitFilePlan, QuarryError> {
    let session = &input.session;
    prepare_mode(&mut options.mode, session)?;
    let mut file = input.open()?;
    let encoding = session.encoding;
    let interior = session.section_is_interior();
    let has_bom = if interior {
        session.section.as_ref().is_some_and(|s| s.bom_len > 0)
    } else {
        source_starts_with_bom(&mut file, encoding)?
    };
    let data_start = session.data_start_row();
    // Within a counted section, only the tail of the parent's frozen band may remain.
    // When present, the physical column header is its final local row.
    let preamble_rows = data_start.saturating_sub(u64::from(session.dialect.has_header));
    if input
        .cells
        .first_key_value()
        .is_some_and(|((row, _), _)| *row < data_start)
        || (!session.dialect.has_header && !input.frozen.headers.is_empty())
        || input
            .frozen
            .preamble
            .last_key_value()
            .is_some_and(|((row, _), _)| *row >= preamble_rows)
    {
        return Err(QuarryError::InvalidOption(
            "Split edits do not match the document’s header settings.",
        ));
    }
    let section_header = if options.headers.include_in(0)
        && interior
        && data_start == 0
        && session.dialect.has_header
    {
        let mut fields = session
            .header_row()
            .ok_or(QuarryError::InvalidOption("Section header is unavailable."))?
            .fields
            .clone();
        for (&col, value) in &input.frozen.headers {
            *fields
                .get_mut(col)
                .ok_or(QuarryError::InvalidOption("Missing section header column."))? =
                value.clone();
        }
        let utf8 = serialize_fields(
            &fields,
            session.dialect.delimiter,
            b"\n",
            DEFAULT_MAX_RECORD_BYTES,
        )?;
        encoding
            .encode(&utf8, DEFAULT_MAX_RECORD_BYTES)?
            .into_owned()
    } else {
        Vec::new()
    };
    let footer = footer_bytes(session, options.footer.as_deref())?;
    let mut parts: Vec<Part> = Vec::new();
    let mut prefix = Span::default();
    let mut prefix_needs_bom = false;
    let mut bookmark_index = 0;
    let mut cells = input.cells.keys().peekable();
    let mut row = 0u64;
    let (base, end) = session.active_byte_range();
    scan(&file, session, base..end, progress, |mut bytes| {
        let mut edited = false;
        while cells.peek().is_some_and(|(r, _)| *r == row) {
            edited = true;
            cells.next();
        }
        if row == 0 && !interior && has_bom {
            bytes.start += encoding.bom().len() as u64;
        }
        if row < data_start {
            if options.headers.include_in(0) {
                let changed = session.dialect.has_header
                    && row == preamble_rows
                    && !input.frozen.headers.is_empty()
                    || input
                        .frozen
                        .preamble
                        .range((row, 0)..=(row, usize::MAX))
                        .next()
                        .is_some();
                if row == 0 && interior && !has_bom && !changed {
                    prefix_needs_bom = begins_with_literal_bom(&file, &bytes, encoding)?;
                }
                prefix.append(&file, &input, row, bytes, changed)?;
            }
        } else {
            let at_boundary = match &options.mode {
                SplitFileMode::Rows(n) => (row - data_start).is_multiple_of(*n),
                SplitFileMode::Bookmarks(targets) => {
                    if let Some(&(bookmarked, offset)) = targets.get(bookmark_index)
                        && bookmarked == row
                    {
                        if offset != bytes.start {
                            return Err(QuarryError::InvalidOption(
                                "Bookmark location changed; check the split again.",
                            ));
                        }
                        bookmark_index += 1;
                        true
                    } else {
                        row == data_start
                    }
                }
            };
            if at_boundary {
                if parts.len() == PART_LIMIT {
                    return Err(part_limit());
                }
                // A raw interior record can start with a literal U+FEFF. Give the part
                // an explicit signature so reopening strips only that added signature.
                let include_headers = options.headers.include_in(parts.len())
                    && (prefix.output_bytes > 0 || !section_header.is_empty());
                let literal_bom = if include_headers {
                    prefix_needs_bom
                } else {
                    !has_bom && !edited && begins_with_literal_bom(&file, &bytes, encoding)?
                };
                parts.push(Part {
                    data: Span::default(),
                    include_headers,
                    bom: has_bom || literal_bom,
                    footer_separator: Vec::new(),
                });
            }
            parts
                .last_mut()
                .expect("first data row starts a part")
                .data
                .append(&file, &input, row, bytes, edited)?;
        }
        row += 1;
        Ok(())
    })?;
    if cells.next().is_some()
        || matches!(options.mode, SplitFileMode::Bookmarks(ref v) if bookmark_index != v.len())
    {
        return Err(QuarryError::InvalidOption(
            "A split edit or bookmark refers to a missing row.",
        ));
    }
    if parts.is_empty() {
        return Err(QuarryError::InvalidOption(
            "The document contains no data rows to split.",
        ));
    }
    let mut output_bytes = 0u64;
    for part in &mut parts {
        // Every non-final record has a terminator; a final unterminated record
        // needs a separator before a footer. A bare CR can itself be field data.
        if !footer.is_empty() && part.data.bytes.end == end {
            let mut tail = [0; 2];
            let width = encoding.width();
            read_exact_at(&file, end - width as u64, &mut tail[..width])?;
            if !encoding.ends_with_ascii(&tail[..width], b'\n') {
                let ending: &[u8] = if encoding.ends_with_ascii(&tail[..width], b'\r') {
                    b"\r\n"
                } else {
                    b"\n"
                };
                part.footer_separator = encoding.encode(ending, 4)?.into_owned();
            }
        }
        for size in [
            part.data.output_bytes,
            if part.include_headers {
                prefix.output_bytes
            } else {
                0
            },
            if part.include_headers {
                section_header.len() as u64
            } else {
                0
            },
            if part.bom {
                encoding.bom().len() as u64
            } else {
                0
            },
            footer.len() as u64,
            part.footer_separator.len() as u64,
        ] {
            output_bytes = output_bytes.checked_add(size).ok_or(OVERFLOW)?;
        }
    }
    input.check()?;
    Ok(SplitFilePlan {
        part_count: parts.len(),
        data_rows: row - data_start,
        output_bytes,
        parts,
        input,
        prefix,
        section_header,
        footer,
    })
}

fn scan(
    file: &File,
    session: &Session,
    bytes: Range<u64>,
    progress: &Progress,
    mut emit: impl FnMut(Range<u64>) -> Result<(), QuarryError>,
) -> Result<(), QuarryError> {
    let mut scanner = RecordScanner::at_offset_with_bom_handling(
        session.dialect.delimiter,
        bytes.start,
        session.encoding,
        !session.section_is_interior(),
    )?;
    let mut buffer = vec![0; DEFAULT_READ_CHUNK];
    let mut start = bytes.start;
    let mut offset = start;
    while offset < bytes.end {
        progress.check()?;
        let length = (bytes.end - offset).min(buffer.len() as u64) as usize;
        read_exact_at(file, offset, &mut buffer[..length])?;
        let mut result = Ok(());
        let scanned = scanner.scan_chunk(&buffer[..length], offset, |end| {
            if result.is_ok() {
                result = emit(start..end);
            }
            start = end;
        });
        result?;
        scanned?;
        offset += length as u64;
        progress
            .bytes
            .store(offset - bytes.start, Ordering::Relaxed);
    }
    let mut last = None;
    scanner.finish(bytes.end, |end| last = Some(start..end))?;
    if let Some(bytes) = last {
        emit(bytes)?;
    }
    progress.check()
}

impl SplitFilePlan {
    pub fn part_name(&self, number: usize) -> String {
        let extension = match self.input.session.dialect.delimiter {
            b'\t' => "tsv",
            b'|' => "psv",
            _ => "csv",
        };
        let width = self.parts.len().to_string().len();
        format!("part-{number:0width$}.{extension}")
    }

    pub fn start_write(
        self,
        destination: PathBuf,
    ) -> Result<SplitFileJob<SplitFileStaged>, QuarryError> {
        SplitFileJob::spawn(self.output_bytes, move |progress| {
            self.stage(destination, progress, |_| Ok(()))
        })
    }

    fn stage(
        self,
        destination: PathBuf,
        progress: &Progress,
        before_sync: impl Fn(usize) -> io::Result<()>,
    ) -> Result<SplitFileStaged, QuarryError> {
        let file = self.input.open()?;
        progress.check()?;
        let requested_parent = output_parent(&destination);
        let parent = Directory::open(requested_parent)
            .map_err(|error| storage_error(requested_parent, error))?;
        let uses_working_copy = self
            .input
            .original
            .as_ref()
            .is_some_and(|(original, _)| original != self.input.session.path());
        if uses_working_copy || self.input.session.is_compressed() {
            let private = Directory::open(output_parent(self.input.session.path()))?;
            if parent.is_within(&private)? {
                return Err(QuarryError::InvalidOption(
                    "Choose an output folder outside Quarry's temporary working folder.",
                ));
            }
        }
        parent.storage_space()?.require(self.output_bytes)?;
        let mut staging = SplitStaging::new(&destination, parent)?;
        let mut buffer = vec![0; DEFAULT_READ_CHUNK];
        for (index, part) in self.parts.iter().enumerate() {
            progress.check()?;
            let mut target = staging.create_part(OsStr::new(&self.part_name(index + 1)))?;
            if part.bom {
                target.write_all(self.input.session.encoding.bom())?;
            }
            if part.include_headers {
                self.prefix
                    .write(&self.input, &file, &mut target, &mut buffer, progress)?;
                target.write_all(&self.section_header)?;
                progress
                    .bytes
                    .fetch_add(self.section_header.len() as u64, Ordering::Relaxed);
            }
            part.data
                .write(&self.input, &file, &mut target, &mut buffer, progress)?;
            target.write_all(&part.footer_separator)?;
            target.write_all(&self.footer)?;
            before_sync(index + 1)?;
            target.sync_all()?;
            progress.bytes.fetch_add(
                (self.footer.len()
                    + part.footer_separator.len()
                    + if part.bom {
                        self.input.session.encoding.bom().len()
                    } else {
                        0
                    }) as u64,
                Ordering::Relaxed,
            );
        }
        progress.check()?;
        if progress.bytes.load(Ordering::Relaxed) != self.output_bytes {
            return Err(QuarryError::SourceChanged);
        }
        self.input.check()?;
        let summary = SplitFileSummary {
            part_count: self.parts.len(),
            data_rows: self.data_rows,
            bytes_written: self.output_bytes,
            destination: None,
        };
        Ok(SplitFileStaged {
            staging,
            input: self.input,
            summary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use crate::{ByteWindow, SectionOpenOptions};
    use crate::{Encoding, HeaderMode, OpenOptions};
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    fn open(path: &Path, bytes: &[u8], header: bool) -> Arc<Session> {
        fs::write(path, bytes).unwrap();
        Arc::new(
            Session::open(
                path,
                OpenOptions {
                    delimiter: Some(b','),
                    header_mode: if header {
                        HeaderMode::FirstRow
                    } else {
                        HeaderMode::NoHeader
                    },
                    ..Default::default()
                },
            )
            .unwrap(),
        )
    }

    fn build_plan(
        session: &Arc<Session>,
        mode: SplitFileMode,
        footer: Option<&str>,
    ) -> Result<SplitFilePlan, QuarryError> {
        session
            .plan_split_file(
                SplitFileOptions {
                    mode,
                    headers: SplitFileHeaders::default(),
                    footer: footer.map(str::to_owned),
                },
                FrozenHeaderEdits::default(),
                FilterEdits::default(),
                None,
            )?
            .wait()?
            .ok_or(QuarryError::InvalidOption("unexpected cancellation"))
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn write(plan: SplitFilePlan, destination: &Path) -> SplitFileSummary {
        let bytes = plan.output_bytes;
        let staged = plan
            .start_write(destination.to_owned())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert!(!destination.exists());
        let summary = staged.publish().unwrap();
        assert_eq!(summary.bytes_written, bytes);
        summary
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn edited_and_unedited_records_match_exact_header_footer_and_plan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.csv");
        let raw = b"report\r\nid,value\r\n1,\"a\nb\"\r\n2,raw\r\n3,last";
        fs::write(&path, raw).unwrap();
        let session = Arc::new(
            Session::open(
                &path,
                OpenOptions {
                    delimiter: Some(b','),
                    header_mode: HeaderMode::FirstRow,
                    header_offset_rows: 1,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let frozen = FrozenHeaderEdits {
            preamble: BTreeMap::from([((0, 0), b"report 2".to_vec())]),
            headers: BTreeMap::from([(1, b"note".to_vec())]),
        };
        let cells = Arc::new(BTreeMap::from([((3, 1), Arc::new(b"a,b".to_vec()))]));
        for (headers, first_prefix, second_prefix) in [
            (SplitFileHeaders::EveryFile, true, true),
            (SplitFileHeaders::FirstFileOnly, true, false),
            (SplitFileHeaders::NoHeaders, false, false),
        ] {
            let options = SplitFileOptions {
                mode: SplitFileMode::Rows(2),
                headers,
                footer: Some("END".into()),
            };
            let plan = session
                .plan_split_file(options, frozen.clone(), Arc::clone(&cells), None)
                .unwrap()
                .wait()
                .unwrap()
                .unwrap();
            let band: &[u8] = b"report 2\r\nid,note\r\n";
            let first = [
                if first_prefix { band } else { b"" },
                b"1,\"a\nb\"\r\n2,\"a,b\"\r\nEND\n",
            ]
            .concat();
            let second = [if second_prefix { band } else { b"" }, b"3,last\nEND\n"].concat();
            assert_eq!(plan.output_bytes, (first.len() + second.len()) as u64);
            assert_eq!(plan.part_count, 2);
            let dest = dir.path().join(format!("parts-{headers:?}"));
            assert_eq!(write(plan, &dest).data_rows, 3);
            assert_eq!(fs::read(dest.join("part-1.csv")).unwrap(), first);
            assert_eq!(fs::read(dest.join("part-2.csv")).unwrap(), second);
        }
        assert_eq!(fs::read(path).unwrap(), raw);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn headerless_bookmarks_preserve_boundaries_bom_and_unterminated_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"\xef\xbb\xbfa,0\r\n\"b\nc\",1\n\xef\xbb\xbfz,2";
        let session = open(&dir.path().join("source"), bytes, false);
        let offset = session.first_rows[2].offset;
        let mode = SplitFileMode::Bookmarks(vec![(2, offset), (0, 0), (2, offset)]);
        let (first, second) = bytes.split_at(offset as usize);
        for headers in [
            SplitFileHeaders::EveryFile,
            SplitFileHeaders::FirstFileOnly,
            SplitFileHeaders::NoHeaders,
        ] {
            let plan = session
                .plan_split_file(
                    SplitFileOptions {
                        mode: mode.clone(),
                        headers,
                        footer: None,
                    },
                    FrozenHeaderEdits::default(),
                    FilterEdits::default(),
                    None,
                )
                .unwrap()
                .wait()
                .unwrap()
                .unwrap();
            let dest = dir.path().join(format!("parts-{headers:?}"));
            write(plan, &dest);
            assert_eq!(fs::read(dest.join("part-1.csv")).unwrap(), first);
            assert_eq!(
                fs::read(dest.join("part-2.csv")).unwrap(),
                [&b"\xef\xbb\xbf"[..], second].concat()
            );
        }
        assert!(
            build_plan(
                &session,
                SplitFileMode::Bookmarks(vec![(2, offset + 1)]),
                None
            )
            .is_err()
        );
        assert!(build_plan(&session, SplitFileMode::Bookmarks(vec![(3, 99)]), None).is_err());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn omitted_headers_preserve_leading_bom_data_in_raw_and_edited_bookmarked_rows() {
        let dir = tempfile::tempdir().unwrap();
        let session = open(
            &dir.path().join("input"),
            b"id\n\xef\xbb\xbffirst\nold\n\xef\xbb\xbflast",
            true,
        );
        let mode = SplitFileMode::Bookmarks(vec![
            (2, session.first_rows[2].offset),
            (3, session.first_rows[3].offset),
        ]);
        let cells = Arc::new(BTreeMap::from([(
            (2, 0),
            Arc::new(b"\xef\xbb\xbfedit".to_vec()),
        )]));
        for (headers, expected_first, expected_middle, expected_last) in [
            (
                SplitFileHeaders::FirstFileOnly,
                &b"id\n\xef\xbb\xbffirst\n"[..],
                &b"\"\xef\xbb\xbfedit\"\n"[..],
                &b"\xef\xbb\xbf\xef\xbb\xbflast"[..],
            ),
            (
                SplitFileHeaders::NoHeaders,
                b"\xef\xbb\xbf\xef\xbb\xbffirst\n",
                b"\"\xef\xbb\xbfedit\"\n",
                b"\xef\xbb\xbf\xef\xbb\xbflast",
            ),
        ] {
            let options = SplitFileOptions {
                mode: mode.clone(),
                headers,
                footer: None,
            };
            let plan = session
                .plan_split_file(
                    options,
                    FrozenHeaderEdits::default(),
                    Arc::clone(&cells),
                    None,
                )
                .unwrap()
                .wait()
                .unwrap()
                .unwrap();
            assert_eq!(
                plan.output_bytes,
                (expected_first.len() + expected_middle.len() + expected_last.len()) as u64
            );
            let dest = dir.path().join(format!("parts-{headers:?}"));
            assert_eq!(write(plan, &dest).data_rows, 3);
            for (number, expected) in [expected_first, expected_middle, expected_last]
                .into_iter()
                .enumerate()
            {
                assert_eq!(
                    fs::read(dest.join(format!("part-{}.csv", number + 1))).unwrap(),
                    expected
                );
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn verified_section_repeats_parent_header_and_uses_absolute_bookmark_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.csv");
        fs::write(&path, b"id,col\n0,x\n1,y\n2,z\n3,a\n").unwrap();
        let session = Arc::new(
            Session::open_section(
                &path,
                ByteWindow::new(11, 8).unwrap(),
                SectionOpenOptions {
                    open: OpenOptions {
                        delimiter: Some(b','),
                        header_mode: HeaderMode::FirstRow,
                        ..Default::default()
                    },
                    quote_free_confirmed: true,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        assert!(session.section_is_interior());
        assert_eq!(
            session.section_bounds().unwrap().trust,
            BoundaryTrust::Verified
        );
        for (headers, first, second) in [
            (
                SplitFileHeaders::EveryFile,
                &b"id,col\n1,y\n"[..],
                &b"id,col\n2,z\n"[..],
            ),
            (SplitFileHeaders::FirstFileOnly, b"id,col\n1,y\n", b"2,z\n"),
            (SplitFileHeaders::NoHeaders, b"1,y\n", b"2,z\n"),
        ] {
            let options = SplitFileOptions {
                mode: SplitFileMode::Bookmarks(vec![(1, session.first_rows[1].offset)]),
                headers,
                footer: None,
            };
            let plan = session
                .plan_split_file(
                    options,
                    FrozenHeaderEdits::default(),
                    FilterEdits::default(),
                    None,
                )
                .unwrap()
                .wait()
                .unwrap()
                .unwrap();
            assert_eq!(plan.output_bytes, (first.len() + second.len()) as u64);
            let dest = dir.path().join(format!("parts-{headers:?}"));
            write(plan, &dest);
            assert_eq!(fs::read(dest.join("part-1.csv")).unwrap(), first);
            assert_eq!(fs::read(dest.join("part-2.csv")).unwrap(), second);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn counted_section_keeps_its_remaining_frozen_rows_in_the_requested_parts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counted.csv");
        for has_header in [true, false] {
            let outside: &[u8] = b"outside,window\r\n";
            let column_header: &[u8] = if has_header { b"id,old\r\n" } else { b"" };
            let source = [
                outside,
                b"\xef\xbb\xbfkept,raw\r\nlast,old\r\n",
                column_header,
                b"1,a\r\n2,b",
            ]
            .concat();
            fs::write(&path, &source).unwrap();
            let session = Session::open_section(
                &path,
                ByteWindow::from_range(outside.len() as u64, source.len() as u64).unwrap(),
                SectionOpenOptions {
                    open: OpenOptions {
                        delimiter: Some(b','),
                        header_mode: if has_header {
                            HeaderMode::FirstRow
                        } else {
                            HeaderMode::NoHeader
                        },
                        header_offset_rows: 3,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
            let crate::VerifyBoundaryOutcome::Verified { bounds, .. } = session
                .start_verify_section_boundary(None)
                .unwrap()
                .wait()
                .unwrap()
            else {
                panic!("expected verified section")
            };
            let session = Arc::new(session.with_verified_section_bounds(bounds).unwrap());
            assert_eq!(
                session.section_bounds().unwrap().first_global_row(),
                Some(1)
            );
            assert_eq!(session.data_start_row(), 2 + u64::from(has_header));

            let unedited = build_plan(&session, SplitFileMode::Rows(1), None).unwrap();
            let output = dir.path().join(format!("unedited-{has_header}"));
            write(unedited, &output);
            assert_eq!(
                fs::read(output.join("part-1.csv")).unwrap(),
                [
                    &b"\xef\xbb\xbf\xef\xbb\xbfkept,raw\r\nlast,old\r\n"[..],
                    column_header,
                    b"1,a\r\n"
                ]
                .concat()
            );

            let frozen = FrozenHeaderEdits {
                preamble: BTreeMap::from([((1, 1), b"edited".to_vec())]),
                headers: if has_header {
                    BTreeMap::from([(1, b"name".to_vec())])
                } else {
                    BTreeMap::new()
                },
            };
            let header: &[u8] = if has_header { b"id,name\r\n" } else { b"" };
            let band = [
                &b"\xef\xbb\xbf\xef\xbb\xbfkept,raw\r\nlast,edited\r\n"[..],
                header,
            ]
            .concat();
            for (headers, first_band, second_band) in [
                (
                    SplitFileHeaders::EveryFile,
                    band.as_slice(),
                    band.as_slice(),
                ),
                (SplitFileHeaders::FirstFileOnly, band.as_slice(), &[]),
                (SplitFileHeaders::NoHeaders, &[], &[]),
            ] {
                let options = SplitFileOptions {
                    mode: SplitFileMode::Rows(1),
                    headers,
                    footer: None,
                };
                let plan = session
                    .plan_split_file(options, frozen.clone(), FilterEdits::default(), None)
                    .unwrap()
                    .wait()
                    .unwrap()
                    .unwrap();
                let first = [first_band, b"1,a\r\n"].concat();
                let second = [second_band, b"2,b"].concat();
                assert_eq!(plan.output_bytes, (first.len() + second.len()) as u64);
                let dest = dir.path().join(format!("parts-{has_header}-{headers:?}"));
                assert_eq!(write(plan, &dest).data_rows, 2);
                assert_eq!(fs::read(dest.join("part-1.csv")).unwrap(), first);
                assert_eq!(fs::read(dest.join("part-2.csv")).unwrap(), second);
            }
        }
    }

    #[test]
    fn unverified_section_cannot_publish_torn_records_in_either_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("section.csv");
        fs::write(&path, b"a,b\nc,d\ne,f\ng,h\n").unwrap();
        let session = Arc::new(
            Session::open_section(
                &path,
                crate::ByteWindow::from_range(4, 12).unwrap(),
                crate::SectionOpenOptions {
                    open: OpenOptions {
                        delimiter: Some(b','),
                        header_mode: HeaderMode::NoHeader,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        assert_eq!(
            session.section_bounds().unwrap().trust,
            BoundaryTrust::Speculative
        );
        for mode in [
            SplitFileMode::Rows(1),
            SplitFileMode::Bookmarks(vec![(1, 8)]),
        ] {
            assert!(
                matches!(build_plan(&session, mode, None), Err(QuarryError::InvalidOption(message)) if message.contains("section boundary"))
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn utf16_outputs_keep_signatures_footer_encoding_and_bare_cr_data() {
        let dir = tempfile::tempdir().unwrap();
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
            let encoded = |data: &[u8]| encoding.encode(data, 4096).unwrap().into_owned();
            let raw = [encoding.bom().to_vec(), encoded(b"id\r\n01\r\n02\r")].concat();
            let session = open(&dir.path().join("input"), &raw, true);
            let plan = build_plan(&session, SplitFileMode::Rows(1), Some("ö")).unwrap();
            let dest = dir.path().join(encoding.label());
            write(plan, &dest);
            let expected = [
                encoding.bom().to_vec(),
                encoded("id\r\n02\r\r\nö\n".as_bytes()),
            ]
            .concat();
            assert_eq!(fs::read(dest.join("part-2.csv")).unwrap(), expected);
        }
    }

    #[test]
    fn rejects_invalid_footer_unrepresentable_text_empty_data_and_excess_parts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data");
        let session = open(&path, b"h\na\n", true);
        for footer in ["new\nline", "new\rline", "\"unclosed", "a\"b"] {
            assert!(build_plan(&session, SplitFileMode::Rows(1), Some(footer)).is_err());
        }
        let latin = Arc::new(
            Session::open_with_encoding(&path, OpenOptions::default(), Some(Encoding::Latin1))
                .unwrap(),
        );
        assert!(build_plan(&latin, SplitFileMode::Rows(1), Some("👋")).is_err());
        let empty = open(&path, b"h\n", true);
        assert!(build_plan(&empty, SplitFileMode::Rows(1), None).is_err());
        let session = open(&path, &b"x\n".repeat(10_000), false);
        let plan = build_plan(&session, SplitFileMode::Rows(1), None).unwrap();
        assert_eq!(plan.part_name(1), "part-00001.csv");
        assert_eq!(plan.part_name(10_000), "part-10000.csv");
        let too_many = open(&path, &b"x\n".repeat(10_001), false);
        assert!(build_plan(&too_many, SplitFileMode::Rows(1), None).is_err());
        assert!(build_plan(&too_many, SplitFileMode::Rows(0), None).is_err());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn split_after_undo_accepts_a_sibling_of_the_active_original() {
        let root = tempfile::tempdir().unwrap();
        let data = b"id\n3\n2\n1\n";
        let original = open(&root.path().join("original.csv"), data, true);
        let mut plan = build_plan(&original, SplitFileMode::Rows(2), None).unwrap();
        // Undo restores this session but keeps the original guard for Redo.
        plan.input.original = Some((original.path().to_owned(), original.source_guard()));
        let parts = root.path().join("original_parts");
        write(plan, &parts);
        assert_eq!(fs::read(parts.join("part-1.csv")).unwrap(), b"id\n3\n2\n");
        assert_eq!(fs::read(parts.join("part-2.csv")).unwrap(), b"id\n1\n");
        assert_eq!(fs::read(original.path()).unwrap(), data);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn split_checks_private_ancestry_and_capacity_before_creating_parts() {
        let root = tempfile::tempdir().unwrap();
        let scratch = root.path().join("working");
        let nested = scratch.join("nested");
        let exports = root.path().join("exports");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&exports).unwrap();
        let original = open(&root.path().join("source.csv"), b"id\n1\n", true);
        let working = open(&scratch.join("edited.csv"), b"id\n2\n", true);
        let prepare = || {
            let mut plan = build_plan(&working, SplitFileMode::Rows(1), None).unwrap();
            plan.input.original = Some((original.path().to_owned(), original.source_guard()));
            plan
        };

        let inside = prepare().start_write(nested.join("parts")).unwrap().wait();
        assert!(
            matches!(inside, Err(QuarryError::InvalidOption(reason)) if reason.contains("temporary working folder"))
        );
        assert_eq!(fs::read_dir(&nested).unwrap().count(), 0);

        let dest = exports.join("parts");
        let mut oversized = prepare();
        oversized.output_bytes = u64::MAX;
        let full = oversized.start_write(dest.clone()).unwrap().wait();
        assert!(matches!(
            full,
            Err(QuarryError::InsufficientStorage {
                required_bytes: u64::MAX,
                ..
            })
        ));
        assert_eq!(fs::read_dir(&exports).unwrap().count(), 0);

        write(prepare(), &dest);
        assert_eq!(fs::read(dest.join("part-1.csv")).unwrap(), b"id\n2\n");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn disk_full_on_part_47_removes_the_entire_staging_folder() {
        let dir = tempfile::tempdir().unwrap();
        let session = open(&dir.path().join("input"), &b"a\n".repeat(50), false);
        let dest = dir.path().join("result");
        let plan = build_plan(&session, SplitFileMode::Rows(1), None).unwrap();
        let progress = Progress {
            bytes: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
        };
        let result = plan.stage(dest.clone(), &progress, |part| {
            assert!(!dest.exists());
            if part == 47 {
                Err(io::Error::from_raw_os_error(
                    rustix::io::Errno::NOSPC.raw_os_error(),
                ))
            } else {
                Ok(())
            }
        });
        assert!(
            matches!(result, Err(QuarryError::Io(e)) if e.raw_os_error() == Some(rustix::io::Errno::NOSPC.raw_os_error()))
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn completion_reports_the_published_location_instead_of_the_staged_display_path() {
        let dir = tempfile::tempdir().unwrap();
        let session = open(&dir.path().join("input"), b"first\nsecond\n", false);
        let parent = dir.path().join("selected");
        fs::create_dir(&parent).unwrap();
        let destination = parent.join("result");
        let plan = build_plan(&session, SplitFileMode::Rows(1), None).unwrap();
        let mut staged = plan
            .start_write(destination.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        // Inject an obsolete display location without changing anything on disk. The
        // final report must come from the successful publication in the pinned parent.
        staged.summary.destination = Some(dir.path().join("old-selection").join("result"));
        let summary = staged.publish().unwrap();
        assert_eq!(summary.destination.as_ref(), Some(&destination));
        assert_eq!(
            fs::read(destination.join("part-2.csv")).unwrap(),
            b"second\n"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn cancelled_stale_and_competing_writes_leave_destination_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        let dest = dir.path().join("parts");
        let session = open(&path, b"a\nb\nc\n", false);
        let prepare = || build_plan(&session, SplitFileMode::Rows(1), None).unwrap();
        let job = prepare().start_write(dest.clone()).unwrap();
        job.cancel();
        // Cancellation and completion may race. A completed staged result is still private.
        drop(job.wait().unwrap());
        assert!(!dest.exists());

        let staged = prepare()
            .start_write(dest.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("existing"), "keep").unwrap();
        assert!(staged.publish().is_err());
        assert_eq!(fs::read(dest.join("existing")).unwrap(), b"keep");

        let elsewhere = dir.path().join("stale");
        let staged = prepare()
            .start_write(elsewhere.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        fs::write(&path, b"changed source generation").unwrap();
        assert!(matches!(staged.publish(), Err(QuarryError::SourceChanged)));
        assert!(!elsewhere.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
