use super::keys::Keys;
use super::parallel::Queue;
use super::writer::Encoder;
use super::{MAX_PREVIEW_BYTES, MAX_PREVIEW_ROWS, Mapping, Shape};
use crate::destination::{Directory, PreparedDestination};
use crate::export::ExportTarget;
use crate::{
    FilterEdits, FilterExportOutcome, FilterIndex, Session, SourceGuard, StructuralIndex,
    VisitRowsError, pool::resolve_worker_count, storage::output_parent,
};
use std::borrow::Cow;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(super) const PREVIEW_LIMIT: &str =
    "Preview exceeds 256 KiB. Try fewer rows or check the file without a preview.";
pub(super) const CANCELLED: &str = "JSON conversion cancelled.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub rows: u64,
    pub bytes: u64,
}

/// A complete valid preview plus byte ranges for finding a source column
/// from its rendered output. Values of embedded JSON are one source cell.
#[derive(Debug, Default)]
pub struct Sample {
    pub text: String,
    pub links: Vec<SourceLink>,
    /// Extrapolated from complete sample records, never used to approve a write.
    pub estimated_bytes: u64,
}

#[derive(Debug)]
pub struct SourceLink {
    pub column: usize,
    pub range: std::ops::Range<usize>,
}

#[derive(Clone, Default)]
pub struct Control {
    pub(super) cancel: Arc<AtomicBool>,
    rows: Arc<AtomicU64>,
    bytes: Arc<AtomicU64>,
}

impl Control {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    pub fn progress(&self) -> Report {
        Report {
            rows: self.rows.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
        }
    }
    pub(super) fn check(&self) -> Result<(), String> {
        if self.is_cancelled() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
}

/// A fixed scope in a complete indexed document. start and count refer to
/// view rows, while pending edits are always keyed by physical source row.
#[derive(Clone)]
pub struct Source {
    session: Arc<Session>,
    index: Arc<StructuralIndex>,
    filter: Option<Arc<FilterIndex>>,
    width: usize,
    start: u64,
    count: u64,
    edits: FilterEdits,
    original: Option<(PathBuf, SourceGuard)>,
    threads: Option<usize>,
    scratch: Option<PathBuf>,
}

impl Source {
    pub fn new(
        session: Arc<Session>,
        index: Arc<StructuralIndex>,
        width: usize,
    ) -> Result<Self, String> {
        if !index.is_complete() {
            return Err("Finish indexing before converting to JSON.".into());
        }
        if width < index.maximum_width() || width > crate::MAX_TRANSFORMATION_COLUMNS {
            return Err("Input width is outside the JSON export limits.".into());
        }
        let count = index
            .indexed_rows()
            .saturating_sub(session.data_start_row());
        Ok(Self {
            session,
            index,
            filter: None,
            width,
            start: 0,
            count,
            edits: Arc::default(),
            original: None,
            threads: None,
            scratch: None,
        })
    }

    pub fn with_edits(mut self, edits: FilterEdits) -> Self {
        self.edits = edits;
        self
    }
    pub fn with_original(mut self, original: Option<(PathBuf, SourceGuard)>) -> Self {
        self.original = original;
        self
    }
    pub fn with_threads(mut self, threads: Option<usize>) -> Self {
        self.threads = threads;
        self
    }
    pub fn with_scratch(mut self, scratch: Option<PathBuf>) -> Self {
        self.scratch = scratch;
        self
    }
    pub fn filtered(mut self, filter: Arc<FilterIndex>) -> Result<Self, String> {
        if !filter.is_complete() {
            return Err("Wait for filtering to finish.".into());
        }
        self.start = 0;
        self.count = filter.matches_found();
        self.filter = Some(filter);
        Ok(self)
    }
    pub fn range(mut self, start: u64, count: u64) -> Result<Self, String> {
        if start > self.count || count > self.count - start {
            return Err("The selected rows are outside the current view.".into());
        }
        self.start += start;
        self.count = count;
        Ok(self)
    }

    pub fn row_count(&self) -> u64 {
        self.count
    }
    pub fn width(&self) -> usize {
        self.width
    }

