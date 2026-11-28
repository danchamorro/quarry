//! Display-space rectangular cell-range selection and bounded, zero-type-inference
//! Smart Copy serialization (TSV, CSV, JSON, ANSI SQL `IN (...)`, and Markdown).
//!
//! Two distinct clipboard copy contracts coexist in Quarry:
//! 1. **Copy Row** (existing, unchanged): serializes every actual source field of the
//!    selected row in file/source-column order as UTF-8 TSV (including hidden columns).
//! 2. **Copy Range / Smart Copy** (this module): serializes selected visible (possibly
//!    filtered) rows in display order × shown columns in display order (never hidden
//!    columns), applying sparse cell edits, bound to the document's `view_revision`,
//!    streaming large or unbuffered selections via `Session` / `FilterIndex` off the UI
//!    thread, and enforcing the 64 MiB cap **after escaping** during serialization while
//!    preserving the existing clipboard on any error.

use crate::history::SharedCellEdits;
use crate::{DocumentId, MAX_COPY_BYTES};
use quarry_core::{
    FilterIndex, FilterMatch, LiveWatchReader, Row, Session, StructuralIndex, VisitRowsError,
};
use std::collections::HashSet;
use std::fmt;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

/// Maximum number of rows read per streaming chunk in background Smart Copy jobs.
pub const COPY_STREAM_CHUNK_ROWS: usize = 512;

/// In-memory row threshold below which an already-buffered Smart Copy can execute
/// synchronously without spawning a background worker.
pub const SMART_COPY_SYNC_MAX_ROWS: u64 = 64;

/// Maximum raw input bytes across selected buffered cells for synchronous inline Smart Copy;
/// larger selections run on the cancellable background worker so UI input stays responsive.
pub const SMART_COPY_SYNC_MAX_BYTES: usize = 64 * 1024;

/// 0-based coordinate in visible display space:
/// - `row` indexes visible data rows (`0..grid_total_rows()` — filtered ordinals when a
///   filter is active, or data rows relative to `data_start` when unfiltered).
/// - `col` indexes shown columns (`0..columns.visible.len()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DisplayCellCoord {
    pub row: u64,
    pub col: usize,
}

impl DisplayCellCoord {
    pub const fn new(row: u64, col: usize) -> Self {
        Self { row, col }
    }
}

/// Rectangular selection in display space, bound to the document's `view_revision`.
///
/// Cleared cleanly whenever filtering, sorting/materialization, reload, or the column
/// view (hide/show/reorder/reset) changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayCellRange {
    pub anchor: DisplayCellCoord,
    pub active: DisplayCellCoord,
    pub view_revision: u64,
}

impl DisplayCellRange {
    pub const fn new(
        anchor: DisplayCellCoord,
        active: DisplayCellCoord,
        view_revision: u64,
    ) -> Self {
        Self {
            anchor,
            active,
            view_revision,
        }
    }

    pub fn normalized_rows(&self) -> RangeInclusive<u64> {
        self.anchor.row.min(self.active.row)..=self.anchor.row.max(self.active.row)
    }

    pub fn normalized_cols(&self) -> RangeInclusive<usize> {
        self.anchor.col.min(self.active.col)..=self.anchor.col.max(self.active.col)
    }

    pub fn row_count(&self) -> u64 {
        let rows = self.normalized_rows();
        rows.end().saturating_sub(*rows.start()).saturating_add(1)
    }

    pub fn col_count(&self) -> usize {
        let cols = self.normalized_cols();
        cols.end().saturating_sub(*cols.start()).saturating_add(1)
    }

    pub fn cell_count(&self) -> u128 {
        u128::from(self.row_count()).saturating_mul(self.col_count() as u128)
    }

    pub fn is_multi_cell(&self) -> bool {
        self.row_count() > 1 || self.col_count() > 1
    }

    pub fn contains(&self, display_row: u64, display_col: usize) -> bool {
        self.normalized_rows().contains(&display_row)
            && self.normalized_cols().contains(&display_col)
    }

    pub fn summary_label(&self) -> String {
        format!("{}×{} cells", self.row_count(), self.col_count())
    }
}

/// Supported Smart Copy output formats (all strictly verbatim — zero type inference).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SmartCopyFormat {
    Tsv,
    Csv,
    Json,
    SqlIn,
    Markdown,
}

impl SmartCopyFormat {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tsv => "TSV",
            Self::Csv => "CSV",
            Self::Json => "JSON",
            Self::SqlIn => "SQL IN",
            Self::Markdown => "Markdown",
        }
    }
}