    pub(super) fn verify(&self) -> Result<(), String> {
        self.session
            .ensure_source_unchanged()
            .map_err(|e| e.to_string())?;
        self.session
            .ensure_compressed_source_unchanged()
            .map_err(|e| e.to_string())?;
        if let Some((path, guard)) = &self.original
            && !guard.matches_path(path).map_err(|e| e.to_string())?
        {
            return Err("Original file changed. Reopen it before exporting.".into());
        }
        Ok(())
    }

    pub(super) fn cell<'a>(
        &'a self,
        row: u64,
        fields: &'a [Cow<'_, [u8]>],
        column: usize,
    ) -> Option<&'a [u8]> {
        if !self.edits.is_empty()
            && let Some(edit) = self.edits.get(&(row, column))
        {
            return Some(edit.as_slice());
        }
        fields.get(column).map(|value| value.as_ref())
    }

    pub(super) fn visit<E: From<String>>(
        &self,
        control: &Control,
        mut row: impl FnMut(u64, &[Cow<'_, [u8]>]) -> Result<(), E>,
    ) -> Result<(), E> {
        self.verify()?;
        let visited = if let Some(filter) = &self.filter {
            self.session.visit_filtered_rows_cancellable(
                filter,
                self.start,
                self.count,
                &control.cancel,
                |_, physical, fields| row(physical, fields),
            )
        } else {
            self.session.visit_rows_cancellable(
                &self.index,
                self.session.data_start_row() + self.start,
                self.count,
                &control.cancel,
                row,
            )
        }
        .map_err(|error| match error {
            VisitRowsError::Cancelled => CANCELLED.to_owned().into(),
            VisitRowsError::Core(error) => error.to_string().into(),
            VisitRowsError::Visitor(error) => error,
        })?;
        if visited != self.count {
            return Err(format!(
                "Expected {} rows but read {visited}. Reopen the source and retry.",
                self.count
            )
            .into());
        }
        self.verify().map_err(Into::into)
    }

    /// Preview only complete records. The result is valid output, never truncated in a string.
    pub fn preview(
        &self,
        mapping: &Mapping,
        rows: u64,
        control: &Control,
    ) -> Result<String, String> {
        Ok(self.sample(mapping, rows, control)?.text)
    }

    pub fn sample(
        &self,
        mapping: &Mapping,
        rows: u64,
        control: &Control,
    ) -> Result<Sample, String> {
        control.check()?;
        if !(1..=MAX_PREVIEW_ROWS).contains(&rows) {
            return Err(format!("Preview between 1 and {MAX_PREVIEW_ROWS} rows."));
        }
        let mut sample = self.clone();
        sample.count = sample.count.min(rows);
        sample.threads = Some(1);
        let mut out = Sample::default();
        let mut encoder = Encoder::compile(mapping, self.width)?;
        encoder.record_limit = MAX_PREVIEW_BYTES;
        // Extrapolate only per-row bytes. For a nonempty document each row
        // after the first also contributes one comma.
        let fixed =
            (encoder.start().len() + encoder.end(sample.count).len()).saturating_sub(1) as u64;
        let report = sample.encode(encoder, control, Some(&mut out.links), |part| {
            if out.text.len() + part.len() > MAX_PREVIEW_BYTES {
                return Err(PREVIEW_LIMIT.into());
            }
            out.text.push_str(part);
            Ok(())
        })?;
        out.estimated_bytes = if sample.count == self.count {
            report.bytes
        } else {
            let variable = u128::from(report.bytes - fixed) * u128::from(self.count);
            let total = variable / u128::from(sample.count) + u128::from(fixed);
            u64::try_from(total).unwrap_or(u64::MAX)
        };
        Ok(out)
    }

    /// Full dry run, including exact byte count, type checks and ID uniqueness.
    pub fn check(&self, mapping: &Mapping, control: &Control) -> Result<Report, String> {
        self.run(mapping, control, |_| Ok(()))
    }

    /// Check the entire scope with bounded examples for invalid cells. A bad
    /// schema, unreadable input or duplicate ID is a structural error and
    /// stops the scan. A dry run never publishes data or exposes cell values.
    pub fn review(&self, mapping: &Mapping, control: &Control) -> Result<super::Review, String> {
        control.check()?;
        let mut encoder = Encoder::compile(mapping, self.width)?;
        let collector = Arc::new(super::review::Collector::new(self.width));
        encoder.review = Some(collector.clone());
        let report = self.encode(encoder, control, None, |_| Ok(()))?;
        Ok(collector.finish(report))
    }

    /// Stream to a pipe. No human-readable diagnostics go to this writer.
    /// A keyed map is checked before writing so duplicate IDs cannot escape.
    pub fn write_to(
        &self,
        mapping: &Mapping,
        mut writer: impl Write,
        control: &Control,
    ) -> Result<Report, String> {
        if mapping.shape == Shape::Map {
            self.check(mapping, control)?;
        }
        let report = self.run(mapping, control, |part| {
            writer.write_all(part.as_bytes()).map_err(|e| e.to_string())
        })?;
        writer.flush().map_err(|e| e.to_string())?;
        Ok(report)
    }

    /// Write through Quarry's no-clobber staging, source checks and atomic publication.
    /// A size from a dry run is optional. Disk and write errors still prevent publication.
    pub fn export(
        &self,
        mapping: &Mapping,
        path: &Path,
        checked_bytes: Option<u64>,
        control: &Control,
    ) -> Result<Report, String> {
        self.stage(mapping, path, checked_bytes, control)?.publish()
    }

    /// Retain private staged bytes until the desktop rechecks document identity
    /// and the current revision on its UI thread. Dropping this aborts the write.
    pub fn stage(
        &self,
        mapping: &Mapping,
        path: &Path,
        checked_bytes: Option<u64>,
        control: &Control,
    ) -> Result<Staged, String> {
        control.check()?;
        self.verify()?;
        let prepared = PreparedDestination::new(path.to_owned()).map_err(|e| e.to_string())?;
        let mut guards = vec![(
            self.session.path().to_owned(),
            self.session.source_stamp.clone(),
        )];
        let mut private = self.session.is_compressed();
        if let Some((original, guard)) = &self.original
            && original != self.session.path()
        {
            private = true;
            guards.push((original.clone(), guard.stamp.clone()));
        }
        if private {
            let directory =
                Directory::open(output_parent(self.session.path())).map_err(|e| e.to_string())?;
            prepared
                .ensure_outside_directory(&directory)
                .map_err(|e| e.to_string())?;
        }
        let volume = prepared.storage_handle();
        // A complete dry run supplies an exact preflight. Without it check
        // space in bounded increments on the pinned volume as output grows.
        const RECHECK: u64 = 32 * 1024 * 1024;
        let capacity = |required| {
            volume
                .storage_space()
                .and_then(|space| space.require(required))
                .map(|space| space.available_bytes.min(RECHECK))
                .map_err(|e| e.to_string())
        };
        let mut available = capacity(checked_bytes.unwrap_or(0))?;
        let mut target =
            ExportTarget::new_combined_at(guards, prepared).map_err(|e| e.to_string())?;
        if let Some(compressed) = self.session.compressed_source_guard() {
            target.guard_compressed_source(compressed);
        }
        let report = self.run(mapping, control, |part| {
            let bytes = part.len() as u64;
            if bytes > available {
                available = capacity(bytes)?.max(bytes);
            }
            available -= bytes;
            target
                .write_raw_all(part.as_bytes())
                .map_err(|e| e.to_string())
        })?;
        control.check()?;
        if checked_bytes.is_some_and(|n| n != report.bytes) {
            return Err("Output size changed. Check the current mapping and try again.".into());
        }
        Ok(Staged {
            target,
            report,
            control: control.clone(),
        })
    }

    /// Buffer a bounded result for the clipboard. A failed or cancelled
    /// conversion never touches the platform clipboard.
    pub fn clipboard(
        &self,
        mapping: &Mapping,
        limit: usize,
        control: &Control,
    ) -> Result<String, String> {
        let mut text = String::new();
        self.run(mapping, control, |part| {
            if text.len().saturating_add(part.len()) > limit {
                return Err(
                    "JSON exceeds the clipboard limit. Export it to a file instead.".into(),
                );
            }
            text.push_str(part);
            Ok(())
        })?;
        Ok(text)
    }

    fn run(
        &self,
        mapping: &Mapping,
        control: &Control,
        write: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<Report, String> {
        control.check()?;
        self.encode(Encoder::compile(mapping, self.width)?, control, None, write)
    }

    fn encode(
        &self,
        encoder: Encoder,
        control: &Control,
        mut links: Option<&mut Vec<SourceLink>>,
        mut write: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<Report, String> {
        let encoder = Arc::new(encoder);
        let mapping = &encoder.mapping;
        let workers = resolve_worker_count(self.threads).map_err(|e| e.to_string())?;
        let mut keys = (mapping.shape == Shape::Map).then(|| Keys::new(self.scratch.clone()));
        let mut queue = (keys.is_none() && workers > 1 && self.count >= 4096)
            .then(|| Queue::new(encoder.clone(), control, workers))
            .transpose()?;
        let mut report = Report::default();
        let mut emit = |part: &str, rows: u64| -> Result<(), String> {
            control.check()?;
            write(part)?;
            report.bytes = report
                .bytes
                .checked_add(part.len() as u64)
                .ok_or("JSON output is too large.")?;
            report.rows += rows;
            control.rows.store(report.rows, Ordering::Relaxed);
            control.bytes.store(report.bytes, Ordering::Relaxed);
            Ok(())
        };
        self.verify()?;
        emit(encoder.start(), 0)?;
        let mut ordinal = 0u64;
        let mut offset = encoder.start().len();
        let mut line = String::new();
        self.visit::<String>(control, |physical, fields| {
            let row = physical.saturating_sub(self.session.data_start_row()) + 1;
            let get_column = |column: usize| self.cell(physical, fields, column);
            let get = |i: usize| get_column(encoder.mapping.fields[i].column);
            if let Some(queue) = &mut queue {
                queue.push(ordinal, row, get, &mut emit)?;
            } else {
                let id = if let Some(keys) = &mut keys {
                    let column = mapping.key_column.expect("validated ID column");
                    let id = get_column(column)
                        .and_then(|v| std::str::from_utf8(v).ok())
                        .ok_or_else(|| {
                            format!("Data row {row}, column {} needs a UTF-8 ID.", column + 1)
                        })?;
                    if mapping.null_values.iter().any(|v| v == id) {
                        return Err(format!(
                            "Data row {row}, column {} has a null ID.",
                            column + 1
                        ));
                    }
                    keys.add(id, row, control)?;
                    Some(id)
                } else {
                    None
                };
                line.clear();
                encoder.row(&mut line, ordinal, row, id, get, &mut |column, range| {
                    if let Some(list) = links.as_mut()
                        && offset + range.end <= MAX_PREVIEW_BYTES
                    {
                        list.push(SourceLink {
                            column,
                            range: (offset + range.start)..(offset + range.end),
                        });
                    }
                })?;
                offset = offset.saturating_add(line.len());
                emit(&line, 1)?;
            }
            ordinal += 1;
            Ok(())
        })?;
        if let Some(queue) = &mut queue {
            queue.finish(&mut emit)?;
        }
        if let Some(keys) = keys {
            keys.finish(control)?;
        }
        self.verify()?;
        emit(encoder.end(ordinal), 0)?;
        Ok(report)
    }
}

pub struct Staged {
    target: ExportTarget,
    report: Report,
    control: Control,
}

impl Staged {
    pub fn publish(self) -> Result<Report, String> {
        let Self {
            target,
            report,
            control,
        } = self;
        control.check()?;
        match target
            .publish(report.rows, report.bytes, &control.cancel)
            .map_err(|e| e.to_string())?
        {
            FilterExportOutcome::Complete(_) => Ok(report),
            FilterExportOutcome::Cancelled => Err(CANCELLED.into()),
        }
    }
}