/// One cell value fed into [`SmartCopySerializer`].
///
/// Distinguishes ragged absent fields (`Absent`) from empty present cells (`Present("")`)
/// and literal string `"NULL"` (`Present("NULL")`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartCopyCell<'a> {
    Absent,
    Present(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmartCopyError {
    EmptySelection,
    InvalidUtf8 {
        display_row: u64,
        column_name: String,
    },
    InvalidHeaderUtf8 {
        column_index: usize,
    },
    ExceedsLimit {
        limit_bytes: usize,
    },
    Cancelled,
    RowsUnavailable(String),
    Io(String),
}

impl fmt::Display for SmartCopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySelection => write!(f, "Select a cell or cell range before copying."),
            Self::InvalidUtf8 {
                display_row,
                column_name,
            } => write!(
                f,
                "Cannot copy: cell at visible row {}, column \"{}\" contains invalid UTF-8.",
                display_row.saturating_add(1),
                column_name,
            ),
            Self::InvalidHeaderUtf8 { column_index } => write!(
                f,
                "Cannot copy: header for file column {} contains invalid UTF-8.",
                column_index.saturating_add(1),
            ),
            Self::ExceedsLimit { limit_bytes } => {
                let mib = *limit_bytes as f64 / (1024.0 * 1024.0);
                if limit_bytes.is_multiple_of(1024 * 1024) {
                    write!(
                        f,
                        "Selection exceeds the {} MiB clipboard limit after formatting.",
                        limit_bytes / (1024 * 1024),
                    )
                } else {
                    write!(
                        f,
                        "Selection exceeds the {:.2} MiB ({limit_bytes} bytes) clipboard limit after formatting.",
                        mib,
                    )
                }
            }
            Self::Cancelled => write!(f, "Copy cancelled."),
            Self::RowsUnavailable(msg) | Self::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SmartCopyError {}

/// Output buffer enforcing a strict byte ceiling on **post-escape** serialized output.
struct BoundedCopyWriter {
    buf: String,
    limit_bytes: usize,
}

impl BoundedCopyWriter {
    fn new(limit_bytes: usize) -> Self {
        Self {
            buf: String::new(),
            limit_bytes,
        }
    }

    #[inline]
    fn ensure_room(&self, additional: usize) -> Result<(), SmartCopyError> {
        if self.buf.len().saturating_add(additional) > self.limit_bytes {
            Err(SmartCopyError::ExceedsLimit {
                limit_bytes: self.limit_bytes,
            })
        } else {
            Ok(())
        }
    }

    #[inline]
    fn push_str(&mut self, s: &str) -> Result<(), SmartCopyError> {
        self.ensure_room(s.len())?;
        self.buf.push_str(s);
        Ok(())
    }

    #[inline]
    fn push(&mut self, ch: char) -> Result<(), SmartCopyError> {
        self.ensure_room(ch.len_utf8())?;
        self.buf.push(ch);
        Ok(())
    }

    fn into_string(self) -> String {
        self.buf
    }
}

/// Determines whether selected column headers qualify for JSON object-row keys.
///
/// Returns `Some(keys)` only when the document has real (or user-renamed) headers,
/// every selected column has a non-empty header, and all selected headers are unique.
/// Otherwise returns `None`, signaling JSON array-of-arrays fallback.
pub fn resolve_json_object_keys(
    has_real_headers: bool,
    selected_headers: &[Option<String>],
) -> Option<Vec<String>> {
    if !has_real_headers || selected_headers.is_empty() {
        return None;
    }
    let mut keys = Vec::with_capacity(selected_headers.len());
    let mut seen = HashSet::with_capacity(selected_headers.len());
    for header in selected_headers {
        let name = header.as_deref()?;
        if name.is_empty() || !seen.insert(name) {
            return None;
        }
        keys.push(name.to_owned());
    }
    Some(keys)
}

/// Streaming serializer for Smart Copy formats enforcing post-escape byte caps and
/// zero type inference.
pub struct SmartCopySerializer {
    format: SmartCopyFormat,
    writer: BoundedCopyWriter,
    col_count: usize,
    rows_written: u64,
    json_object_keys: Option<Arc<[String]>>,
    contains_sql_backslash: bool,
}

impl SmartCopySerializer {
    pub fn new(
        format: SmartCopyFormat,
        column_names: &[String],
        json_object_keys: Option<Vec<String>>,
        limit_bytes: usize,
    ) -> Result<Self, SmartCopyError> {
        Self::with_col_count(
            format,
            column_names.len(),
            column_names,
            json_object_keys.map(Arc::from),
            limit_bytes,
        )
    }

    pub(crate) fn with_col_count(
        format: SmartCopyFormat,
        col_count: usize,
        column_names: &[String],
        json_object_keys: Option<Arc<[String]>>,
        limit_bytes: usize,
    ) -> Result<Self, SmartCopyError> {
        if col_count == 0 {
            return Err(SmartCopyError::EmptySelection);
        }
        let mut writer = BoundedCopyWriter::new(limit_bytes);
        match format {
            SmartCopyFormat::Tsv | SmartCopyFormat::Csv => {}
            SmartCopyFormat::Json => {
                writer.push('[')?;
            }
            SmartCopyFormat::SqlIn => {
                writer.push_str("IN (")?;
            }
            SmartCopyFormat::Markdown => {
                debug_assert_eq!(column_names.len(), col_count);
                writer.push('|')?;
                for name in column_names {
                    writer.push(' ')?;
                    write_markdown_escaped(&mut writer, name)?;
                    writer.push_str(" |")?;
                }
                writer.push_str("\n|")?;
                for _ in 0..col_count {
                    writer.push_str(" --- |")?;
                }
            }
        }
        Ok(Self {
            format,
            writer,
            col_count,
            rows_written: 0,
            json_object_keys,
            contains_sql_backslash: false,
        })
    }

    pub fn push_row(&mut self, cells: &[SmartCopyCell<'_>]) -> Result<(), SmartCopyError> {
        debug_assert_eq!(cells.len(), self.col_count);
        match self.format {
            SmartCopyFormat::Tsv => {
                if self.rows_written > 0 {
                    self.writer.push('\n')?;
                }
                for (idx, cell) in cells.iter().enumerate() {
                    if idx > 0 {
                        self.writer.push('\t')?;
                    }
                    if let SmartCopyCell::Present(text) = cell {
                        write_delimited_field(&mut self.writer, text, '\t')?;
                    }
                }
            }
            SmartCopyFormat::Csv => {
                if self.rows_written > 0 {
                    self.writer.push('\n')?;
                }
                for (idx, cell) in cells.iter().enumerate() {
                    if idx > 0 {
                        self.writer.push(',')?;
                    }
                    if let SmartCopyCell::Present(text) = cell {
                        write_delimited_field(&mut self.writer, text, ',')?;
                    }
                }
            }
            SmartCopyFormat::Json => {
                if self.rows_written > 0 {
                    self.writer.push_str(",\n  ")?;
                } else {
                    self.writer.push_str("\n  ")?;
                }
                if let Some(keys) = &self.json_object_keys {
                    self.writer.push('{')?;
                    for (idx, (key, cell)) in keys.iter().zip(cells.iter()).enumerate() {
                        if idx > 0 {
                            self.writer.push_str(", ")?;
                        }
                        write_json_string(&mut self.writer, key)?;
                        self.writer.push_str(": ")?;
                        match cell {
                            SmartCopyCell::Absent => self.writer.push_str("null")?,
                            SmartCopyCell::Present(text) => {
                                write_json_string(&mut self.writer, text)?;
                            }
                        }
                    }
                    self.writer.push('}')?;
                } else {
                    self.writer.push('[')?;
                    for (idx, cell) in cells.iter().enumerate() {
                        if idx > 0 {
                            self.writer.push_str(", ")?;
                        }
                        match cell {
                            SmartCopyCell::Absent => self.writer.push_str("null")?,
                            SmartCopyCell::Present(text) => {
                                write_json_string(&mut self.writer, text)?;
                            }
                        }
                    }
                    self.writer.push(']')?;
                }
            }
            SmartCopyFormat::SqlIn => {
                if self.rows_written > 0 {
                    self.writer.push_str(", ")?;
                }
                if self.col_count == 1 {
                    if let SmartCopyCell::Present(text) = cells[0]
                        && text.contains('\\')
                    {
                        self.contains_sql_backslash = true;
                    }
                    write_ansi_sql_value(&mut self.writer, cells[0])?;
                } else {
                    self.writer.push('(')?;
                    for (idx, cell) in cells.iter().enumerate() {
                        if idx > 0 {
                            self.writer.push_str(", ")?;
                        }
                        if let SmartCopyCell::Present(text) = cell
                            && text.contains('\\')
                        {
                            self.contains_sql_backslash = true;
                        }
                        write_ansi_sql_value(&mut self.writer, *cell)?;
                    }
                    self.writer.push(')')?;
                }
            }
            SmartCopyFormat::Markdown => {
                self.writer.push_str("\n|")?;
                for cell in cells {
                    self.writer.push(' ')?;
                    if let SmartCopyCell::Present(text) = cell {
                        write_markdown_escaped(&mut self.writer, text)?;
                    }
                    self.writer.push_str(" |")?;
                }
            }
        }
        self.rows_written = self.rows_written.saturating_add(1);
        Ok(())
    }

    pub fn contains_sql_backslash(&self) -> bool {
        self.contains_sql_backslash
    }

    pub fn finish(mut self) -> Result<String, SmartCopyError> {
        match self.format {
            SmartCopyFormat::Tsv | SmartCopyFormat::Csv | SmartCopyFormat::Markdown => {}
            SmartCopyFormat::Json => {
                if self.rows_written > 0 {
                    self.writer.push('\n')?;
                }
                self.writer.push(']')?;
            }
            SmartCopyFormat::SqlIn => {
                self.writer.push(')')?;
            }
        }
        Ok(self.writer.into_string())
    }
}

fn write_delimited_field(
    writer: &mut BoundedCopyWriter,
    text: &str,
    delimiter: char,
) -> Result<(), SmartCopyError> {
    let needs_quotes = text
        .chars()
        .any(|ch| ch == delimiter || ch == '"' || ch == '\n' || ch == '\r');
    if !needs_quotes {
        return writer.push_str(text);
    }
    writer.push('"')?;
    for ch in text.chars() {
        if ch == '"' {
            writer.push_str("\"\"")?;
        } else {
            writer.push(ch)?;
        }
    }
    writer.push('"')
}

/// Exact UTF-8 byte length produced by [`write_json_string`] (including surrounding quotes),
/// used to preflight large/escapable headers before cloning metadata.
pub(crate) fn json_string_escaped_len(text: &str) -> usize {
    let mut len = 2usize; // opening + closing quotes
    for &b in text.as_bytes() {
        let step = match b {
            b'"' | b'\\' | 0x08 | 0x0C | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1F => 6,
            _ => 1,
        };
        len = len.saturating_add(step);
    }
    len
}

/// Exact UTF-8 byte length produced by [`write_markdown_escaped`], used to preflight
/// large/escapable headers before cloning metadata.
pub(crate) fn markdown_escaped_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut len = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' | b'|' => {
                len = len.saturating_add(2);
                i += 1;
            }
            b'\r' => {
                len = len.saturating_add(4); // "<br>"
                i += if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
            }
            b'\n' => {
                len = len.saturating_add(4); // "<br>"
                i += 1;
            }
            _ => {
                len = len.saturating_add(1);
                i += 1;
            }
        }
    }
    len
}

fn write_json_string(writer: &mut BoundedCopyWriter, text: &str) -> Result<(), SmartCopyError> {
    writer.push('"')?;
    let bytes = text.as_bytes();
    let mut plain_start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        let escaped: Option<&str> = match b {
            b'"' => Some("\\\""),
            b'\\' => Some("\\\\"),
            0x08 => Some("\\b"),
            0x0C => Some("\\f"),
            b'\n' => Some("\\n"),
            b'\r' => Some("\\r"),
            b'\t' => Some("\\t"),
            0x00..=0x1F => None,
            _ => continue,
        };
        if plain_start < idx {
            writer.push_str(&text[plain_start..idx])?;
        }
        if let Some(esc) = escaped {
            writer.push_str(esc)?;
        } else {
            let mut hex = [b'\\', b'u', b'0', b'0', 0, 0];
            const HEX: &[u8; 16] = b"0123456789abcdef";
            hex[4] = HEX[(b >> 4) as usize];
            hex[5] = HEX[(b & 0x0F) as usize];
            // SAFETY: all 6 bytes are ASCII.
            let esc = std::str::from_utf8(&hex).expect("ascii hex escape");
            writer.push_str(esc)?;
        }
        plain_start = idx + 1;
    }
    if plain_start < bytes.len() {
        writer.push_str(&text[plain_start..])?;
    }
    writer.push('"')
}

/// ANSI SQL string literal / `NULL` serialization (zero type inference).
///
/// - `Absent` -> `NULL`
/// - `Present("")` -> `''`
/// - `Present("NULL")` -> `'NULL'`
/// - `Present("007")` -> `'007'`
fn write_ansi_sql_value(
    writer: &mut BoundedCopyWriter,
    cell: SmartCopyCell<'_>,
) -> Result<(), SmartCopyError> {
    match cell {
        SmartCopyCell::Absent => writer.push_str("NULL"),
        SmartCopyCell::Present(text) => {
            writer.push('\'')?;
            let mut start = 0usize;
            for (idx, ch) in text.char_indices() {
                if ch == '\'' {
                    if start < idx {
                        writer.push_str(&text[start..idx])?;
                    }
                    writer.push_str("''")?;
                    start = idx + 1;
                }
            }
            if start < text.len() {
                writer.push_str(&text[start..])?;
            }
            writer.push('\'')
        }
    }
}

/// Markdown pipe-table cell escaping: escapes `\` and `|`, converts CR/LF/CRLF to `<br>`.
fn write_markdown_escaped(
    writer: &mut BoundedCopyWriter,
    text: &str,
) -> Result<(), SmartCopyError> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut plain_start = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if plain_start < i {
                    writer.push_str(&text[plain_start..i])?;
                }
                writer.push_str("\\\\")?;
                i += 1;
                plain_start = i;
            }
            b'|' => {
                if plain_start < i {
                    writer.push_str(&text[plain_start..i])?;
                }
                writer.push_str("\\|")?;
                i += 1;
                plain_start = i;
            }
            b'\r' => {
                if plain_start < i {
                    writer.push_str(&text[plain_start..i])?;
                }
                writer.push_str("<br>")?;
                i += if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                plain_start = i;
            }
            b'\n' => {
                if plain_start < i {
                    writer.push_str(&text[plain_start..i])?;
                }
                writer.push_str("<br>")?;
                i += 1;
                plain_start = i;
            }
            _ => {
                i += 1;
            }
        }
    }
    if plain_start < bytes.len() {
        writer.push_str(&text[plain_start..])?;
    }
    Ok(())
}

/// Backing row stream captured by [`SmartCopyPlan`] so serialization can execute off the UI thread.
pub enum SmartCopyRowSource {
    Buffered {
        rows: Vec<Arc<Row>>,
        start_display_row: u64,
        data_start: u64,
    },
    FilteredBuffered {
        rows: Vec<Arc<FilterMatch>>,
        start_ordinal: u64,
    },
    SessionIndexed {
        session: Arc<Session>,
        index: StructuralIndex,
        data_start: u64,
    },
    FilteredIndexed {
        session: Arc<Session>,
        filter_index: FilterIndex,
    },
    LiveWatchStatic {
        reader: LiveWatchReader,
        data_start: u64,
    },
    LiveWatchFiltered {
        reader: LiveWatchReader,
    },
}

/// Self-contained, immutable execution plan for copying a display-space rectangular range.
pub struct SmartCopyPlan {
    pub doc_id: Option<DocumentId>,
    pub instance_id: u64,
    pub view_revision: u64,
    pub edit_revision: u64,
    pub header_revision: u64,
    pub format: SmartCopyFormat,
    pub row_range: RangeInclusive<u64>,
    pub source_columns: Vec<usize>,
    pub column_names: Vec<String>,
    pub json_object_keys: Option<Arc<[String]>>,
    pub cell_edits: SharedCellEdits,
    pub limit_bytes: usize,
    pub source: SmartCopyRowSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartCopyOutput {
    pub text: String,
    pub rows_copied: u64,
    pub cols_copied: usize,
    pub format: SmartCopyFormat,
    pub contains_sql_backslash: bool,
}

impl SmartCopyOutput {
    pub fn status_message(&self) -> String {
        let base = if self.rows_copied == 1 && self.cols_copied == 1 {
            format!("Copied cell as {}.", self.format.label())
        } else {
            format!(
                "Copied {}×{} cells as {}.",
                self.rows_copied,
                self.cols_copied,
                self.format.label()
            )
        };
        if self.format == SmartCopyFormat::SqlIn && self.contains_sql_backslash {
            format!(
                "{base} ANSI SQL quoting leaves backslashes literal; enable NO_BACKSLASH_ESCAPES in MySQL/MariaDB."
            )
        } else {
            base
        }
    }
}

impl SmartCopyPlan {
    pub fn row_count(&self) -> u64 {
        self.row_range
            .end()
            .saturating_sub(*self.row_range.start())
            .saturating_add(1)
    }

    pub fn col_count(&self) -> usize {
        self.source_columns.len()
    }

    /// Lower bound on serialized UTF-8 output bytes for a `row_count × col_count` selection in
    /// `format`, used to reject guaranteed cap overflows before allocating per-column metadata.
    pub fn min_serialized_bytes(
        format: SmartCopyFormat,
        row_count: u64,
        col_count: usize,
    ) -> usize {
        let cols = col_count as u64;
        let min_u64 = match format {
            SmartCopyFormat::Tsv | SmartCopyFormat::Csv => row_count
                .saturating_mul(cols.saturating_sub(1))
                .saturating_add(row_count.saturating_sub(1)),
            SmartCopyFormat::Json => {
                2u64.saturating_add(row_count.saturating_mul(cols.saturating_mul(2)))
            }
            SmartCopyFormat::SqlIn => {
                5u64.saturating_add(row_count.saturating_mul(cols.saturating_mul(2)))
            }
            SmartCopyFormat::Markdown => cols
                .saturating_mul(9)
                .saturating_add(row_count.saturating_mul(cols.saturating_mul(3))),
        };
        usize::try_from(min_u64).unwrap_or(usize::MAX)
    }

    /// Returns `true` when the plan reads only from already-buffered rows and both row count and
    /// estimated serialized bytes (selected cells, per-cell structural overhead, and repeated
    /// JSON keys / Markdown headers) stay small enough to run inline without blocking UI input.
    pub fn is_fast_in_memory(&self) -> bool {
        let row_count = self.row_count();
        if row_count > SMART_COPY_SYNC_MAX_ROWS {
            return false;
        }
        let header_overhead = match self.format {
            SmartCopyFormat::Json => self.json_object_keys.as_ref().map_or(0usize, |keys| {
                let per_row: usize = keys.iter().fold(0usize, |acc, k| {
                    acc.saturating_add(k.len().saturating_add(4))
                });
                per_row.saturating_mul(row_count as usize)
            }),
            SmartCopyFormat::Markdown => self.column_names.iter().fold(0usize, |acc, name| {
                acc.saturating_add(name.len().saturating_add(3))
            }),
            SmartCopyFormat::Tsv | SmartCopyFormat::Csv | SmartCopyFormat::SqlIn => 0,
        };
        // Account for per-cell structural/allocation overhead even when fields are empty so
        // wide empty-field selections offload to the background worker instead of the UI thread.
        let cell_overhead = (row_count as usize)
            .saturating_mul(self.source_columns.len())
            .saturating_mul(4);
        let mut total_bytes = header_overhead.saturating_add(cell_overhead);
        if total_bytes > SMART_COPY_SYNC_MAX_BYTES {
            return false;
        }
        match &self.source {
            SmartCopyRowSource::Buffered {
                rows,
                start_display_row,
                data_start,
            } => {
                for (idx, row) in rows.iter().enumerate() {
                    let source_row =
                        data_start.saturating_add(start_display_row.saturating_add(idx as u64));
                    for &col in &self.source_columns {
                        let cell_len = self
                            .cell_edits
                            .get(&(source_row, col))
                            .map(|b| b.len())
                            .or_else(|| row.fields.get(col).map(Vec::len))
                            .unwrap_or(0);
                        total_bytes = total_bytes.saturating_add(cell_len);
                        if total_bytes > SMART_COPY_SYNC_MAX_BYTES {
                            return false;
                        }
                    }
                }
                true
            }
            SmartCopyRowSource::FilteredBuffered { rows, .. } => {
                for matched in rows {
                    for &col in &self.source_columns {
                        let cell_len = self
                            .cell_edits
                            .get(&(matched.row, col))
                            .map(|b| b.len())
                            .or_else(|| matched.fields.get(col).map(Vec::len))
                            .unwrap_or(0);
                        total_bytes = total_bytes.saturating_add(cell_len);
                        if total_bytes > SMART_COPY_SYNC_MAX_BYTES {
                            return false;
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Executes the streaming copy plan, checking `cancel` between every chunk and record,
    /// validating UTF-8 on every selected cell, and enforcing `limit_bytes` after escaping.
    pub fn execute(&self, cancel: &AtomicBool) -> Result<SmartCopyOutput, SmartCopyError> {
        if self.source_columns.is_empty() {
            return Err(SmartCopyError::EmptySelection);
        }
        let mut serializer = SmartCopySerializer::with_col_count(
            self.format,
            self.source_columns.len(),
            &self.column_names,
            self.json_object_keys.clone(),
            self.limit_bytes.clamp(1, MAX_COPY_BYTES),
        )?;

        let start_row = *self.row_range.start();
        let end_row = *self.row_range.end();
        let expected_rows = self.row_count();
        let mut cursor = start_row;
        let mut rows_copied = 0u64;

        let map_visit_err = |err: VisitRowsError<SmartCopyError>| match err {
            VisitRowsError::Cancelled => SmartCopyError::Cancelled,
            VisitRowsError::Visitor(copy_err) => copy_err,
            VisitRowsError::Core(core_err) => SmartCopyError::Io(core_err.to_string()),
        };

        match &self.source {
            SmartCopyRowSource::Buffered {
                rows,
                start_display_row,
                data_start,
            } => {
                while cursor <= end_row {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(SmartCopyError::Cancelled);
                    }
                    let offset = cursor
                        .checked_sub(*start_display_row)
                        .and_then(|d| usize::try_from(d).ok())
                        .ok_or_else(|| {
                            SmartCopyError::RowsUnavailable(
                                "Selected rows are not loaded yet. Wait for indexing to finish."
                                    .into(),
                            )
                        })?;
                    let row = rows.get(offset).ok_or_else(|| {
                        SmartCopyError::RowsUnavailable(
                            "Selected rows are not loaded yet. Wait for indexing to finish.".into(),
                        )
                    })?;
                    let source_row = data_start.saturating_add(cursor);
                    self.emit_row(&mut serializer, cursor, source_row, &row.fields)?;
                    rows_copied += 1;
                    if cursor == u64::MAX {
                        break;
                    }
                    cursor += 1;
                }
            }
            SmartCopyRowSource::FilteredBuffered {
                rows,
                start_ordinal,
            } => {
                while cursor <= end_row {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(SmartCopyError::Cancelled);
                    }
                    let offset = cursor
                        .checked_sub(*start_ordinal)
                        .and_then(|d| usize::try_from(d).ok())
                        .ok_or_else(|| {
                            SmartCopyError::RowsUnavailable(
                                "Selected filtered rows are no longer available.".into(),
                            )
                        })?;
                    let matched = rows.get(offset).ok_or_else(|| {
                        SmartCopyError::RowsUnavailable(
                            "Selected filtered rows are no longer available.".into(),
                        )
                    })?;
                    self.emit_row(&mut serializer, cursor, matched.row, &matched.fields)?;
                    rows_copied += 1;
                    if cursor == u64::MAX {
                        break;
                    }
                    cursor += 1;
                }
            }
            SmartCopyRowSource::SessionIndexed {
                session,
                index,
                data_start,
            } => {
                let source_start = data_start.saturating_add(start_row);
                let visited = session
                    .visit_rows_cancellable(
                        index,
                        source_start,
                        expected_rows,
                        cancel,
                        |source_row, fields| {
                            let disp_row = source_row.saturating_sub(*data_start);
                            self.emit_row(&mut serializer, disp_row, source_row, fields)?;
                            rows_copied += 1;
                            Ok(())
                        },
                    )
                    .map_err(map_visit_err)?;
                if visited < expected_rows {
                    return Err(SmartCopyError::RowsUnavailable(
                        "Selected rows could not be read from the source file.".into(),
                    ));
                }
            }
            SmartCopyRowSource::FilteredIndexed {
                session,
                filter_index,
            } => {
                let visited = session
                    .visit_filtered_rows_cancellable(
                        filter_index,
                        start_row,
                        expected_rows,
                        cancel,
                        |match_ordinal, source_row, fields| {
                            self.emit_row(&mut serializer, match_ordinal, source_row, fields)?;
                            rows_copied += 1;
                            Ok(())
                        },
                    )
                    .map_err(map_visit_err)?;
                if visited < expected_rows {
                    return Err(SmartCopyError::RowsUnavailable(
                        "Selected filtered rows could not be read from the filter index.".into(),
                    ));
                }
            }
            SmartCopyRowSource::LiveWatchStatic { reader, data_start } => {
                let source_start = data_start.saturating_add(start_row);
                let visited = reader
                    .visit_rows_cancellable(
                        source_start,
                        expected_rows,
                        cancel,
                        |source_row, fields| {
                            let disp_row = source_row.saturating_sub(*data_start);
                            self.emit_row(&mut serializer, disp_row, source_row, fields)?;
                            rows_copied += 1;
                            Ok(())
                        },
                    )
                    .map_err(map_visit_err)?;
                if visited < expected_rows {
                    return Err(SmartCopyError::RowsUnavailable(
                        "Selected rows could not be read from the watched file.".into(),
                    ));
                }
            }
            SmartCopyRowSource::LiveWatchFiltered { reader } => {
                let visited = reader
                    .visit_filtered_rows_cancellable(
                        start_row,
                        expected_rows,
                        cancel,
                        |match_ordinal, source_row, fields| {
                            self.emit_row(&mut serializer, match_ordinal, source_row, fields)?;
                            rows_copied += 1;
                            Ok(())
                        },
                    )
                    .map_err(map_visit_err)?;
                if visited < expected_rows {
                    return Err(SmartCopyError::RowsUnavailable(
                        "Selected filtered rows could not be read from the watched file.".into(),
                    ));
                }
            }
        }

        let contains_sql_backslash = serializer.contains_sql_backslash();
        let text = serializer.finish()?;
        Ok(SmartCopyOutput {
            text,
            rows_copied,
            cols_copied: self.source_columns.len(),
            format: self.format,
            contains_sql_backslash,
        })
    }

    fn emit_row<F: AsRef<[u8]>>(
        &self,
        serializer: &mut SmartCopySerializer,
        display_row: u64,
        source_row: u64,
        source_fields: &[F],
    ) -> Result<(), SmartCopyError> {
        let mut cells = Vec::with_capacity(self.source_columns.len());
        for (shown_idx, &source_col) in self.source_columns.iter().enumerate() {
            let edited = self
                .cell_edits
                .get(&(source_row, source_col))
                .map(|bytes| bytes.as_slice());
            let raw_opt = edited.or_else(|| source_fields.get(source_col).map(AsRef::as_ref));
            match raw_opt {
                None => cells.push(SmartCopyCell::Absent),
                Some(raw) => {
                    let valid =
                        std::str::from_utf8(raw).map_err(|_| SmartCopyError::InvalidUtf8 {
                            display_row,
                            column_name: self
                                .column_names
                                .get(shown_idx)
                                .cloned()
                                .unwrap_or_else(|| format!("Column {}", source_col + 1)),
                        })?;
                    cells.push(SmartCopyCell::Present(valid));
                }
            }
        }
        serializer.push_row(&cells)
    }
}

/// Cancellable background worker handle for executing a [`SmartCopyPlan`] off the UI thread.
pub struct SmartCopyJob {
    generation: u64,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<SmartCopyOutput, SmartCopyError>>>>,
    handle: Option<JoinHandle<()>>,
}

impl SmartCopyJob {
    pub fn spawn(
        generation: u64,
        plan: SmartCopyPlan,
        on_done: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> std::io::Result<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        let cancel_bg = Arc::clone(&cancel);
        let result_bg = Arc::clone(&result);

        let handle = thread::Builder::new()
            .name("quarry-smart-copy".into())
            .spawn(move || {
                let outcome = plan.execute(&cancel_bg);
                if let Ok(mut guard) = result_bg.lock() {
                    *guard = Some(outcome);
                }
                if let Some(wake) = on_done {
                    wake();
                }
            })?;

        Ok(Self {
            generation,
            cancel,
            result,
            handle: Some(handle),
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn try_take(&mut self) -> Option<Result<SmartCopyOutput, SmartCopyError>> {
        self.result.lock().ok().and_then(|mut g| g.take())
    }

    /// Blocks until the background worker finishes (intended for tests).
    pub fn wait(mut self) -> Option<Result<SmartCopyOutput, SmartCopyError>> {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.result.lock().ok().and_then(|mut g| g.take())
    }
}

impl Drop for SmartCopyJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;
    use quarry_core::{FilterOperator, FilterQuery, HeaderMode, OpenOptions};
    use std::fs;
    use std::time::Duration;

    fn serialize_rows(
        format: SmartCopyFormat,
        headers: &[&str],
        json_keys: Option<&[&str]>,
        rows: &[&[SmartCopyCell<'_>]],
        limit_bytes: usize,
    ) -> Result<String, SmartCopyError> {
        let names = headers.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let keys = json_keys.map(|ks| ks.iter().map(|s| (*s).to_owned()).collect());
        let mut ser = SmartCopySerializer::new(format, &names, keys, limit_bytes)?;
        for row in rows {
            ser.push_row(row)?;
        }
        ser.finish()
    }

    #[test]
    fn csv_and_tsv_preserve_verbatim_strings_and_map_absent_to_empty() {
        let rows = [
            &[
                SmartCopyCell::Present("007"),
                SmartCopyCell::Present("9999999999999999999999999"),
                SmartCopyCell::Present("a,b\"c\td"),
                SmartCopyCell::Absent,
            ][..],
            &[
                SmartCopyCell::Present(""),
                SmartCopyCell::Present("NULL"),
                SmartCopyCell::Present("line1\nline2"),
                SmartCopyCell::Present("ok"),
            ][..],
        ];
        let headers = ["id", "big", "note", "extra"];

        let csv = serialize_rows(SmartCopyFormat::Csv, &headers, None, &rows, MAX_COPY_BYTES)
            .expect("csv");
        assert_eq!(
            csv,
            "007,9999999999999999999999999,\"a,b\"\"c\td\",\n,NULL,\"line1\nline2\",ok"
        );

        let tsv = serialize_rows(SmartCopyFormat::Tsv, &headers, None, &rows, MAX_COPY_BYTES)
            .expect("tsv");
        assert_eq!(
            tsv,
            "007\t9999999999999999999999999\t\"a,b\"\"c\td\"\t\n\tNULL\t\"line1\nline2\"\tok"
        );
    }

    #[test]
    fn json_preserves_verbatim_strings_distinguishes_absent_empty_null_and_falls_back_to_arrays() {
        let rows = [
            &[
                SmartCopyCell::Present("007"),
                SmartCopyCell::Present(""),
                SmartCopyCell::Present("NULL"),
                SmartCopyCell::Absent,
            ][..],
            &[
                SmartCopyCell::Present("12345678901234567890123456"),
                SmartCopyCell::Present("a\"b\\c\n\t\x01"),
                SmartCopyCell::Present("true"),
                SmartCopyCell::Present("0"),
            ][..],
        ];
        let headers = ["id", "empty", "lit", "missing"];

        let object_json = serialize_rows(
            SmartCopyFormat::Json,
            &headers,
            Some(&headers),
            &rows,
            MAX_COPY_BYTES,
        )
        .expect("json objects");
        assert_eq!(
            object_json,
            "[\n  {\"id\": \"007\", \"empty\": \"\", \"lit\": \"NULL\", \"missing\": null},\n  {\"id\": \"12345678901234567890123456\", \"empty\": \"a\\\"b\\\\c\\n\\t\\u0001\", \"lit\": \"true\", \"missing\": \"0\"}\n]"
        );

        // Duplicate headers or absent headers trigger array fallback.
        assert!(
            resolve_json_object_keys(true, &[Some("x".into()), Some("x".into())]).is_none(),
            "duplicate headers must fall back to JSON arrays"
        );
        assert!(
            resolve_json_object_keys(false, &[Some("Column 1".into())]).is_none(),
            "HeaderMode::NoHeader must fall back to JSON arrays"
        );
        assert!(
            resolve_json_object_keys(true, &[Some("a".into()), Some(String::new())]).is_none(),
            "empty header must fall back to JSON arrays"
        );

        let array_json =
            serialize_rows(SmartCopyFormat::Json, &headers, None, &rows, MAX_COPY_BYTES)
                .expect("json arrays");
        assert_eq!(
            array_json,
            "[\n  [\"007\", \"\", \"NULL\", null],\n  [\"12345678901234567890123456\", \"a\\\"b\\\\c\\n\\t\\u0001\", \"true\", \"0\"]\n]"
        );
    }

    #[test]
    fn ansi_sql_in_handles_single_and_multi_column_absent_empty_null_and_quotes() {
        let single_rows = [
            &[SmartCopyCell::Present("007")][..],
            &[SmartCopyCell::Present("")][..],
            &[SmartCopyCell::Present("NULL")][..],
            &[SmartCopyCell::Absent][..],
            &[SmartCopyCell::Present("O'Brien")][..],
        ];
        let sql_single = serialize_rows(
            SmartCopyFormat::SqlIn,
            &["code"],
            None,
            &single_rows,
            MAX_COPY_BYTES,
        )
        .expect("sql single");
        assert_eq!(sql_single, "IN ('007', '', 'NULL', NULL, 'O''Brien')");

        let multi_rows = [
            &[SmartCopyCell::Present("007"), SmartCopyCell::Present("Ada")][..],
            &[SmartCopyCell::Present("NULL"), SmartCopyCell::Absent][..],
            &[SmartCopyCell::Present(""), SmartCopyCell::Present("a'b")][..],
        ];
        let sql_multi = serialize_rows(
            SmartCopyFormat::SqlIn,
            &["id", "name"],
            None,
            &multi_rows,
            MAX_COPY_BYTES,
        )
        .expect("sql multi");
        assert_eq!(
            sql_multi,
            "IN (('007', 'Ada'), ('NULL', NULL), ('', 'a''b'))"
        );
    }

    #[test]
    fn markdown_escapes_pipes_backslashes_and_all_newline_forms() {
        let rows = [
            &[
                SmartCopyCell::Present("007"),
                SmartCopyCell::Present("a|b\\c\r\nd\ne\rf"),
                SmartCopyCell::Absent,
            ][..],
            &[
                SmartCopyCell::Present("NULL"),
                SmartCopyCell::Present(""),
                SmartCopyCell::Present("\\|"),
            ][..],
        ];
        let md = serialize_rows(
            SmartCopyFormat::Markdown,
            &["id", "a|b\\h", "opt"],
            None,
            &rows,
            MAX_COPY_BYTES,
        )
        .expect("markdown");
        assert_eq!(
            md,
            "| id | a\\|b\\\\h | opt |\n| --- | --- | --- |\n| 007 | a\\|b\\\\c<br>d<br>e<br>f |  |\n| NULL |  | \\\\\\| |"
        );
    }

    #[test]
    fn post_escape_cap_rejects_when_escaping_pushes_output_over_limit() {
        // Raw input is 10 bytes (`||||||||||`), well below a 24-byte cap,
        // but Markdown escaping expands each `|` to `\|` plus table chrome (> 24 bytes).
        let err = serialize_rows(
            SmartCopyFormat::Markdown,
            &["h"],
            None,
            &[&[SmartCopyCell::Present("||||||||||")][..]],
            24,
        )
        .expect_err("must reject when escaped bytes exceed limit");
        assert_eq!(err, SmartCopyError::ExceedsLimit { limit_bytes: 24 });

        // JSON control-character escaping expands `\x01` (1 byte) -> `\u0001` (6 bytes).
        let err = serialize_rows(
            SmartCopyFormat::Json,
            &["h"],
            None,
            &[&[SmartCopyCell::Present("\x01\x02\x03\x04\x05")][..]],
            30,
        )
        .expect_err("must reject JSON control-escape overflow");
        assert_eq!(err, SmartCopyError::ExceedsLimit { limit_bytes: 30 });
    }

    #[test]
    fn filtered_background_smart_copy_streams_display_order_shown_columns_and_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("smart_copy_filtered.csv");
        let mut content = String::from("id,secret,tag,val\n");
        for i in 1..=150 {
            let tag = if i % 2 == 0 { "KEEP" } else { "DROP" };
            content.push_str(&format!("{i:04},hidden_{i},{tag},v{i}\n"));
        }
        fs::write(&path, content).unwrap();

        let mut doc = Document::open(
            &path,
            OpenOptions {
                header_mode: HeaderMode::FirstRow,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !doc.progress.done {
            doc.poll().unwrap();
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }

        // Hide column 1 (`secret`) and reorder shown columns to `[val(3), id(0), tag(2)]`.
        doc.set_column_shown(1, false).unwrap();
        doc.move_column(3, 0).unwrap();
        assert_eq!(doc.columns.visible, vec![3, 0, 2]);

        // Edit row 4 (`id=0004`, filtered ordinal 1) col 3 (`val`) -> `"edited_4"`.
        doc.begin_cell_edit(4, 3, b"v4".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "edited_4".into();
        doc.commit_edits();

        // Filter to `tag == KEEP` (75 matching rows, exceeding the 40-row viewport buffer).
        doc.start_filter(FilterQuery::single(
            2,
            FilterOperator::Equals,
            b"KEEP".to_vec(),
        ))
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while doc.filter_job.is_some() || doc.filter_rows_loading() {
            doc.poll_filter().unwrap();
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(doc.available_filter_rows(), 75);

        // Select filtered display rows 0..=74 across shown columns 0..=1 (`val`, `id` — skipping hidden `secret`).
        doc.set_cell_range(DisplayCellCoord::new(0, 0), DisplayCellCoord::new(74, 1));
        assert!(doc.active_cell_range().is_some());

        let plan = doc
            .prepare_smart_copy(SmartCopyFormat::Json, MAX_COPY_BYTES)
            .expect("prepare filtered smart copy");
        assert!(
            matches!(plan.source, SmartCopyRowSource::FilteredIndexed { .. }),
            "75-row filtered range must stream through FilterIndex"
        );
        let job = SmartCopyJob::spawn(1, plan, None).expect("spawn smart copy job");
        let output = job
            .wait()
            .expect("job finished")
            .expect("smart copy succeeded");
        assert_eq!(output.rows_copied, 75);
        assert_eq!(output.cols_copied, 2);
        assert!(
            !output.text.contains("hidden_"),
            "Smart Copy must never include hidden columns"
        );
        assert!(
            output
                .text
                .contains("{\"val\": \"edited_4\", \"id\": \"0004\"}"),
            "Smart Copy must reflect display column order, sparse edits, and verbatim leading zeros: {}",
            &output.text[..output.text.len().min(300)]
        );
        assert!(
            output
                .text
                .contains("{\"val\": \"v150\", \"id\": \"0150\"}"),
            "Smart Copy must stream through FilterIndex past viewport buffer to final filtered row"
        );

        // Column-view change or filter clear must cleanly invalidate the display-space range.
        doc.set_column_shown(1, true).unwrap();
        assert!(
            doc.active_cell_range().is_none(),
            "column view change must clear display-space range"
        );

        doc.set_cell_range(DisplayCellCoord::new(0, 0), DisplayCellCoord::new(2, 1));
        assert!(doc.active_cell_range().is_some());
        doc.clear_filter().unwrap();
        assert!(
            doc.active_cell_range().is_none(),
            "clearing filter must clear display-space range"
        );
    }

    #[test]
    fn invalid_utf8_refuses_smart_copy_without_lossy_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad_utf8.csv");
        fs::write(&path, b"a,b\nok,\xffbad\n").unwrap();

        let mut doc = Document::open(
            &path,
            OpenOptions {
                header_mode: HeaderMode::FirstRow,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !doc.progress.done {
            doc.poll().unwrap();
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }

        doc.set_cell_range(DisplayCellCoord::new(0, 0), DisplayCellCoord::new(0, 1));
        let plan = doc
            .prepare_smart_copy(SmartCopyFormat::Csv, MAX_COPY_BYTES)
            .expect("plan builds");
        let cancel = AtomicBool::new(false);
        let err = plan
            .execute(&cancel)
            .expect_err("invalid UTF-8 must refuse copy");
        assert!(matches!(
            err,
            SmartCopyError::InvalidUtf8 { display_row: 0, .. }
        ));
    }

    #[test]
    fn is_fast_in_memory_accounts_for_repeated_json_key_overhead() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide_header.csv");
        let long_header = "h".repeat(2048);
        let mut csv = format!("{long_header}\n");
        for _ in 0..64 {
            csv.push_str("x\n");
        }
        fs::write(&path, csv).unwrap();

        let mut doc = Document::open(
            &path,
            OpenOptions {
                header_mode: HeaderMode::FirstRow,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !doc.progress.done {
            doc.poll().unwrap();
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }

        doc.set_cell_range(DisplayCellCoord::new(0, 0), DisplayCellCoord::new(63, 0));
        let json_plan = doc
            .prepare_smart_copy(SmartCopyFormat::Json, MAX_COPY_BYTES)
            .expect("json plan builds");
        assert!(
            !json_plan.is_fast_in_memory(),
            "64 rows × 2 KiB repeated JSON key (> 128 KiB) must offload to worker"
        );
        let tsv_plan = doc
            .prepare_smart_copy(SmartCopyFormat::Tsv, MAX_COPY_BYTES)
            .expect("tsv plan builds");
        assert!(
            tsv_plan.is_fast_in_memory(),
            "small 64-byte TSV payload without repeated keys stays fast inline"
        );
    }

    #[test]
    fn wide_empty_selection_offloads_to_worker_and_width_cap_rejects_before_allocation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide_empty.csv");
        // 20,000 empty columns in a single row: raw cell bytes = 0, but per-cell overhead
        // (20,000 × 4 = 80,000 > 64 KiB) must offload to the background worker.
        let mut line = String::with_capacity(20_005);
        for i in 0..20_000 {
            if i > 0 {
                line.push(',');
            }
        }
        line.push('\n');
        fs::write(&path, &line).unwrap();

        let doc = Document::open(
            &path,
            OpenOptions {
                delimiter: Some(b','),
                header_mode: HeaderMode::NoHeader,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let mut doc = doc;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !doc.progress.done {
            doc.poll().unwrap();
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }

        doc.set_cell_range(
            DisplayCellCoord::new(0, 0),
            DisplayCellCoord::new(0, 19_999),
        );
        let plan = doc
            .prepare_smart_copy(SmartCopyFormat::Csv, MAX_COPY_BYTES)
            .expect("20k empty columns within 64 MiB limit prepares plan");
        assert!(
            !plan.is_fast_in_memory(),
            "wide empty-cell selection must not run synchronously on the UI thread"
        );

        // Guaranteed byte-cap overflow (10-byte cap for 20k columns) rejects before plan creation.
        let err = doc
            .prepare_smart_copy(SmartCopyFormat::Csv, 10)
            .err()
            .expect("guaranteed limit overflow must be rejected upfront");
        assert!(matches!(
            err,
            SmartCopyError::ExceedsLimit { limit_bytes: 10 }
        ));

        // Width > MAX_TRANSFORMATION_COLUMNS is rejected upfront before allocating column metadata.
        let min_too_wide = SmartCopyPlan::min_serialized_bytes(SmartCopyFormat::Csv, 1, 70_000);
        assert!(min_too_wide >= 69_999);
    }

    #[test]
    fn escaped_header_preflight_rejects_before_cloning_and_sql_in_flags_backslashes() {
        let dir = tempfile::tempdir().unwrap();
        // 900 quotes in a header: raw is 900 bytes (< 1024), but JSON-escaped is > 1800 bytes.
        let quotes_header = "\"".repeat(900);
        let pipes_header = "|".repeat(600);
        let csv = format!(
            "\"{}\",\"{}\"\n\"\\\\') OR 1=1 -- \",ok\n",
            quotes_header.replace('"', "\"\""),
            pipes_header
        );
        let path = dir.path().join("escapable_header.csv");
        fs::write(&path, csv).unwrap();

        let mut doc = Document::open(
            &path,
            OpenOptions {
                delimiter: Some(b','),
                header_mode: HeaderMode::FirstRow,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !doc.progress.done {
            doc.poll().unwrap();
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }

        // JSON preflight must reject before allocating/cloning keys when escaped header > limit.
        doc.set_cell_range(DisplayCellCoord::new(0, 0), DisplayCellCoord::new(0, 0));
        let json_err = doc
            .prepare_smart_copy(SmartCopyFormat::Json, 1024)
            .err()
            .expect("900-quote JSON header must fail preflight under 1024-byte cap");
        assert!(matches!(
            json_err,
            SmartCopyError::ExceedsLimit { limit_bytes: 1024 }
        ));

        // Markdown preflight must reject before allocating/cloning header names when escaped > limit.
        doc.set_cell_range(DisplayCellCoord::new(0, 1), DisplayCellCoord::new(0, 1));
        let md_err = doc
            .prepare_smart_copy(SmartCopyFormat::Markdown, 1024)
            .err()
            .expect("600-pipe Markdown header must fail preflight under 1024-byte cap");
        assert!(matches!(
            md_err,
            SmartCopyError::ExceedsLimit { limit_bytes: 1024 }
        ));

        // SQL IN keeps ANSI SQL quoting and surfaces a backslash warning in status_message().
        doc.set_cell_range(DisplayCellCoord::new(0, 0), DisplayCellCoord::new(0, 0));
        let sql_plan = doc
            .prepare_smart_copy(SmartCopyFormat::SqlIn, MAX_COPY_BYTES)
            .expect("SQL IN ignores huge headers without cloning them");
        assert!(
            sql_plan.column_names.is_empty(),
            "non-header formats must not clone headers"
        );
        let sql_out = sql_plan
            .execute(&AtomicBool::new(false))
            .expect("SQL IN executes");
        assert!(sql_out.contains_sql_backslash);
        assert!(
            sql_out.status_message().contains("NO_BACKSLASH_ESCAPES"),
            "SQL IN with backslashes must warn about MySQL NO_BACKSLASH_ESCAPES: {}",
            sql_out.status_message()
        );

        doc.set_cell_range(DisplayCellCoord::new(0, 1), DisplayCellCoord::new(0, 1));
        let clean_sql_out = doc
            .prepare_smart_copy(SmartCopyFormat::SqlIn, MAX_COPY_BYTES)
            .unwrap()
            .execute(&AtomicBool::new(false))
            .unwrap();
        assert!(!clean_sql_out.contains_sql_backslash);
        assert!(
            !clean_sql_out
                .status_message()
                .contains("NO_BACKSLASH_ESCAPES"),
            "SQL IN without backslashes should keep normal status message"
        );
    }
}
