use std::cmp::Ordering as CmpOrdering;
use std::collections::hash_map::{DefaultHasher, RandomState};
use std::collections::{BTreeMap, BinaryHeap};
#[cfg(test)]
use std::fs;
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Write};
#[cfg(test)]
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::Encoding;
#[cfg(test)]
use crate::encoding::RecordScanner;
#[cfg(test)]
use quarry_delimited::parse_record;

use crate::date_time_sort::date_time_key;
use crate::estimate_edited_output_bytes;
use crate::export::{ExportTarget, PrivatePublication, source_matches_stamp};
use crate::pool::{default_single_run_memory_budget_bytes, engine_pool, resolve_worker_count};
#[cfg(test)]
use crate::spill::SpillWorkspace as RunWorkspace;
use crate::spill::{self, FrameHead as RunHead, FrameLimits, FrameReadError, SpillFile};
use crate::storage::{check_operation_storage, output_parent, storage_error};
use crate::{
    CaseSensitivity, CompletedIndex, DEFAULT_MAX_RECORD_BYTES, DEFAULT_READ_CHUNK, DateTimeFormat,
    FilterExportOutcome, IndexConfig, QuarryError, Session, SourceStamp, StructuralIndex,
};

#[path = "duplicate.rs"]
mod duplicate;
#[path = "sort_parallel.rs"]
mod parallel;
use duplicate::{ALL_FIELDS_KEY_BYTES, DedupComparator};
pub use duplicate::{
    DuplicateJob, DuplicateOptions, DuplicateOutcome, DuplicateProgress, DuplicateSpec,
    DuplicateSummary, DuplicateTarget,
};

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";
const DEFAULT_RUN_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_MERGE_FAN_IN: usize = 32;
// A numeric key adds a sign, an eight-byte decimal order, and a terminator.
const NUMERIC_KEY_OVERHEAD: usize = 10;
const MAX_NUMERIC_EXPONENT: i64 = 1_000_000;
/// Maximum number of distinct columns in one ordered sort.
pub const MAX_SORT_KEYS: usize = 16;
// At minimum fan-in, retain two heap keys, a pending key, and one record.
const MERGE_MEMORY_BUDGET_BYTES: usize = 256 * 1024 * 1024 + 3 * NUMERIC_KEY_OVERHEAD;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SortDirection {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Text,
    Natural,
    Number,
    DateTime { format: DateTimeFormat },
    CharacterCount,
    WordCount,
    Shuffle { seed: u64 },
    Reverse,
}

impl SortMode {
    pub fn shuffle() -> Self {
        Self::Shuffle {
            seed: RandomState::new().hash_one(()),
        }
    }

    pub const fn uses_column(self) -> bool {
        !matches!(self, Self::Shuffle { .. } | Self::Reverse)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub column: usize,
    pub mode: SortMode,
    pub direction: SortDirection,
    pub case_sensitivity: CaseSensitivity,
}

impl SortSpec {
    /// Return an ascending comparison key. Numeric values use exact decimal order;
    /// equal values share a key, and blank numeric fields have an empty key.
    /// Numbers accept ASCII whitespace, a sign, a decimal point, and an optional
    /// exponent from -1,000,000 to 1,000,000. Other nonblank values return an error.
    /// Date/time keys require the chosen fixed format, compare clock values or
    /// offset-normalized instants, and give blank fields an empty key. Invalid
    /// nonblank values return an error; source spelling is never changed.
    /// Character counts use Unicode scalar values, including combining marks;
    /// word counts split at Unicode whitespace. `ordinal` is the zero-based source
    /// data-row position and determines Shuffle and Reverse keys.
    pub fn key(&self, value: &[u8], ordinal: u64) -> Result<Vec<u8>, QuarryError> {
        match self.mode {
            SortMode::Text => {
                let mut key = value.to_vec();
                if self.case_sensitivity == CaseSensitivity::Insensitive {
                    key.make_ascii_lowercase();
                }
                Ok(key)
            }
            SortMode::Natural => natural_key(value, self.case_sensitivity),
            SortMode::Number => numeric_key(value),
            SortMode::DateTime { format } => date_time_key(value, format),
            SortMode::CharacterCount | SortMode::WordCount => {
                let value = std::str::from_utf8(value)
                    .map_err(|_| invalid_sort_output("expected valid UTF-8 text"))?;
                let count = if self.mode == SortMode::CharacterCount {
                    // ponytail: count Unicode scalars, add grapheme segmentation if visual character counts are needed.
                    value.chars().count()
                } else {
                    value.split_whitespace().count()
                };
                Ok((count as u64).to_be_bytes().to_vec())
            }
            SortMode::Shuffle { seed } => {
                let mut hasher = DefaultHasher::new();
                hasher.write_u64(seed);
                hasher.write_u64(ordinal);
                Ok(hasher.finish().to_be_bytes().to_vec())
            }
            SortMode::Reverse => Ok((!ordinal).to_be_bytes().to_vec()),
        }
    }
}

/// Ordered sort levels. Single-level plans also support Shuffle and Reverse.
/// All levels must name distinct columns; equal keys retain source row order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortPlan {
    pub keys: Vec<SortSpec>,
}

impl From<SortSpec> for SortPlan {
    /// Preserve the existing single-level comparison and whole-row operation semantics.
    fn from(key: SortSpec) -> Self {
        Self { keys: vec![key] }
    }
}

impl SortPlan {
    /// Reject unbounded, duplicate, or incompatible levels before any output is staged.
    pub fn validate(&self) -> Result<(), QuarryError> {
        if self.keys.is_empty() || self.keys.len() > MAX_SORT_KEYS {
            return Err(QuarryError::InvalidOption(
                "choose between 1 and 16 sort levels",
            ));
        }
        for (index, key) in self.keys.iter().enumerate() {
            if !key.mode.uses_column() {
                if self.keys.len() != 1 {
                    return Err(QuarryError::InvalidOption(
                        "Shuffle and Reverse must be used alone",
                    ));
                }
                if key.direction != SortDirection::Ascending {
                    return Err(QuarryError::InvalidOption(
                        "Shuffle and Reverse do not accept a sort direction",
                    ));
                }
            } else if self.keys[..index]
                .iter()
                .any(|prior| prior.column == key.column)
            {
                return Err(QuarryError::InvalidOption(
                    "each sort level must use a different column",
                ));
            }
        }
        Ok(())
    }

    /// Composite keys already encode direction; legacy single keys retain their ordering.
    fn direction(&self) -> SortDirection {
        if self.keys.len() == 1 {
            self.keys[0].direction
        } else {
            SortDirection::Ascending
        }
    }

    /// Build an unambiguous lexicographic tuple without changing source field bytes.
    fn key<'a>(
        &self,
        value_at: impl Fn(usize) -> &'a [u8],
        ordinal: u64,
    ) -> Result<Vec<u8>, QuarryError> {
        let mut combined = Vec::new();
        for spec in &self.keys {
            let value = if spec.mode.uses_column() {
                value_at(spec.column)
            } else {
                &[]
            };
            let key = spec.key(value, ordinal).map_err(|error| match spec.mode {
                SortMode::Number => QuarryError::InvalidNumericSortValue {
                    data_row: ordinal.saturating_add(1),
                    column: spec.column.saturating_add(1),
                },
                SortMode::DateTime { format } => QuarryError::InvalidDateTimeSortValue {
                    data_row: ordinal.saturating_add(1),
                    column: spec.column.saturating_add(1),
                    format,
                    reason: match error {
                        QuarryError::InvalidOption(reason) => reason,
                        _ => "value does not match the selected date/time format",
                    },
                },
                SortMode::CharacterCount | SortMode::WordCount => {
                    QuarryError::InvalidUtf8SortValue {
                        data_row: ordinal.saturating_add(1),
                        column: spec.column.saturating_add(1),
                    }
                }
                _ => error,
            })?;
            if self.keys.len() == 1 {
                return Ok(key);
            }
            // Escape NUL as 00 FF; 00 00 terminates a component. Complement the
            // entire component for descending order, including its terminator,
            // so shorter prefix values reverse correctly too.
            let start = combined.len();
            for byte in key {
                combined.push(byte);
                if byte == 0 {
                    combined.push(255);
                }
            }
            combined.extend_from_slice(&[0, 0]);
            if spec.direction == SortDirection::Descending {
                for byte in &mut combined[start..] {
                    *byte = !*byte;
                }
            }
        }
        Ok(combined)
    }
}

/// Upper bound for encoded tuples: each distinct field appears once; Natural
/// keys expand up to `2 * field_len + 1` (single-level) and NUL-escaped Natural
/// components expand up to `3 * field_len` (multi-level). Numeric metadata and
/// tuple terminators are bounded per level.
fn maximum_sort_key_bytes(max_record_bytes: usize) -> usize {
    max_record_bytes
        .saturating_mul(3)
        .saturating_add(MAX_SORT_KEYS * (2 * NUMERIC_KEY_OVERHEAD + 2))
}

/// Encode a natural-sort key where contiguous ASCII digit runs (`0`–`9`) compare
/// by integer magnitude (`v1.9 < v1.10`) without parsing signs, decimals, or
/// Unicode digits. Whitespace is exact; `CaseSensitivity::Insensitive` folds ASCII
/// letters only; leading zeros compare equal (`02 == 2`) so ascending source
/// ordinals break ties stably.
///
/// Prefix-orderable wire format:
/// - Non-digit byte (never in `0x30..=0x39`): emitted verbatim (ASCII-lowercased if insensitive).
/// - Digit run: tag `0x30` (`b'0'`) followed by compact significant-digit length:
///   - `0x00` for an all-zero run (0 significant digits)
///   - `0x01..=0xFE` followed by `len` significant ASCII digits
///   - `0xFF` + `u32` big-endian length followed by `len` significant ASCII digits
///
/// Output length is strictly `<= 2 * value.len() + 1` (and `<= 3 * value.len()`
/// after multi-level NUL escaping).
pub(crate) fn natural_key(
    value: &[u8],
    case_sensitivity: CaseSensitivity,
) -> Result<Vec<u8>, QuarryError> {
    let mut key = Vec::with_capacity(value.len().saturating_add(8));
    let mut index = 0_usize;
    while index < value.len() {
        let byte = value[index];
        if byte.is_ascii_digit() {
            let start = index;
            index += 1;
            while index < value.len() && value[index].is_ascii_digit() {
                index += 1;
            }
            let run = &value[start..index];
            let first_nonzero = run.iter().position(|&b| b != b'0');
            key.push(b'0');
            match first_nonzero {
                None => key.push(0x00),
                Some(offset) => {
                    let sig = &run[offset..];
                    if sig.len() <= 254 {
                        key.push(sig.len() as u8);
                    } else {
                        let len = u32::try_from(sig.len())
                            .map_err(|_| invalid_sort_output("natural sort digit run too long"))?;
                        key.push(0xFF);
                        key.extend_from_slice(&len.to_be_bytes());
                    }
                    key.extend_from_slice(sig);
                }
            }
        } else {
            key.push(if case_sensitivity == CaseSensitivity::Insensitive {
                byte.to_ascii_lowercase()
            } else {
                byte
            });
            index += 1;
        }
    }
    Ok(key)
}

pub(crate) fn numeric_key(value: &[u8]) -> Result<Vec<u8>, QuarryError> {
    let value = value.trim_ascii();
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let (negative, value) = match value[0] {
        b'-' => (true, &value[1..]),
        b'+' => (false, &value[1..]),
        _ => (false, value),
    };
    let (mantissa, exponent) = match value.iter().position(|byte| matches!(byte, b'e' | b'E')) {
        Some(index) => {
            let exponent = std::str::from_utf8(&value[index + 1..])
                .ok()
                .and_then(|value| value.parse::<i64>().ok())
                .filter(|value| (-MAX_NUMERIC_EXPONENT..=MAX_NUMERIC_EXPONENT).contains(value))
                .ok_or_else(|| {
                    invalid_sort_output(
                        "numeric exponent must be an integer from -1000000 to 1000000",
                    )
                })?;
            (&value[..index], exponent)
        }
        None => (value, 0),
    };
    let mut digits = 0_usize;
    let mut integer_digits = None;
    let mut leading_zeros = 0_usize;
    let mut first_nonzero = None;
    let mut last_nonzero = 0;
    for (index, &byte) in mantissa.iter().enumerate() {
        match byte {
            b'0'..=b'9' => {
                digits += 1;
                if byte != b'0' {
                    first_nonzero.get_or_insert(index);
                    last_nonzero = index;
                } else if first_nonzero.is_none() {
                    leading_zeros += 1;
                }
            }
            b'.' if integer_digits.is_none() => integer_digits = Some(digits),
            _ => {
                return Err(invalid_sort_output(
                    "expected a number with an optional sign, decimal point, and exponent",
                ));
            }
        }
    }
    if digits == 0 {
        return Err(invalid_sort_output("expected at least one numeric digit"));
    }
    let Some(first_nonzero) = first_nonzero else {
        return Ok(vec![2]);
    };
    let order = i64::try_from(integer_digits.unwrap_or(digits))
        .ok()
        .and_then(|value| value.checked_sub(i64::try_from(leading_zeros).ok()?))
        .and_then(|value| value.checked_add(exponent))
        .ok_or_else(|| invalid_sort_output("numeric value is too long"))?;
    let significant = &mantissa[first_nonzero..=last_nonzero];
    let capacity = significant
        .len()
        .checked_add(NUMERIC_KEY_OVERHEAD)
        .ok_or_else(|| invalid_sort_output("numeric value is too long"))?;
    let mut key = Vec::with_capacity(capacity);
    key.push(if negative { 1 } else { 3 });
    key.extend_from_slice(&((order as u64) ^ (1 << 63)).to_be_bytes());
    key.extend(significant.iter().copied().filter(|byte| *byte != b'.'));
    // The terminator makes complementing negative keys reverse prefix order too.
    key.push(0);
    if negative {
        for byte in &mut key[1..] {
            *byte = !*byte;
        }
    }
    Ok(key)
}

/// Execution options for sorting a working copy, including parallel striping, scratch location,
/// and the adaptive single-run memory budget (300 MB default, capped by physical RAM).
#[derive(Debug, Clone, Default)]
pub struct SortOptions<'a> {
    pub temporary_directory: Option<&'a Path>,
    pub source_index: Option<&'a StructuralIndex>,
    pub threads: Option<usize>,
    pub memory_budget_bytes: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct SortProgress {
    /// Preparing storage and the first run, before normal scan progress is available.
    pub preparing: bool,
    /// Bytes read to count records when no validated completed index is available.
    pub preparation_bytes_scanned: u64,
    pub bytes_scanned: u64,
    pub total_bytes: u64,
    pub rows_sorted: u64,
    pub runs_created: u64,
    pub bytes_written: u64,
    pub peak_temporary_bytes: u64,
    pub merge_passes: u64,
    pub header_rows: u64,
    pub effective_workers: usize,
    pub elapsed: Duration,
    pub cancellation_latency: Option<Duration>,
    /// Ready to consume with wait(), not proof of publication. The destination
    /// remains unpublished until wait() accepts it and the final guards pass.
    pub done: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortSummary {
    pub destination: PathBuf,
    pub output_index: Option<CompletedIndex>,
    pub rows_sorted: u64,
    pub bytes_written: u64,
    pub runs_created: u64,
    pub peak_temporary_bytes: u64,
    pub merge_passes: u64,
    pub header_rows: u64,
    pub effective_workers: usize,
    pub in_memory_fast_path: bool,
    pub elapsed: Duration,
    pub record_multiset_verified: bool,
    pub stable_ties_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SortOutcome {
    Complete(SortSummary),
    Cancelled,
}

/// Allow space for two generations of framed single-key runs, including numeric metadata.
pub const fn estimate_sort_temporary_bytes(
    effective_bytes_upper_bound: u64,
    data_rows: u64,
) -> u64 {
    effective_bytes_upper_bound
        .saturating_mul(4)
        .saturating_add(data_rows.saturating_mul(48 + 2 * NUMERIC_KEY_OVERHEAD as u64))
}

/// Conservative disk allowance for one or several ordered levels, including
/// simultaneous old/new runs, tuple escaping, and numeric key metadata.
pub const fn estimate_multi_sort_temporary_bytes(
    effective_bytes_upper_bound: u64,
    data_rows: u64,
    key_count: usize,
) -> u64 {
    if key_count <= 1 {
        return estimate_sort_temporary_bytes(effective_bytes_upper_bound, data_rows);
    }
    effective_bytes_upper_bound
        .saturating_mul(6)
        .saturating_add(data_rows.saturating_mul(48_u64.saturating_add(
            (key_count as u64).saturating_mul(4 * NUMERIC_KEY_OVERHEAD as u64 + 4),
        )))
}

/// Conservative disk allowance for a concrete `SortPlan`, accounting for `SortMode::Natural`
/// key expansion (up to `2 * field_len + 1` single-level and `3 * field_len` multi-level).
pub fn estimate_sort_plan_temporary_bytes(
    effective_bytes_upper_bound: u64,
    data_rows: u64,
    plan: &SortPlan,
) -> u64 {
    let has_natural = plan.keys.iter().any(|key| key.mode == SortMode::Natural);
    if !has_natural {
        return estimate_multi_sort_temporary_bytes(
            effective_bytes_upper_bound,
            data_rows,
            plan.keys.len(),
        );
    }
    if plan.keys.len() <= 1 {
        // Two generations of (record + natural key <= 2 * record + 1) + frame headers.
        effective_bytes_upper_bound
            .saturating_mul(6)
            .saturating_add(data_rows.saturating_mul(52))
    } else {
        // Two generations of (record + NUL-escaped multi-level key <= 3 * record) + per-level headroom.
        effective_bytes_upper_bound
            .saturating_mul(8)
            .saturating_add(data_rows.saturating_mul(48_u64.saturating_add(
                (plan.keys.len() as u64).saturating_mul(4 * NUMERIC_KEY_OVERHEAD as u64 + 4),
            )))
    }
}

#[derive(Clone, Copy)]
struct SortConfig {
    encoding: Encoding,
    chunk_bytes: usize,
    max_record_bytes: usize,
    run_memory_bytes: usize,
    merge_fan_in: usize,
    header_offset_rows: usize,
}

const DEFAULT_SORT_CONFIG: SortConfig = SortConfig {
    encoding: Encoding::Utf8,
    chunk_bytes: DEFAULT_READ_CHUNK,
    max_record_bytes: DEFAULT_MAX_RECORD_BYTES,
    run_memory_bytes: DEFAULT_RUN_MEMORY_BYTES,
    merge_fan_in: DEFAULT_MERGE_FAN_IN,
    header_offset_rows: 0,
};

struct SharedState {
    preparing: AtomicBool,
    preparation_bytes_scanned: AtomicU64,
    bytes_scanned: AtomicU64,
    total_bytes: u64,
    rows_sorted: AtomicU64,
    runs_created: AtomicU64,
    bytes_written: AtomicU64,
    temporary_bytes: AtomicU64,
    peak_temporary_bytes: AtomicU64,
    merge_passes: AtomicU64,
    header_rows: AtomicU64,
    effective_workers: AtomicUsize,
    started: Instant,
    elapsed_nanos: AtomicU64,
    cancel_requested_at: Mutex<Option<Instant>>,
    cancellation_nanos: AtomicU64,
    done: AtomicBool,
    cancelled: AtomicBool,
    cancel_requested: AtomicBool,
    error: Mutex<Option<String>>,
}

impl SharedState {
    fn new(total_bytes: u64) -> Self {
        Self {
            preparing: AtomicBool::new(true),
            preparation_bytes_scanned: AtomicU64::new(0),
            bytes_scanned: AtomicU64::new(0),
            total_bytes,
            rows_sorted: AtomicU64::new(0),
            runs_created: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
            temporary_bytes: AtomicU64::new(0),
            peak_temporary_bytes: AtomicU64::new(0),
            merge_passes: AtomicU64::new(0),
            header_rows: AtomicU64::new(0),
            effective_workers: AtomicUsize::new(1),
            started: Instant::now(),
            elapsed_nanos: AtomicU64::new(0),
            cancel_requested_at: Mutex::new(None),
            cancellation_nanos: AtomicU64::new(u64::MAX),
            done: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            cancel_requested: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }

    fn add_temporary_bytes(&self, bytes: u64) {
        let current = self
            .temporary_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_add(bytes))
            })
            .expect("temporary byte update cannot fail")
            .saturating_add(bytes);
        self.peak_temporary_bytes
            .fetch_max(current, Ordering::AcqRel);
    }

    fn remove_temporary_bytes(&self, bytes: u64) {
        let _ = self
            .temporary_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(bytes))
            });
    }

    fn request_cancel(&self) {
        let mut requested_at = self.cancel_requested_at.lock().unwrap();
        if self.done.load(Ordering::Acquire) {
            return;
        }
        if !self.cancel_requested.swap(true, Ordering::AcqRel) {
            *requested_at = Some(Instant::now());
        }
    }

    fn elapsed(&self) -> Duration {
        if self.done.load(Ordering::Acquire) {
            Duration::from_nanos(self.elapsed_nanos.load(Ordering::Acquire))
        } else {
            self.started.elapsed()
        }
    }

    fn cancellation_latency(&self) -> Option<Duration> {
        let completed = self.cancellation_nanos.load(Ordering::Acquire);
        if completed != u64::MAX {
            return Some(Duration::from_nanos(completed));
        }
        self.cancel_requested_at
            .lock()
            .unwrap()
            .as_ref()
            .map(Instant::elapsed)
    }

    fn finish(&self) -> Duration {
        let elapsed = self.started.elapsed();
        self.elapsed_nanos
            .store(duration_nanos(elapsed), Ordering::Release);
        if let Some(requested_at) = *self.cancel_requested_at.lock().unwrap() {
            self.cancellation_nanos
                .store(duration_nanos(requested_at.elapsed()), Ordering::Release);
        }
        self.done.store(true, Ordering::Release);
        elapsed
    }
}

fn duration_nanos(duration: Duration) -> u64 {
    duration.as_nanos().min(u64::MAX as u128 - 1) as u64
}

struct WorkerCompletion<'a> {
    shared: &'a SharedState,
    finished: bool,
}

impl<'a> WorkerCompletion<'a> {
    fn new(shared: &'a SharedState) -> Self {
        Self {
            shared,
            finished: false,
        }
    }

    fn finish(&mut self) -> Duration {
        let elapsed = self.shared.finish();
        self.finished = true;
        elapsed
    }
}

impl Drop for WorkerCompletion<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.shared.finish();
        }
    }
}

pub struct SortJob {
    publication: Arc<PrivatePublication>,
    shared: Arc<SharedState>,
    handle: Option<JoinHandle<Result<SortOutcome, QuarryError>>>,
}

impl SortJob {
    /// Retain the private generation owner before accepting publication.
    pub fn retain_working_storage(
        &self,
        storage: Arc<crate::WorkingCopyStorage>,
    ) -> Result<(), QuarryError> {
        self.publication.retain_storage(storage)
    }

    /// Start a guarded private sort with scratch files beside the destination.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn start(
        source_path: PathBuf,
        file_size: u64,
        delimiter: u8,
        has_header: bool,
        header_renames: BTreeMap<usize, Vec<u8>>,
        cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
        spec: impl Into<SortPlan>,
        destination: PathBuf,
        source_stamp: SourceStamp,
        config: SortConfig,
        completed_record_count: Option<u64>,
    ) -> Result<Self, QuarryError> {
        Self::start_with_options_internal(
            source_path,
            file_size,
            delimiter,
            has_header,
            crate::FrozenHeaderEdits::from_headers(header_renames),
            cell_edits,
            spec,
            destination,
            source_stamp,
            config,
            None,
            completed_record_count,
            None,
            None,
            parallel::DEFAULT_MIN_PARALLEL_STRIPE_BYTES,
        )
    }

    /// Validate the plan and source before spawning the worker; publish only in wait().
    #[allow(clippy::too_many_arguments)]
    fn start_with_options_internal(
        source_path: PathBuf,
        file_size: u64,
        delimiter: u8,
        has_header: bool,
        header_edits: crate::FrozenHeaderEdits,
        cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
        spec: impl Into<SortPlan>,
        destination: PathBuf,
        source_stamp: SourceStamp,
        config: SortConfig,
        temporary_directory: Option<PathBuf>,
        completed_record_count: Option<u64>,
        source_index: Option<StructuralIndex>,
        threads: Option<usize>,
        min_parallel_stripe_bytes: u64,
    ) -> Result<Self, QuarryError> {
        validate_config(config)?;
        let requested_workers = resolve_worker_count(threads)?;
        let spec = spec.into();
        spec.validate()?;
        validate_overlays(has_header, &header_edits, &cell_edits, config)?;

        let mut source = File::open(&source_path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                QuarryError::SourceChanged
            } else {
                error.into()
            }
        })?;
        if !source_matches_stamp(&source, &source_path, &source_stamp)? {
            return Err(QuarryError::SourceChanged);
        }
        let bom_present = source_has_bom(&mut source, config.encoding)?;
        let mut output = ExportTarget::new_private_guarded(
            &source_path,
            destination.clone(),
            &source,
            source_stamp.clone(),
        )?;
        output.configure(config.encoding, config.encoding, config.max_record_bytes);
        let publication = output
            .defer_private_publication()
            .expect("sort output is private");
        let shared = Arc::new(SharedState::new(file_size));
        let worker_state = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("quarry-sort".into())
            .spawn(move || {
                let mut completion = WorkerCompletion::new(&worker_state);
                let mut result = run_sort(
                    source,
                    &source_path,
                    &source_stamp,
                    delimiter,
                    has_header,
                    header_edits,
                    cell_edits,
                    spec,
                    destination,
                    output,
                    bom_present,
                    config,
                    Arc::clone(&worker_state),
                    temporary_directory.as_deref(),
                    completed_record_count,
                    source_index,
                    requested_workers,
                    min_parallel_stripe_bytes,
                );
                match &result {
                    Ok(SortOutcome::Cancelled) => {
                        worker_state.cancelled.store(true, Ordering::Release);
                    }
                    Err(error) => {
                        *worker_state.error.lock().unwrap() = Some(error.to_string());
                    }
                    Ok(SortOutcome::Complete(_)) => {}
                }
                let elapsed = completion.finish();
                if let Ok(SortOutcome::Complete(summary)) = &mut result {
                    summary.elapsed = elapsed;
                }
                result
            })?;
        Ok(Self {
            publication,
            shared,
            handle: Some(handle),
        })
    }

    pub fn progress(&self) -> SortProgress {
        SortProgress {
            preparing: self.shared.preparing.load(Ordering::Acquire),
            preparation_bytes_scanned: self
                .shared
                .preparation_bytes_scanned
                .load(Ordering::Acquire),
            bytes_scanned: self.shared.bytes_scanned.load(Ordering::Acquire),
            total_bytes: self.shared.total_bytes,
            rows_sorted: self.shared.rows_sorted.load(Ordering::Acquire),
            runs_created: self.shared.runs_created.load(Ordering::Acquire),
            bytes_written: self.shared.bytes_written.load(Ordering::Acquire),
            peak_temporary_bytes: self.shared.peak_temporary_bytes.load(Ordering::Acquire),
            merge_passes: self.shared.merge_passes.load(Ordering::Acquire),
            header_rows: self.shared.header_rows.load(Ordering::Acquire),
            effective_workers: self.shared.effective_workers.load(Ordering::Acquire),
            elapsed: self.shared.elapsed(),
            cancellation_latency: self.shared.cancellation_latency(),
            done: self.shared.done.load(Ordering::Acquire) || self.publication.is_ready(),
            cancelled: self.shared.cancelled.load(Ordering::Acquire),
        }
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.shared.request_cancel();
        self.publication.decide(false);
    }

    /// Accept the staged result and join the worker, which publishes without
    /// replacing an existing destination. Drop never deletes that destination.
    pub fn wait(mut self) -> Result<SortOutcome, QuarryError> {
        self.publication.decide(true);
        self.handle
            .take()
            .expect("sort handle is present")
            .join()
            .map_err(|_| QuarryError::WorkerPanicked)?
    }
}

impl Drop for SortJob {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.cancel();
            let _ = handle.join();
        }
    }
}

impl Session {
    /// Sort effective values into a new private working copy, preserving headers and stable ties.
    /// Accepts a single SortSpec or an ordered SortPlan; the source is never overwritten.
    pub fn start_create_sorted_working_copy(
        &self,
        header_renames: BTreeMap<usize, Vec<u8>>,
        cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
        spec: impl Into<SortPlan>,
        destination: impl AsRef<Path>,
    ) -> Result<SortJob, QuarryError> {
        self.start_create_sorted_working_copy_with_options(
            header_renames,
            cell_edits,
            spec,
            destination,
            SortOptions::default(),
        )
    }

    /// Create a sorted working copy using the chosen directory for temporary merge runs.
    /// Final output staging remains beside the destination and is accepted by wait().
    pub fn start_create_sorted_working_copy_with_temp_directory(
        &self,
        header_renames: BTreeMap<usize, Vec<u8>>,
        cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
        spec: impl Into<SortPlan>,
        destination: impl AsRef<Path>,
        temporary_directory: impl AsRef<Path>,
    ) -> Result<SortJob, QuarryError> {
        self.start_create_sorted_working_copy_with_options(
            header_renames,
            cell_edits,
            spec,
            destination,
            SortOptions {
                temporary_directory: Some(temporary_directory.as_ref()),
                ..SortOptions::default()
            },
        )
    }

    /// Create a sorted working copy with explicit parallel striping, scratch directory,
    /// and adaptive single-run memory budget options.
    pub fn start_create_sorted_working_copy_with_options(
        &self,
        header_renames: BTreeMap<usize, Vec<u8>>,
        cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
        spec: impl Into<SortPlan>,
        destination: impl AsRef<Path>,
        options: SortOptions<'_>,
    ) -> Result<SortJob, QuarryError> {
        self.start_create_sorted_working_copy_with_frozen_header_edits(
            crate::FrozenHeaderEdits::from_headers(header_renames),
            cell_edits,
            spec,
            destination,
            options,
        )
    }

    /// Create a sorted working copy preserving all frozen header band rows (preamble + column
    /// header row) with their unsaved edits applied while sorting only data rows.
    pub fn start_create_sorted_working_copy_with_frozen_header_edits(
        &self,
        frozen_headers: crate::FrozenHeaderEdits,
        cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
        spec: impl Into<SortPlan>,
        destination: impl AsRef<Path>,
        options: SortOptions<'_>,
    ) -> Result<SortJob, QuarryError> {
        let run_memory_bytes = match options.memory_budget_bytes {
            Some(0) => {
                return Err(QuarryError::InvalidOption(
                    "sort chunk, run memory, and record limit must be non-zero",
                ));
            }
            Some(bytes) => bytes,
            None => default_single_run_memory_budget_bytes(),
        };
        // Only trust a caller-supplied index when its provenance matches this session's exact
        // source file stamp, delimiter, encoding, byte length, and completed record count.
        let completed_records = self.completed_record_count();
        let validated_index = options
            .source_index
            .filter(|index| {
                index.matches_provenance(&self.source_stamp, self.dialect.delimiter, self.encoding)
                    && index.indexed_bytes() == self.file_size
                    && completed_records == Some(index.indexed_rows())
            })
            .cloned();
        SortJob::start_with_options_internal(
            self.path.clone(),
            self.file_size,
            self.dialect.delimiter,
            self.dialect.has_header,
            frozen_headers,
            cell_edits,
            spec,
            destination.as_ref().to_path_buf(),
            self.source_stamp.clone(),
            SortConfig {
                encoding: self.encoding,
                run_memory_bytes,
                header_offset_rows: self.dialect.header_offset_rows,
                ..DEFAULT_SORT_CONFIG
            },
            options.temporary_directory.map(Path::to_path_buf),
            completed_records,
            validated_index,
            options.threads,
            parallel::DEFAULT_MIN_PARALLEL_STRIPE_BYTES,
        )
    }
}

fn validate_overlays(
    has_header: bool,
    header_edits: &crate::FrozenHeaderEdits,
    cell_edits: &BTreeMap<(u64, usize), Vec<u8>>,
    config: SortConfig,
) -> Result<(), QuarryError> {
    if !has_header && !header_edits.headers.is_empty() {
        return Err(QuarryError::InvalidOption(
            "header renames require a header row",
        ));
    }
    let header_offset = config.header_offset_rows as u64;
    if header_edits
        .preamble
        .last_key_value()
        .is_some_and(|((row, _), _)| *row >= header_offset)
    {
        return Err(QuarryError::InvalidOption(
            "preamble edits must target preamble rows",
        ));
    }
    let data_start = header_offset.saturating_add(u64::from(has_header));
    if cell_edits
        .first_key_value()
        .is_some_and(|((row, _), _)| *row < data_start)
    {
        return Err(QuarryError::InvalidOption(
            "cell edits must target data rows",
        ));
    }
    if header_edits
        .headers
        .values()
        .chain(header_edits.preamble.values())
        .chain(cell_edits.values())
        .any(|value| value.len() > config.max_record_bytes)
    {
        return Err(QuarryError::RecordTooLarge {
            limit: config.max_record_bytes,
        });
    }

    Ok(())
}

/// Reject zero budgets and record limits that cannot fit a two-way merge.
fn validate_config(config: SortConfig) -> Result<(), QuarryError> {
    if config.chunk_bytes == 0 || config.run_memory_bytes == 0 || config.max_record_bytes == 0 {
        return Err(QuarryError::InvalidOption(
            "sort chunk, run memory, and record limit must be non-zero",
        ));
    }
    if config.merge_fan_in < 2 {
        return Err(QuarryError::InvalidOption(
            "sort merge fan-in must be at least two",
        ));
    }
    if config
        .max_record_bytes
        .saturating_mul(4)
        .saturating_add(3 * NUMERIC_KEY_OVERHEAD)
        > MERGE_MEMORY_BUDGET_BYTES
    {
        return Err(QuarryError::InvalidOption(
            "sort record limit exceeds the merge memory budget",
        ));
    }
    Ok(())
}

/// Limit retained merge heads using observed key width and the minimum safe payload budget.
fn effective_merge_fan_in(config: SortConfig, max_key_bytes: usize) -> usize {
    let key_bytes = max_key_bytes.max(1);
    // At least two heads plus a pending key and record must fit. Escaped
    // tuples may need a larger, still file-size-independent minimum budget.
    let budget = MERGE_MEMORY_BUDGET_BYTES.max(
        config
            .max_record_bytes
            .saturating_add(key_bytes.saturating_mul(3)),
    );
    let key_slots = budget.saturating_sub(config.max_record_bytes) / key_bytes;
    config.merge_fan_in.min(key_slots.saturating_sub(1).max(2))
}

fn source_has_bom(source: &mut File, encoding: Encoding) -> Result<bool, QuarryError> {
    crate::export::source_starts_with_bom(source, encoding)
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
struct RunEntry {
    key: Vec<u8>,
    record: Vec<u8>,
    ordinal: u64,
}

#[cfg(test)]
fn compare_entries(left: &RunEntry, right: &RunEntry, direction: SortDirection) -> CmpOrdering {
    let key_order = match direction {
        SortDirection::Ascending => left.key.cmp(&right.key),
        SortDirection::Descending => right.key.cmp(&left.key),
    };
    key_order.then_with(|| left.ordinal.cmp(&right.ordinal))
}

#[derive(Debug, PartialEq, Eq)]
struct HeapEntry {
    head: RunHead,
    run_index: usize,
    direction: SortDirection,
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        if self.direction != other.direction {
            return self.direction.cmp(&other.direction);
        }
        compare_heads(&self.head, &other.head, self.direction)
            .reverse()
            .then_with(|| other.run_index.cmp(&self.run_index))
    }
}

fn compare_heads(left: &RunHead, right: &RunHead, direction: SortDirection) -> CmpOrdering {
    parallel::compare_key_ordinal(
        &left.key,
        left.ordinal,
        &right.key,
        right.ordinal,
        direction,
    )
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

const RECORD_HASH_DOMAIN_A: u64 = 0x7175_6172_7279_2d61;
const RECORD_HASH_DOMAIN_B: u64 = 0x7175_6172_7279_2d62;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RecordMultisetFingerprint {
    count: u64,
    xor_a: u64,
    sum_a: u64,
    xor_b: u64,
    sum_b: u64,
}

impl RecordMultisetFingerprint {
    fn observe(&mut self, record: &[u8]) {
        let hash_a = hash_bytes(record, RECORD_HASH_DOMAIN_A);
        let hash_b = hash_bytes(record, RECORD_HASH_DOMAIN_B);
        self.count = self.count.saturating_add(1);
        self.xor_a ^= hash_a;
        self.sum_a = self.sum_a.wrapping_add(hash_a);
        self.xor_b ^= hash_b;
        self.sum_b = self.sum_b.wrapping_add(hash_b);
    }

    fn merge(&mut self, other: Self) {
        self.count = self.count.saturating_add(other.count);
        self.xor_a ^= other.xor_a;
        self.sum_a = self.sum_a.wrapping_add(other.sum_a);
        self.xor_b ^= other.xor_b;
        self.sum_b = self.sum_b.wrapping_add(other.sum_b);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SortVerification {
    record_multiset_verified: bool,
    stable_ties_verified: bool,
}

struct OutputVerifier {
    expected_records: RecordMultisetFingerprint,
    observed_records: RecordMultisetFingerprint,
    adjacencies_checked: u64,
}

impl OutputVerifier {
    fn new(expected_records: RecordMultisetFingerprint) -> Self {
        Self {
            expected_records,
            observed_records: RecordMultisetFingerprint::default(),
            adjacencies_checked: 0,
        }
    }

    fn verify_adjacent(
        &mut self,
        previous_key: &[u8],
        previous_ordinal: u64,
        current_key: &[u8],
        current_ordinal: u64,
    ) -> Result<(), QuarryError> {
        if previous_key == current_key && current_ordinal <= previous_ordinal {
            return Err(invalid_sort_output(
                "sorted output changed equal-key row order",
            ));
        }
        self.adjacencies_checked = self.adjacencies_checked.saturating_add(1);
        Ok(())
    }

    fn observe(&mut self, record: &[u8], inserted_ending: &[u8]) -> Result<(), QuarryError> {
        if !inserted_ending.is_empty()
            && (!record_ending(record).is_empty() || !matches!(inserted_ending, b"\n" | b"\r\n"))
        {
            return Err(invalid_sort_output(
                "sorted output inserted an invalid record ending",
            ));
        }
        self.observed_records.observe(record);
        Ok(())
    }

    fn finish(self) -> Result<SortVerification, QuarryError> {
        if self.observed_records != self.expected_records {
            return Err(invalid_sort_output(
                "sorted output did not preserve the effective record multiset",
            ));
        }
        if self.adjacencies_checked != self.observed_records.count.saturating_sub(1) {
            return Err(invalid_sort_output(
                "sorted output did not verify every adjacent row",
            ));
        }
        Ok(SortVerification {
            record_multiset_verified: true,
            stable_ties_verified: true,
        })
    }
}

fn hash_bytes(bytes: &[u8], domain: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write_u64(domain);
    hasher.write_u64(bytes.len() as u64);
    hasher.write(bytes);
    hasher.finish()
}

fn invalid_sort_output(message: &'static str) -> QuarryError {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

#[cfg(test)]
#[allow(dead_code)]
struct ScanSummary {
    header: Option<Vec<u8>>,
    preferred_ending: Vec<u8>,
    runs: Vec<SpillFile>,
    rows: u64,
    max_key_bytes: usize,
    #[allow(dead_code)]
    maximum_width: usize,
    #[allow(dead_code)]
    records: RecordMultisetFingerprint,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuilderStep {
    Complete,
    Cancelled,
}

#[derive(Clone, Copy)]
enum RunOrder<'a> {
    #[cfg(test)]
    Sort(SortSpec),
    MultiSort(&'a SortPlan),
    Duplicates(&'a DuplicateSpec),
}

#[cfg(test)]
impl From<SortSpec> for RunOrder<'_> {
    /// Adapt a legacy single-key scan without changing its key representation.
    fn from(spec: SortSpec) -> Self {
        Self::Sort(spec)
    }
}

#[cfg(test)]
impl<'a> From<&'a SortPlan> for RunOrder<'a> {
    /// Borrow the validated plan for all rows in the streaming scan.
    fn from(spec: &'a SortPlan) -> Self {
        Self::MultiSort(spec)
    }
}

#[cfg(test)]
impl<'a> From<&'a DuplicateSpec> for RunOrder<'a> {
    /// Share run storage with duplicate detection while preserving its equality keys.
    fn from(spec: &'a DuplicateSpec) -> Self {
        Self::Duplicates(spec)
    }
}

#[cfg(test)]
impl RunOrder<'_> {
    /// Composite keys embed their per-level directions; duplicates always merge ascending.
    fn direction(self) -> SortDirection {
        match self {
            Self::Sort(spec) => spec.direction,
            Self::MultiSort(spec) => spec.direction(),
            Self::Duplicates(_) => SortDirection::Ascending,
        }
    }
}

#[cfg(test)]
struct InitialRunBuilder<'a> {
    delimiter: u8,
    has_header: bool,
    header_renames: &'a BTreeMap<usize, Vec<u8>>,
    cell_edits: &'a BTreeMap<(u64, usize), Vec<u8>>,
    order: RunOrder<'a>,
    bom_present: bool,
    config: SortConfig,
    workspace: &'a RunWorkspace,
    shared: &'a SharedState,
    header: Option<Vec<u8>>,
    preferred_ending: Vec<u8>,
    ending_seen: bool,
    entries: Vec<RunEntry>,
    entry_bytes: usize,
    runs: Vec<SpillFile>,
    rows: u64,
    max_key_bytes: usize,
    maximum_width: usize,
    records: RecordMultisetFingerprint,
}

#[cfg(test)]
impl<'a> InitialRunBuilder<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        delimiter: u8,
        has_header: bool,
        header_renames: &'a BTreeMap<usize, Vec<u8>>,
        cell_edits: &'a BTreeMap<(u64, usize), Vec<u8>>,
        order: impl Into<RunOrder<'a>>,
        bom_present: bool,
        config: SortConfig,
        workspace: &'a RunWorkspace,
        shared: &'a SharedState,
    ) -> Self {
        Self {
            delimiter,
            has_header,
            header_renames,
            cell_edits,
            order: order.into(),
            bom_present,
            config,
            workspace,
            shared,
            header: None,
            preferred_ending: b"\n".to_vec(),
            ending_seen: false,
            entries: Vec::new(),
            entry_bytes: 0,
            runs: Vec::new(),
            rows: 0,
            max_key_bytes: 0,
            maximum_width: 0,
            records: RecordMultisetFingerprint::default(),
        }
    }

    /// Apply overlays, retain the header, and append a size-checked keyed data row.
    fn process(&mut self, record: &[u8], physical_row: u64) -> Result<BuilderStep, QuarryError> {
        if record.len() > self.config.max_record_bytes {
            return Err(QuarryError::RecordTooLarge {
                limit: self.config.max_record_bytes,
            });
        }
        let decoded = self
            .config
            .encoding
            .decode(record, self.config.max_record_bytes)
            .map_err(|error| crate::record_encoding_error(physical_row.saturating_add(1), error))?;
        let record = decoded.as_ref();
        let body = if physical_row == 0 && self.bom_present {
            record.strip_prefix(UTF8_BOM).unwrap_or(record)
        } else {
            record
        };
        let ending = record_ending(body);
        if !ending.is_empty() && !self.ending_seen {
            self.preferred_ending = ending.to_vec();
            self.ending_seen = true;
        }
        let fields = parse_record(body, self.delimiter)?;
        self.maximum_width = self.maximum_width.max(fields.len());

        if self.has_header && physical_row == 0 {
            if self
                .header_renames
                .last_key_value()
                .is_some_and(|(column, _)| *column >= fields.len())
            {
                return Err(QuarryError::InvalidOption(
                    "header rename column is out of range",
                ));
            }
            let header = if self.header_renames.is_empty() {
                body.to_vec()
            } else {
                let mut values: Vec<Vec<u8>> = fields.iter().map(|field| field.to_vec()).collect();
                for (column, value) in self.header_renames {
                    values[*column] = value.clone();
                }
                serialize_fields(
                    &values,
                    self.delimiter,
                    ending,
                    self.config.max_record_bytes,
                )?
            };
            if header
                .len()
                .saturating_add(usize::from(self.bom_present) * UTF8_BOM.len())
                > self.config.max_record_bytes
            {
                return Err(QuarryError::RecordTooLarge {
                    limit: self.config.max_record_bytes,
                });
            }
            self.header = Some(header);
            self.shared.header_rows.store(1, Ordering::Release);
            return Ok(BuilderStep::Complete);
        }

        let row_edits: Vec<(usize, &[u8])> = self
            .cell_edits
            .range((physical_row, 0)..=(physical_row, usize::MAX))
            .map(|((_, column), value)| (*column, value.as_slice()))
            .collect();
        if row_edits.iter().any(|(column, _)| *column >= fields.len()) {
            return Err(QuarryError::InvalidOption(
                "cell edit column is out of range",
            ));
        }
        // The BTreeMap range above produces edits in ascending column order.
        let value_at = |column| {
            row_edits
                .binary_search_by_key(&column, |(edited_column, _)| *edited_column)
                .ok()
                .map(|index| row_edits[index].1)
                .or_else(|| fields.get(column).map(|field| field.as_ref()))
                .unwrap_or_default()
        };
        if !row_edits.is_empty() {
            // Bound the entire effective row before allocating keys or cloning
            // fields. Individually valid edits can exceed the aggregate limit.
            let mut serialized_bytes = ending
                .len()
                .saturating_add(fields.len().saturating_sub(1))
                .saturating_add(
                    usize::from(physical_row == 0 && self.bom_present) * UTF8_BOM.len(),
                );
            for column in 0..fields.len() {
                if self.shared.cancel_requested.load(Ordering::Acquire) {
                    return Ok(BuilderStep::Cancelled);
                }
                let value = value_at(column);
                serialized_bytes = serialized_bytes.saturating_add(delimited_field_len(
                    value,
                    self.delimiter,
                    column == 0 && value.starts_with(UTF8_BOM)
                        || fields.len() == 1 && value.is_empty() && ending.is_empty(),
                ));
                if serialized_bytes > self.config.max_record_bytes {
                    return Err(QuarryError::RecordTooLarge {
                        limit: self.config.max_record_bytes,
                    });
                }
            }
        }
        let key = match self.order {
            RunOrder::Duplicates(spec) => {
                spec.key(fields.len(), value_at, self.config.max_record_bytes)?
            }
            RunOrder::Sort(spec) => SortPlan::from(spec).key(value_at, self.rows)?,
            RunOrder::MultiSort(spec) => spec.key(value_at, self.rows)?,
        };
        self.max_key_bytes = self.max_key_bytes.max(key.len());
        let effective_record = if row_edits.is_empty()
            && !(matches!(self.order, RunOrder::Sort(_) | RunOrder::MultiSort(_))
                && physical_row > 0
                && body.starts_with(UTF8_BOM))
        {
            body.to_vec()
        } else {
            let mut values: Vec<Vec<u8>> = fields.iter().map(|field| field.to_vec()).collect();
            for (column, value) in row_edits {
                values[column] = value.to_vec();
            }
            serialize_fields(
                &values,
                self.delimiter,
                ending,
                self.config.max_record_bytes,
            )?
        };
        if physical_row == 0
            && self.bom_present
            && effective_record.len().saturating_add(UTF8_BOM.len()) > self.config.max_record_bytes
        {
            return Err(QuarryError::RecordTooLarge {
                limit: self.config.max_record_bytes,
            });
        }

        let entry_size = key
            .len()
            .saturating_add(effective_record.len())
            .saturating_add(24);
        if !self.entries.is_empty()
            && self.entry_bytes.saturating_add(entry_size) > self.config.run_memory_bytes
            && self.flush()? == BuilderStep::Cancelled
        {
            return Ok(BuilderStep::Cancelled);
        }
        if matches!(self.order, RunOrder::Sort(_) | RunOrder::MultiSort(_)) {
            self.records.observe(&effective_record);
        }
        self.entries.push(RunEntry {
            key,
            record: effective_record,
            ordinal: self.rows,
        });
        self.entry_bytes = self.entry_bytes.saturating_add(entry_size);
        self.rows = self.rows.saturating_add(1);
        self.shared.rows_sorted.store(self.rows, Ordering::Release);
        Ok(BuilderStep::Complete)
    }

    fn flush(&mut self) -> Result<BuilderStep, QuarryError> {
        if self.entries.is_empty() {
            return Ok(BuilderStep::Complete);
        }
        self.entries
            .sort_by(|left, right| compare_entries(left, right, self.order.direction()));
        let (path, mut writer) = self.workspace.create_run()?;
        for entry in self.entries.drain(..) {
            if self.shared.cancel_requested.load(Ordering::Acquire) {
                return Ok(BuilderStep::Cancelled);
            }
            let bytes = write_entry(&mut writer, &entry)?;
            self.shared.add_temporary_bytes(bytes);
        }
        writer.flush()?;
        self.runs.push(path);
        self.entry_bytes = 0;
        self.shared.runs_created.fetch_add(1, Ordering::AcqRel);
        Ok(BuilderStep::Complete)
    }

    fn finish(mut self, physical_rows: u64) -> Result<ScanOutcome, QuarryError> {
        if self.has_header && self.header.is_none() {
            return Err(QuarryError::InvalidOption(
                "source does not contain a header row",
            ));
        }
        if self
            .cell_edits
            .last_key_value()
            .is_some_and(|((row, _), _)| *row >= physical_rows)
        {
            return Err(QuarryError::InvalidOption("cell edit row is out of range"));
        }
        if self.flush()? == BuilderStep::Cancelled {
            return Ok(ScanOutcome::Cancelled);
        }
        Ok(ScanOutcome::Complete(ScanSummary {
            header: self.header,
            preferred_ending: self.preferred_ending,
            runs: self.runs,
            rows: self.rows,
            max_key_bytes: self.max_key_bytes,
            maximum_width: self.maximum_width,
            records: self.records,
        }))
    }
}

#[cfg(test)]
enum ScanOutcome {
    Complete(ScanSummary),
    Cancelled,
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
/// Stream source records into bounded sorted runs, stopping promptly on cancellation.
fn create_initial_runs<'a>(
    source: &mut File,
    delimiter: u8,
    has_header: bool,
    header_renames: &'a BTreeMap<usize, Vec<u8>>,
    cell_edits: &'a BTreeMap<(u64, usize), Vec<u8>>,
    order: impl Into<RunOrder<'a>>,
    bom_present: bool,
    config: SortConfig,
    workspace: &'a RunWorkspace,
    shared: &'a SharedState,
) -> Result<ScanOutcome, QuarryError> {
    source.seek(SeekFrom::Start(0))?;
    let mut scanner = RecordScanner::new(delimiter, config.encoding)?;
    let mut chunk = vec![0_u8; config.encoding.chunk_size(config.chunk_bytes)];
    let mut record = Vec::new();
    let mut absolute_start = 0_u64;
    let mut physical_row = 0_u64;
    let mut builder = InitialRunBuilder::new(
        delimiter,
        has_header,
        header_renames,
        cell_edits,
        order,
        bom_present,
        config,
        workspace,
        shared,
    );

    loop {
        if shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(ScanOutcome::Cancelled);
        }
        let read = config.encoding.read_chunk(source, &mut chunk)?;
        if read == 0 {
            let mut deferred_error = None;
            let mut cancelled = false;
            let finish_result = scanner.finish(absolute_start, |_| {
                if shared.cancel_requested.load(Ordering::Acquire) {
                    cancelled = true;
                } else {
                    match builder.process(&record, physical_row) {
                        Ok(BuilderStep::Complete) => {}
                        Ok(BuilderStep::Cancelled) => cancelled = true,
                        Err(error) => deferred_error = Some(error),
                    }
                }
                record.clear();
                physical_row = physical_row.saturating_add(1);
            });
            shared
                .bytes_scanned
                .store(absolute_start, Ordering::Release);
            shared.preparing.store(false, Ordering::Release);
            if cancelled {
                return Ok(ScanOutcome::Cancelled);
            }
            if let Some(error) = deferred_error {
                return Err(error);
            }
            finish_result?;
            return builder.finish(physical_row);
        }

        let mut segment_start = 0_usize;
        let mut deferred_error = None;
        let mut cancelled = false;
        let scan_result = scanner.scan_chunk(&chunk[..read], absolute_start, |absolute_end| {
            let local_end = (absolute_end - absolute_start) as usize;
            if deferred_error.is_none() && !cancelled {
                if shared.cancel_requested.load(Ordering::Acquire) {
                    cancelled = true;
                } else {
                    record.extend_from_slice(&chunk[segment_start..local_end]);
                    if record.len() > config.max_record_bytes {
                        deferred_error = Some(QuarryError::RecordTooLarge {
                            limit: config.max_record_bytes,
                        });
                    } else {
                        match builder.process(&record, physical_row) {
                            Ok(BuilderStep::Complete) => {}
                            Ok(BuilderStep::Cancelled) => cancelled = true,
                            Err(error) => deferred_error = Some(error),
                        }
                    }
                }
            }
            record.clear();
            physical_row = physical_row.saturating_add(1);
            segment_start = local_end;
        });
        absolute_start = absolute_start.saturating_add(read as u64);
        shared
            .bytes_scanned
            .store(absolute_start, Ordering::Release);
        shared.preparing.store(false, Ordering::Release);
        if cancelled || shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(ScanOutcome::Cancelled);
        }
        if let Some(error) = deferred_error {
            return Err(error);
        }
        scan_result?;
        record.extend_from_slice(&chunk[segment_start..read]);
        if record.len() > config.max_record_bytes {
            return Err(QuarryError::RecordTooLarge {
                limit: config.max_record_bytes,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// Check storage and produce a verified candidate for guarded publication.
fn run_sort(
    mut source: File,
    source_path: &Path,
    source_stamp: &SourceStamp,
    delimiter: u8,
    has_header: bool,
    header_edits: crate::FrozenHeaderEdits,
    cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
    spec: SortPlan,
    destination: PathBuf,
    mut output: ExportTarget,
    bom_present: bool,
    config: SortConfig,
    shared: Arc<SharedState>,
    temporary_directory: Option<&Path>,
    completed_record_count: Option<u64>,
    source_index: Option<StructuralIndex>,
    requested_workers: usize,
    min_parallel_stripe_bytes: u64,
) -> Result<SortOutcome, QuarryError> {
    if shared.cancel_requested.load(Ordering::Acquire) {
        return Ok(SortOutcome::Cancelled);
    }
    let records = match completed_record_count {
        Some(records) => records,
        None => {
            let Some(records) = crate::storage::count_records_encoded(
                &mut source,
                delimiter,
                config.encoding,
                &shared.cancel_requested,
                |bytes| {
                    shared
                        .preparation_bytes_scanned
                        .store(bytes, Ordering::Release)
                },
            )?
            else {
                return Ok(SortOutcome::Cancelled);
            };
            records
        }
    };
    let preamble_extra: u64 = header_edits.preamble.values().fold(0_u64, |sum, v| {
        sum.saturating_add((v.len() as u64).saturating_mul(2).saturating_add(4))
    });
    let output_bytes = estimate_edited_output_bytes(
        shared.total_bytes,
        records,
        &header_edits.headers,
        &cell_edits,
        None,
        None,
    )
    .saturating_add(preamble_extra);
    let output_bytes = if config.encoding == Encoding::Utf8 {
        output_bytes
    } else {
        output_bytes.saturating_mul(3)
    };
    let data_start = (config.header_offset_rows as u64).saturating_add(u64::from(has_header));
    let temporary_directory = temporary_directory.unwrap_or_else(|| output_parent(&destination));
    check_operation_storage(
        temporary_directory,
        &destination,
        estimate_sort_plan_temporary_bytes(output_bytes, records.saturating_sub(data_start), &spec),
        output_bytes,
    )?;
    let workspace = Arc::new(parallel::LazyRunWorkspace::new(
        temporary_directory.to_path_buf(),
    ));
    let source = Arc::new(source);
    let built = run_sort_inner(
        source,
        source_path,
        source_stamp,
        delimiter,
        has_header,
        Arc::new(header_edits),
        Arc::new(cell_edits),
        Arc::new(spec),
        &mut output,
        bom_present,
        config,
        &workspace,
        &shared,
        source_index.as_ref(),
        requested_workers,
        min_parallel_stripe_bytes,
    );
    let cleanup = Arc::try_unwrap(workspace)
        .ok()
        .expect("all sort workers drained before workspace cleanup")
        .cleanup();
    let built = built.map_err(|error| match error {
        QuarryError::Io(error) => storage_error(temporary_directory, error),
        error => error,
    })?;
    cleanup?;
    let Some(BuiltSortOutput {
        rows,
        bytes_written,
        verification,
        index,
        in_memory_fast_path,
    }) = built
    else {
        return Ok(SortOutcome::Cancelled);
    };
    let (outcome, output_stamp) =
        output.publish_with_stamp(rows, bytes_written, &shared.cancel_requested)?;
    match outcome {
        FilterExportOutcome::Complete(summary) => Ok(SortOutcome::Complete(SortSummary {
            destination: summary.destination,
            output_index: output_stamp.and_then(|stamp| {
                CompletedIndex::from_output(index, stamp, delimiter, config.encoding)
            }),
            rows_sorted: rows,
            bytes_written: summary.bytes_written,
            runs_created: shared.runs_created.load(Ordering::Acquire),
            peak_temporary_bytes: shared.peak_temporary_bytes.load(Ordering::Acquire),
            merge_passes: shared.merge_passes.load(Ordering::Acquire),
            header_rows: shared.header_rows.load(Ordering::Acquire),
            effective_workers: shared.effective_workers.load(Ordering::Acquire),
            in_memory_fast_path,
            elapsed: Duration::ZERO,
            record_multiset_verified: verification.record_multiset_verified,
            stable_ties_verified: verification.stable_ties_verified,
        })),
        FilterExportOutcome::Cancelled => Ok(SortOutcome::Cancelled),
    }
}

struct BuiltSortOutput {
    rows: u64,
    bytes_written: u64,
    verification: SortVerification,
    index: StructuralIndex,
    in_memory_fast_path: bool,
}

#[allow(clippy::too_many_arguments)]
/// Scan effective rows, merge sorted runs (or stream in-memory arenas), and build the output index while writing.
fn run_sort_inner(
    source: Arc<File>,
    source_path: &Path,
    source_stamp: &SourceStamp,
    delimiter: u8,
    has_header: bool,
    header_edits: Arc<crate::FrozenHeaderEdits>,
    cell_edits: Arc<BTreeMap<(u64, usize), Vec<u8>>>,
    spec: Arc<SortPlan>,
    output: &mut ExportTarget,
    bom_present: bool,
    config: SortConfig,
    workspace: &Arc<parallel::LazyRunWorkspace>,
    shared: &Arc<SharedState>,
    source_index: Option<&StructuralIndex>,
    requested_workers: usize,
    min_parallel_stripe_bytes: u64,
) -> Result<Option<BuiltSortOutput>, QuarryError> {
    let pool = engine_pool();
    let Some(job_budget) = parallel::JobMemoryBudget::acquire_for_job(
        config.run_memory_bytes,
        pool.out_of_core_budget(),
        &shared.cancel_requested,
    ) else {
        return Ok(None);
    };
    let parallel::AdaptiveScanOutcome::Complete(mut scan) = parallel::create_initial_runs_adaptive(
        Arc::clone(&source),
        shared.total_bytes,
        delimiter,
        has_header,
        header_edits,
        cell_edits,
        parallel::AdaptiveRunOrder::MultiSort(Arc::clone(&spec)),
        bom_present,
        config,
        Arc::clone(workspace),
        Arc::clone(shared),
        source_index,
        requested_workers,
        min_parallel_stripe_bytes,
        Arc::clone(&job_budget),
        Arc::clone(pool.large_record_gate()),
        None,
    )?
    else {
        return Ok(None);
    };
    shared
        .effective_workers
        .fetch_max(scan.effective_workers, Ordering::AcqRel);
    if !source_matches_stamp(&source, source_path, source_stamp)? {
        return Err(QuarryError::SourceChanged);
    }
    if shared.cancel_requested.load(Ordering::Acquire) {
        return Ok(None);
    }

    let in_memory_fast_path = scan.runs.is_empty();
    if !in_memory_fast_path {
        // All arenas have been flushed to spill files; release the shared out-of-core budget
        // reservation before entering the merge phase so concurrent jobs can make progress.
        job_budget.release_shared_reservation();
    }
    if !in_memory_fast_path
        && !parallel::reduce_runs_parallel(
            &mut scan.runs,
            spec.direction(),
            scan.max_key_bytes,
            config,
            workspace,
            shared,
            scan.effective_workers,
            pool.fd_budget(),
        )?
    {
        return Ok(None);
    }

    let mut index = StructuralIndex::new(IndexConfig::default())?;
    let mut bytes_written = parallel::write_output_header_and_bom(
        output,
        bom_present,
        &scan.frozen_headers,
        &mut index,
        shared,
    )?;

    let first_record_prefix_bytes = if scan.frozen_headers.is_empty() {
        bytes_written
    } else {
        0
    };
    let (rows_written, data_bytes, verification) = if in_memory_fast_path {
        let Some(result) = parallel::write_in_memory_runs_to_output(
            &scan.in_memory_runs,
            output,
            spec.direction(),
            &scan.preferred_ending,
            scan.records,
            config.max_record_bytes,
            bytes_written,
            first_record_prefix_bytes,
            shared,
            Some(&mut index),
        )?
        else {
            return Ok(None);
        };
        drop(scan.in_memory_runs);
        job_budget.release_shared_reservation();
        result
    } else {
        let Some(result) = merge_runs_to_output(
            &scan.runs,
            output,
            spec.direction(),
            &scan.preferred_ending,
            scan.records,
            config.max_record_bytes,
            bytes_written,
            first_record_prefix_bytes,
            shared,
            Some(&mut index),
        )?
        else {
            return Ok(None);
        };
        if !scan.runs.is_empty() {
            shared.merge_passes.fetch_add(1, Ordering::AcqRel);
        }
        result
    };
    if rows_written != scan.rows {
        return Err(
            io::Error::new(io::ErrorKind::InvalidData, "sort run row count changed").into(),
        );
    }
    bytes_written = bytes_written.saturating_add(data_bytes);
    index.finish_output(bytes_written, scan.maximum_width);
    shared.bytes_written.store(bytes_written, Ordering::Release);
    Ok(Some(BuiltSortOutput {
        rows: scan.rows,
        bytes_written,
        verification,
        index,
        in_memory_fast_path,
    }))
}

/// Serialize a complete in-memory sort entry in the shared spill format.
#[cfg(test)]
fn write_entry(writer: &mut BufWriter<File>, entry: &RunEntry) -> Result<u64, QuarryError> {
    write_entry_parts(writer, &entry.key, &entry.record, entry.ordinal)
}

/// Serialize a merge entry without allocating another combined payload.
fn write_entry_parts(
    writer: &mut BufWriter<File>,
    key: &[u8],
    record: &[u8],
    ordinal: u64,
) -> Result<u64, QuarryError> {
    Ok(spill::write_frame(writer, key, record, ordinal)?)
}

/// Retain sort diagnostics while sharing operation-independent frame validation.
fn frame_error(error: FrameReadError) -> QuarryError {
    match error {
        FrameReadError::Io(error) => error.into(),
        FrameReadError::KeyLength => {
            io::Error::new(io::ErrorKind::InvalidData, "invalid sort key length").into()
        }
        FrameReadError::RecordLength => {
            io::Error::new(io::ErrorKind::InvalidData, "invalid sort record length").into()
        }
    }
}

/// Keep operation-specific key limits and diagnostics with the sort contract.
fn read_head(
    reader: &mut BufReader<File>,
    max_record_bytes: usize,
) -> Result<Option<RunHead>, QuarryError> {
    spill::read_head(
        reader,
        FrameLimits {
            max_key_bytes: maximum_sort_key_bytes(max_record_bytes),
            max_record_bytes,
        },
    )
    .map_err(frame_error)
}

/// Read one bounded payload after its head, without retaining other run records.
fn read_record(
    reader: &mut BufReader<File>,
    length: usize,
    max_record_bytes: usize,
) -> Result<Vec<u8>, QuarryError> {
    spill::read_record(reader, length, max_record_bytes).map_err(frame_error)
}

fn open_run_readers(paths: &[SpillFile]) -> Result<Vec<BufReader<File>>, QuarryError> {
    paths
        .iter()
        .map(|path| path.open().map(BufReader::new).map_err(Into::into))
        .collect()
}

fn seed_heap(
    readers: &mut [BufReader<File>],
    direction: SortDirection,
    max_record_bytes: usize,
    shared: &SharedState,
) -> Result<Option<BinaryHeap<HeapEntry>>, QuarryError> {
    let mut heap = BinaryHeap::with_capacity(readers.len());
    for (run_index, reader) in readers.iter_mut().enumerate() {
        if shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(None);
        }
        if let Some(head) = read_head(reader, max_record_bytes)? {
            if shared.cancel_requested.load(Ordering::Acquire) {
                return Ok(None);
            }
            heap.push(HeapEntry {
                head,
                run_index,
                direction,
            });
        }
    }
    Ok(Some(heap))
}

fn merge_runs_to_run_with_dedup(
    paths: &[SpillFile],
    mut writer: BufWriter<File>,
    direction: SortDirection,
    max_record_bytes: usize,
    shared: &SharedState,
    dedup_counter: Option<&AtomicU64>,
    comparator: DedupComparator,
) -> Result<bool, QuarryError> {
    debug_assert!(dedup_counter.is_none() || direction == SortDirection::Ascending);
    let mut readers = open_run_readers(paths)?;
    let Some(mut heap) = seed_heap(&mut readers, direction, max_record_bytes, shared)? else {
        return Ok(false);
    };
    let mut previous_key: Option<Vec<u8>> = None;
    let mut bucket_survivors: Vec<Vec<u8>> = Vec::new();
    while let Some(item) = heap.pop() {
        if shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(false);
        }
        let run_index = item.run_index;
        let same_key = previous_key.as_deref() == Some(item.head.key.as_slice());
        if let Some(counter) = dedup_counter
            && same_key
        {
            match comparator {
                DedupComparator::KeyOnly => {
                    readers[run_index].seek_relative(item.head.record_len as i64)?;
                    counter.fetch_add(1, Ordering::AcqRel);
                }
                DedupComparator::AllFields {
                    delimiter,
                    case_sensitivity,
                } => {
                    let record = read_record(
                        &mut readers[run_index],
                        item.head.record_len,
                        max_record_bytes,
                    )?;
                    if shared.cancel_requested.load(Ordering::Acquire) {
                        return Ok(false);
                    }
                    let mut is_dup = false;
                    for prev in &bucket_survivors {
                        if duplicate::records_equal_all_fields(
                            prev,
                            &record,
                            delimiter,
                            case_sensitivity,
                        )? {
                            is_dup = true;
                            break;
                        }
                    }
                    if is_dup {
                        counter.fetch_add(1, Ordering::AcqRel);
                    } else {
                        let bytes = write_entry_parts(
                            &mut writer,
                            &item.head.key,
                            &record,
                            item.head.ordinal,
                        )?;
                        shared.add_temporary_bytes(bytes);
                        bucket_survivors.push(record);
                    }
                }
            }
        } else {
            // Release any prior bucket's retained records before reading the next record so
            // peak memory never holds two max-size records simultaneously.
            if !bucket_survivors.is_empty() {
                bucket_survivors.clear();
                bucket_survivors.shrink_to(0);
            }
            let record = read_record(
                &mut readers[run_index],
                item.head.record_len,
                max_record_bytes,
            )?;
            if shared.cancel_requested.load(Ordering::Acquire) {
                return Ok(false);
            }
            let bytes = write_entry_parts(&mut writer, &item.head.key, &record, item.head.ordinal)?;
            shared.add_temporary_bytes(bytes);
            if dedup_counter.is_some() {
                previous_key = Some(item.head.key);
                if matches!(comparator, DedupComparator::AllFields { .. }) {
                    bucket_survivors.push(record);
                }
            }
        }
        if let Some(head) = read_head(&mut readers[run_index], max_record_bytes)? {
            heap.push(HeapEntry {
                head,
                run_index,
                direction,
            });
        }
    }
    writer.flush()?;
    Ok(true)
}

struct PendingOutputEntry {
    key: Vec<u8>,
    record: Vec<u8>,
    ordinal: u64,
}

#[allow(clippy::too_many_arguments)]
fn merge_runs_to_output(
    paths: &[SpillFile],
    output: &mut ExportTarget,
    direction: SortDirection,
    preferred_ending: &[u8],
    expected_records: RecordMultisetFingerprint,
    max_record_bytes: usize,
    prior_bytes_written: u64,
    first_record_prefix_bytes: u64,
    shared: &SharedState,
    output_index: Option<&mut StructuralIndex>,
) -> Result<Option<(u64, u64, SortVerification)>, QuarryError> {
    let mut readers = open_run_readers(paths)?;
    let Some(mut heap) = seed_heap(&mut readers, direction, max_record_bytes, shared)? else {
        return Ok(None);
    };
    let mut writer = parallel::VerifiedOutputWriter::new(
        output,
        preferred_ending,
        expected_records,
        max_record_bytes,
        prior_bytes_written,
        first_record_prefix_bytes,
        shared,
        output_index,
    );
    while let Some(item) = heap.pop() {
        if shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(None);
        }
        writer.flush_previous_before(&item.head.key, item.head.ordinal)?;
        if shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(None);
        }
        let record = read_record(
            &mut readers[item.run_index],
            item.head.record_len,
            max_record_bytes,
        )?;
        let run_index = item.run_index;
        writer.set_pending(item.head.key, record, item.head.ordinal);
        if let Some(head) = read_head(&mut readers[run_index], max_record_bytes)? {
            heap.push(HeapEntry {
                head,
                run_index,
                direction,
            });
        }
    }
    Ok(Some(writer.finish()?))
}

fn write_verified_output_entry(
    output: &mut ExportTarget,
    entry: PendingOutputEntry,
    inserted_ending: &[u8],
    record_prefix_bytes: u64,
    verifier: &mut OutputVerifier,
    shared: &SharedState,
) -> Result<u64, QuarryError> {
    let PendingOutputEntry { record, .. } = entry;
    let encoded_length = (output.output_encoding().encoded_len(&record)? as u64)
        .saturating_add(output.output_encoding().encoded_len(inserted_ending)? as u64)
        .saturating_add(record_prefix_bytes);
    if encoded_length > output.record_limit() as u64 {
        return Err(QuarryError::RecordTooLarge {
            limit: output.record_limit(),
        });
    }
    let before = output.bytes_written();
    write_output(output, &record, shared)?;
    if !inserted_ending.is_empty() {
        write_output(output, inserted_ending, shared)?;
    }
    verifier.observe(&record, inserted_ending)?;
    Ok(output.bytes_written().saturating_sub(before))
}

fn write_output(
    output: &mut ExportTarget,
    bytes: &[u8],
    shared: &SharedState,
) -> Result<(), QuarryError> {
    let before = output.bytes_written();
    output.write_all(bytes)?;
    shared.add_temporary_bytes(output.bytes_written().saturating_sub(before));
    Ok(())
}

fn record_ending(record: &[u8]) -> &[u8] {
    if record.ends_with(b"\r\n") {
        b"\r\n"
    } else if record.ends_with(b"\n") {
        b"\n"
    } else {
        b""
    }
}

pub(crate) fn serialize_fields(
    fields: &[impl AsRef<[u8]>],
    delimiter: u8,
    ending: &[u8],
    max_record_bytes: usize,
) -> Result<Vec<u8>, QuarryError> {
    let serialized_len = fields.iter().enumerate().fold(
        ending.len().saturating_add(fields.len().saturating_sub(1)),
        |length, (column, field)| {
            let field = field.as_ref();
            length.saturating_add(delimited_field_len(
                field,
                delimiter,
                column == 0 && field.starts_with(UTF8_BOM)
                    || fields.len() == 1 && field.is_empty() && ending.is_empty(),
            ))
        },
    );
    if serialized_len > max_record_bytes {
        return Err(QuarryError::RecordTooLarge {
            limit: max_record_bytes,
        });
    }
    let mut output = Vec::with_capacity(serialized_len);
    for (column, field) in fields.iter().enumerate() {
        let field = field.as_ref();
        if column > 0 {
            output.push(delimiter);
        }
        write_delimited_field(
            &mut output,
            field,
            delimiter,
            column == 0 && field.starts_with(UTF8_BOM)
                || fields.len() == 1 && field.is_empty() && ending.is_empty(),
        );
    }
    output.extend_from_slice(ending);
    Ok(output)
}

fn delimited_field_len(field: &[u8], delimiter: u8, force_quotes: bool) -> usize {
    let quotes = field.iter().filter(|byte| **byte == b'"').count();
    if force_quotes
        || quotes > 0
        || field
            .iter()
            .any(|byte| matches!(*byte, b'\r' | b'\n') || *byte == delimiter)
    {
        field.len().saturating_add(quotes).saturating_add(2)
    } else {
        field.len()
    }
}

fn write_delimited_field(output: &mut Vec<u8>, field: &[u8], delimiter: u8, force_quotes: bool) {
    let needs_quotes = force_quotes
        || field
            .iter()
            .any(|byte| matches!(*byte, b'"' | b'\r' | b'\n') || *byte == delimiter);
    if !needs_quotes {
        output.extend_from_slice(field);
        return;
    }
    output.push(b'"');
    for byte in field {
        output.push(*byte);
        if *byte == b'"' {
            output.push(b'"');
        }
    }
    output.push(b'"');
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{HeaderMode, OpenOptions as QuarryOpenOptions};

    static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

    fn case() -> PathBuf {
        let id = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("quarry-sort-test-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        path
    }

    fn session(path: &Path, header_mode: HeaderMode) -> Session {
        Session::open(
            path,
            QuarryOpenOptions {
                rows: 2,
                delimiter: Some(b','),
                header_mode,
                sample_bytes: 64,
                bootstrap_limit: 1024 * 1024,
                header_offset_rows: 0,
            },
        )
        .unwrap()
    }

    /// Exercise production sorting under custom budgets, including forced multi-pass merges.
    fn start_custom(
        session: &Session,
        header_renames: BTreeMap<usize, Vec<u8>>,
        cell_edits: BTreeMap<(u64, usize), Vec<u8>>,
        spec: impl Into<SortPlan>,
        destination: &Path,
        config: SortConfig,
    ) -> SortJob {
        SortJob::start(
            session.path.clone(),
            session.file_size,
            session.dialect.delimiter,
            session.dialect.has_header,
            header_renames,
            cell_edits,
            spec,
            destination.to_path_buf(),
            session.source_stamp.clone(),
            config,
            session.completed_record_count(),
        )
        .unwrap()
    }

    fn wait_done(job: &SortJob) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !job.progress().done {
            assert!(Instant::now() < deadline, "sort did not finish");
            thread::yield_now();
        }
    }

    #[test]
    fn completed_index_skips_preparation_scan_with_source_and_dialect_guards() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.csv");
        let contents = b"key,id\nb,1\n\"a\nx\",2\na,3";
        fs::write(&source, contents).unwrap();
        let mut indexed = session(&source, HeaderMode::FirstRow);
        indexed
            .start_indexing(crate::IndexConfig::default())
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(indexed.completed_record_count(), Some(4));
        indexed.dialect.delimiter = b'\t';
        assert_eq!(indexed.completed_record_count(), None);
        indexed.dialect.delimiter = b',';
        indexed.file_size += 1;
        assert_eq!(indexed.completed_record_count(), None);
        indexed.file_size -= 1;

        let unindexed = session(&source, HeaderMode::FirstRow);
        assert_eq!(unindexed.completed_record_count(), None);
        let spec = SortSpec {
            column: 0,
            mode: SortMode::Text,
            direction: SortDirection::Ascending,
            case_sensitivity: CaseSensitivity::Sensitive,
        };
        assert!(
            SharedState::new(contents.len() as u64)
                .preparing
                .load(Ordering::Acquire)
        );
        for (name, session, expected_preparation_bytes) in [
            ("indexed", &indexed, 0),
            ("unindexed", &unindexed, contents.len() as u64),
        ] {
            for separate_temp in [false, true] {
                let destination = directory.path().join(format!("{name}-{separate_temp}.csv"));
                let job = if separate_temp {
                    session.start_create_sorted_working_copy_with_temp_directory(
                        BTreeMap::new(),
                        BTreeMap::new(),
                        spec,
                        &destination,
                        directory.path(),
                    )
                } else {
                    session.start_create_sorted_working_copy(
                        BTreeMap::new(),
                        BTreeMap::new(),
                        spec,
                        &destination,
                    )
                }
                .unwrap();
                wait_done(&job);
                let progress = job.progress();
                assert!(!progress.preparing);
                assert_eq!(
                    progress.preparation_bytes_scanned,
                    expected_preparation_bytes
                );
                assert_eq!(progress.bytes_scanned, contents.len() as u64);
                assert!(matches!(job.wait().unwrap(), SortOutcome::Complete(_)));
                assert_eq!(
                    fs::read(&destination).unwrap(),
                    b"key,id\na,3\n\"a\nx\",2\nb,1\n"
                );
            }
        }
        fs::write(&source, b"key,id\nexternal,change\n").unwrap();
        let destination = directory.path().join("stale.csv");
        assert!(matches!(
            indexed.start_create_sorted_working_copy(
                BTreeMap::new(),
                BTreeMap::new(),
                spec,
                &destination,
            ),
            Err(QuarryError::SourceChanged)
        ));
        assert!(!destination.exists());
        assert!(sort_artifacts(directory.path()).is_empty());
    }

    #[test]
    fn ready_sort_handoff_rejects_conflicts_and_cancellation() {
        for cancel in [false, true] {
            let directory = case();
            let source = directory.join("source.csv");
            let destination = directory.join("sorted.csv");
            fs::write(&source, b"key\nb\na\n").unwrap();
            let session = session(&source, HeaderMode::FirstRow);
            session
                .start_indexing(crate::IndexConfig::default())
                .unwrap()
                .wait()
                .unwrap();
            let job = session
                .start_create_sorted_working_copy(
                    BTreeMap::new(),
                    BTreeMap::new(),
                    SortSpec {
                        column: 0,
                        mode: SortMode::Text,
                        direction: SortDirection::Ascending,
                        case_sensitivity: CaseSensitivity::Sensitive,
                    },
                    &destination,
                )
                .unwrap();
            wait_done(&job);
            assert_eq!(job.progress().preparation_bytes_scanned, 0);
            assert!(!destination.exists());
            if cancel {
                job.cancel();
                assert_eq!(job.wait().unwrap(), SortOutcome::Cancelled);
                assert!(!destination.exists());
            } else {
                fs::write(&destination, b"unrelated replacement").unwrap();
                assert!(matches!(
                    job.wait(),
                    Err(QuarryError::ExportDestinationExists)
                ));
                assert_eq!(fs::read(&destination).unwrap(), b"unrelated replacement");
            }
            assert_eq!(fs::read(&source).unwrap(), b"key\nb\na\n");
            assert!(sort_artifacts(&directory).is_empty());
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn output_indexes_match_fresh_scans_for_record_boundaries_and_checkpoints() {
        let mut cases = vec![
            (b"".to_vec(), HeaderMode::NoHeader),
            (UTF8_BOM.to_vec(), HeaderMode::NoHeader),
            (b"key".to_vec(), HeaderMode::FirstRow),
            (b"\xEF\xBB\xBFkey\r\n".to_vec(), HeaderMode::FirstRow),
            (b"\n".to_vec(), HeaderMode::NoHeader),
            (
                b"\xEF\xBB\xBF\"b\nline\",2\r\na,1".to_vec(),
                HeaderMode::NoHeader,
            ),
            (b"key,id\r\nb,2\r\na,1".to_vec(), HeaderMode::FirstRow),
            (b"key,id\nb\rc,2\na,1\n".to_vec(), HeaderMode::FirstRow),
        ];
        cases.push((b"key\nb\na,late,,tail".to_vec(), HeaderMode::FirstRow));
        let mut many_rows = b"key,value\n".to_vec();
        for row in (0..8_200).rev() {
            many_rows.extend_from_slice(format!("{row:04},\"line\n{row}\"\n").as_bytes());
        }
        cases.push((many_rows, HeaderMode::FirstRow));
        for (contents, header_mode) in cases {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("source.csv");
            let destination = directory.path().join("sorted.csv");
            fs::write(&source, contents).unwrap();
            let source_session = session(&source, header_mode);
            let outcome = source_session
                .start_create_sorted_working_copy(
                    BTreeMap::new(),
                    BTreeMap::new(),
                    SortSpec {
                        column: 0,
                        mode: SortMode::Text,
                        direction: SortDirection::Ascending,
                        case_sensitivity: CaseSensitivity::Sensitive,
                    },
                    &destination,
                )
                .unwrap()
                .wait()
                .unwrap();
            let SortOutcome::Complete(summary) = outcome else {
                panic!("sort cancelled")
            };
            let Some(completed) = summary.output_index else {
                #[cfg(target_os = "macos")]
                panic!("local macOS publication must retain index provenance");
                #[cfg(not(target_os = "macos"))]
                continue;
            };
            let sorted = session(&destination, header_mode);
            let index = sorted.adopt_completed_index(completed).unwrap();
            assert_eq!(sorted.completed_record_count(), Some(index.indexed_rows()));
            assert_eq!(index.indexed_bytes(), sorted.file_size);
            assert!(index.memory_bytes() <= IndexConfig::default().memory_budget_bytes);
            let fresh = sorted
                .start_indexing(IndexConfig::default())
                .unwrap()
                .wait()
                .unwrap();
            assert_eq!(index, fresh);
            if index.indexed_rows() > 0 {
                for row in [0, index.indexed_rows() / 2, index.indexed_rows() - 1] {
                    assert_eq!(
                        sorted.read_rows(&index, row, 1).unwrap(),
                        sorted.read_rows(&fresh, row, 1).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn output_index_adoption_rejects_other_files_dialects_and_later_changes() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.csv");
        let destination = directory.path().join("sorted.csv");
        fs::write(&source, b"key\nb\na\n").unwrap();
        let job = session(&source, HeaderMode::FirstRow)
            .start_create_sorted_working_copy(
                BTreeMap::new(),
                BTreeMap::new(),
                SortSpec {
                    column: 0,
                    mode: SortMode::Text,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                },
                &destination,
            )
            .unwrap();
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("sort cancelled")
        };
        let Some(completed) = summary.output_index else {
            #[cfg(target_os = "macos")]
            panic!("local macOS publication must retain index provenance");
            #[cfg(not(target_os = "macos"))]
            return;
        };
        let mut sorted = session(&destination, HeaderMode::FirstRow);
        sorted.dialect.delimiter = b'\t';
        assert!(matches!(
            sorted.adopt_completed_index(completed.clone()),
            Err(QuarryError::InvalidOption(_))
        ));
        sorted.dialect.delimiter = b',';
        sorted.file_size += 1;
        assert!(matches!(
            sorted.adopt_completed_index(completed.clone()),
            Err(QuarryError::SourceChanged)
        ));
        sorted.file_size -= 1;
        let other = directory.path().join("other.csv");
        fs::copy(&destination, &other).unwrap();
        assert!(matches!(
            session(&other, HeaderMode::FirstRow).adopt_completed_index(completed.clone()),
            Err(QuarryError::SourceChanged)
        ));
        fs::write(&destination, b"key\nc\nd\n").unwrap();
        assert!(matches!(
            sorted.adopt_completed_index(completed.clone()),
            Err(QuarryError::SourceChanged)
        ));
        assert_eq!(sorted.completed_record_count(), None);
        assert!(matches!(
            session(&destination, HeaderMode::FirstRow).adopt_completed_index(completed),
            Err(QuarryError::SourceChanged)
        ));
    }

    fn sort_artifacts(directory: &Path) -> Vec<PathBuf> {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with(".quarry-sort-") || name.starts_with(".quarry-export-")
                })
            })
            .collect()
    }

    fn tiny_config() -> SortConfig {
        SortConfig {
            chunk_bytes: 3,
            max_record_bytes: DEFAULT_MAX_RECORD_BYTES,
            run_memory_bytes: 40,
            merge_fan_in: 2,
            encoding: Encoding::Utf8,
            header_offset_rows: 0,
        }
    }

    fn number_spec(direction: SortDirection) -> SortSpec {
        SortSpec {
            column: 1,
            mode: SortMode::Number,
            direction,
            case_sensitivity: CaseSensitivity::Sensitive,
        }
    }

    #[test]
    fn count_sorts_use_unicode_decoded_text_edits_and_stable_ties() {
        let directory = case();
        let source = directory.join("source.csv");
        let rows = [
            "a,é\n",
            "b,😀\n",
            "c,e\u{301}\n",
            "d,a b\n",
            "e,\n",
            "f\n",
            "g,  \t\n",
            "h,\"one\n two\"\n",
            "i,z\u{2003}y\n",
            "j,old\n",
        ];
        let source_bytes = format!("id,value\n{}", rows.concat());
        fs::write(&source, &source_bytes).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        for (mode, direction, expected_order) in [
            (
                SortMode::CharacterCount,
                SortDirection::Ascending,
                "efabcdgijh",
            ),
            (
                SortMode::CharacterCount,
                SortDirection::Descending,
                "hjdgicabef",
            ),
            (SortMode::WordCount, SortDirection::Ascending, "efgabcdhij"),
            (SortMode::WordCount, SortDirection::Descending, "dhijabcefg"),
        ] {
            let destination = directory.join(format!("{mode:?}-{direction:?}.csv"));
            let job = start_custom(
                &source_session,
                BTreeMap::new(),
                BTreeMap::from([((10, 1), "猫 dog".as_bytes().to_vec())]),
                SortSpec {
                    mode,
                    ..number_spec(direction)
                },
                &destination,
                SortConfig {
                    run_memory_bytes: 1,
                    ..tiny_config()
                },
            );
            wait_done(&job);
            let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                panic!("sort unexpectedly cancelled");
            };
            let expected = format!(
                "id,value\n{}",
                expected_order
                    .bytes()
                    .map(|id| {
                        if id == b'j' {
                            "j,猫 dog\n"
                        } else {
                            rows[(id - b'a') as usize]
                        }
                    })
                    .collect::<String>()
            );
            assert_eq!(
                fs::read(&destination).unwrap(),
                expected.as_bytes(),
                "{mode:?} {direction:?}"
            );
            assert!(summary.merge_passes > 2);
            assert!(summary.stable_ties_verified && summary.record_multiset_verified);
            assert!(sort_artifacts(&directory).is_empty());
        }
        assert_eq!(fs::read(&source).unwrap(), source_bytes.as_bytes());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn count_sorts_reject_invalid_utf8_with_data_coordinates_and_cleanup() {
        for mode in [SortMode::CharacterCount, SortMode::WordCount] {
            let directory = case();
            let source = directory.join("source.csv");
            let destination = directory.join("sorted.csv");
            let source_bytes = b"id,value,other\na,word,\xff\nb,words,\xff\nc,\xff,x\n";
            fs::write(&source, source_bytes).unwrap();
            let source_session = session(&source, HeaderMode::FirstRow);
            let job = start_custom(
                &source_session,
                BTreeMap::new(),
                BTreeMap::new(),
                SortSpec {
                    mode,
                    ..number_spec(SortDirection::Ascending)
                },
                &destination,
                SortConfig {
                    run_memory_bytes: 1,
                    ..tiny_config()
                },
            );
            wait_done(&job);
            assert!(job.progress().runs_created > 0);
            assert_eq!(
                job.error().unwrap(),
                "Cannot count text at data row 3, column 2: expected valid UTF-8 text."
            );
            assert!(matches!(
                job.wait(),
                Err(QuarryError::InvalidUtf8SortValue {
                    data_row: 3,
                    column: 2
                })
            ));
            assert!(!destination.exists());
            assert!(sort_artifacts(&directory).is_empty());
            assert_eq!(fs::read(&source).unwrap(), source_bytes);
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn date_time_sort_spills_preserves_whole_rows_edits_and_equal_instants() {
        let directory = case();
        let source = directory.join("dates.csv");
        let rows = [
            "a,2027-01-01T00:00:00Z,edited\n",
            "b,2026-03-04T09:30:00+02:00,\"猫,one\"\n",
            "c,2026-03-04T07:30:00.000000000Z,\"line\n two\"\n",
            "d,2026-03-04T07:30:00.000000001Z,later\n",
            "e,,blank\n",
            "f\n",
        ];
        let original = format!("id,time,note\n{}", rows.concat());
        fs::write(&source, &original).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        for (direction, order) in [
            (SortDirection::Ascending, "efabcd"),
            (SortDirection::Descending, "dbcaef"),
        ] {
            let destination = directory.join(format!("{direction:?}.csv"));
            let job = start_custom(
                &source_session,
                BTreeMap::from([(1, b"when".to_vec())]),
                BTreeMap::from([((1, 1), b"2025-01-01T00:00:00Z".to_vec())]),
                SortSpec {
                    mode: SortMode::DateTime {
                        format: DateTimeFormat::Rfc3339,
                    },
                    ..number_spec(direction)
                },
                &destination,
                SortConfig {
                    run_memory_bytes: 1,
                    ..tiny_config()
                },
            );
            wait_done(&job);
            let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                panic!("cancelled");
            };
            let expected = format!(
                "id,when,note\n{}",
                order
                    .bytes()
                    .map(|id| {
                        if id == b'a' {
                            "a,2025-01-01T00:00:00Z,edited\n"
                        } else {
                            rows[(id - b'a') as usize]
                        }
                    })
                    .collect::<String>()
            );
            assert_eq!(fs::read(&destination).unwrap(), expected.as_bytes());
            assert!(summary.merge_passes > 2);
            assert!(summary.stable_ties_verified && summary.record_multiset_verified);
            assert!(sort_artifacts(&directory).is_empty());
        }
        assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn invalid_date_after_spilling_reports_coordinates_and_preserves_source() {
        let directory = case();
        let source = directory.join("dates.csv");
        let destination = directory.join("sorted.csv");
        let original = b"id,time\na,2000-02-29\nb,2026-03-04\nc,1900-02-29\n";
        fs::write(&source, original).unwrap();
        let job = start_custom(
            &session(&source, HeaderMode::FirstRow),
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                mode: SortMode::DateTime {
                    format: DateTimeFormat::YearMonthDay,
                },
                ..number_spec(SortDirection::Ascending)
            },
            &destination,
            SortConfig {
                run_memory_bytes: 1,
                ..tiny_config()
            },
        );
        wait_done(&job);
        assert!(job.progress().runs_created > 0);
        let error = job.error().unwrap();
        assert!(
            error.contains("data row 3, column 2 using YYYY-MM-DD"),
            "{error}"
        );
        assert!(matches!(
            job.wait(),
            Err(QuarryError::InvalidDateTimeSortValue {
                data_row: 3,
                column: 2,
                ..
            })
        ));
        assert!(!destination.exists());
        assert!(sort_artifacts(&directory).is_empty());
        assert_eq!(fs::read(&source).unwrap(), original);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reverse_multipass_preserves_bom_header_edits_and_record_boundaries() {
        for header_mode in [HeaderMode::FirstRow, HeaderMode::NoHeader] {
            let directory = case();
            let source = directory.join("source.csv");
            let destination = directory.join("reversed.csv");
            let has_header = header_mode == HeaderMode::FirstRow;
            let mut source_bytes = UTF8_BOM.to_vec();
            if has_header {
                source_bytes.extend_from_slice(b"id,value\r\n");
            }
            source_bytes.extend_from_slice(b"a,\xff\r\nb,\"two\r\nlines\"\r\nc,same\r\nd,same");
            fs::write(&source, &source_bytes).unwrap();
            let source_session = session(&source, header_mode);
            let job = start_custom(
                &source_session,
                if has_header {
                    BTreeMap::from([(0, b"ID".to_vec())])
                } else {
                    BTreeMap::new()
                },
                BTreeMap::from([((1 + u64::from(has_header), 0), b"B".to_vec())]),
                SortSpec {
                    mode: SortMode::Reverse,
                    column: usize::MAX,
                    ..number_spec(SortDirection::Ascending)
                },
                &destination,
                SortConfig {
                    run_memory_bytes: 1,
                    ..tiny_config()
                },
            );
            wait_done(&job);
            let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                panic!("sort unexpectedly cancelled");
            };
            let mut expected = UTF8_BOM.to_vec();
            if has_header {
                expected.extend_from_slice(b"ID,value\r\n");
            }
            expected.extend_from_slice(b"d,same\r\nc,same\r\nB,\"two\r\nlines\"\r\na,\xff\r\n");
            assert_eq!(fs::read(&destination).unwrap(), expected);
            assert_eq!(fs::read(&source).unwrap(), source_bytes);
            assert_eq!(summary.rows_sorted, 4);
            assert_eq!(summary.header_rows, u64::from(has_header));
            assert!(summary.merge_passes > 1);
            assert!(summary.stable_ties_verified && summary.record_multiset_verified);
            assert!(sort_artifacts(&directory).is_empty());
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn seeded_shuffle_is_a_repeatable_multipass_permutation() {
        let directory = case();
        let source = directory.join("source.csv");
        let rows = (0..64).map(|id| format!("{id},same\n")).collect::<Vec<_>>();
        let source_bytes = format!("id,value\n{}", rows.concat());
        fs::write(&source, &source_bytes).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        let mut outputs = Vec::new();
        for (attempt, seed) in [17, 17, 18].into_iter().enumerate() {
            let destination = directory.join(format!("shuffle-{attempt}.csv"));
            let job = start_custom(
                &source_session,
                BTreeMap::new(),
                BTreeMap::new(),
                SortSpec {
                    mode: SortMode::Shuffle { seed },
                    column: usize::MAX,
                    ..number_spec(SortDirection::Ascending)
                },
                &destination,
                SortConfig {
                    run_memory_bytes: 1,
                    ..tiny_config()
                },
            );
            wait_done(&job);
            let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                panic!("sort unexpectedly cancelled");
            };
            let output = fs::read_to_string(&destination).unwrap();
            let mut actual_rows = output.lines().skip(1).collect::<Vec<_>>();
            actual_rows.sort_unstable();
            let mut expected_rows = rows.iter().map(|row| row.trim_end()).collect::<Vec<_>>();
            expected_rows.sort_unstable();
            assert_eq!(actual_rows, expected_rows);
            assert!(output.starts_with("id,value\n"));
            assert!(summary.merge_passes > 2);
            assert!(summary.stable_ties_verified && summary.record_multiset_verified);
            assert!(
                summary.peak_temporary_bytes
                    <= estimate_sort_temporary_bytes(source_bytes.len() as u64, rows.len() as u64)
            );
            assert!(sort_artifacts(&directory).is_empty());
            outputs.push(output);
        }
        assert_eq!(outputs[0], outputs[1]);
        assert_ne!(outputs[0], outputs[2]);
        assert_ne!(outputs[0], source_bytes);
        assert_eq!(fs::read(&source).unwrap(), source_bytes.as_bytes());
        for mode in [SortMode::shuffle(), SortMode::Reverse] {
            assert!(!mode.uses_column());
            let destination = directory.join("invalid-direction.csv");
            let result = source_session.start_create_sorted_working_copy(
                BTreeMap::new(),
                BTreeMap::new(),
                SortSpec {
                    mode,
                    ..number_spec(SortDirection::Descending)
                },
                &destination,
            );
            assert!(matches!(
                result,
                Err(QuarryError::InvalidOption(
                    "Shuffle and Reverse do not accept a sort direction"
                ))
            ));
            assert!(!destination.exists());
            assert!(sort_artifacts(&directory).is_empty());
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn numeric_keys_are_exact_canonical_and_bounded() {
        let spec = number_spec(SortDirection::Ascending);
        for equivalents in [
            ["2", "02", "2.0", "+2e0", "  200e-2\t"],
            ["0", "-0", "+0.00", "0e1000000", "0e-1000000"],
            ["-0.01", "-.01", "-1e-2", "-0.0100", "-00001E-2"],
        ] {
            let expected = spec.key(equivalents[0].as_bytes(), 0).unwrap();
            for value in equivalents {
                assert_eq!(spec.key(value.as_bytes(), 0).unwrap(), expected, "{value}");
            }
        }
        let ascending = [
            "",
            "-1e1000000",
            "-9007199254740993",
            "-9007199254740992",
            "-10",
            "-1.01",
            "-1",
            "-.01",
            "-1e-1000000",
            "0",
            "1e-1000000",
            ".01",
            "1.",
            "1.00000000000000000001",
            "1.00000000000000000002",
            "2",
            "10",
            "9007199254740992",
            "9007199254740993",
            "1e1000000",
        ];
        for pair in ascending.windows(2) {
            assert!(
                spec.key(pair[0].as_bytes(), 0).unwrap() < spec.key(pair[1].as_bytes(), 0).unwrap(),
                "{pair:?}"
            );
        }
        assert!(spec.key(b" \t\r\n", 0).unwrap().is_empty());
        assert_eq!(spec.key(b"1e1000000", 0).unwrap().len(), 11);
        for invalid in [
            "+",
            "-",
            ".",
            "1..2",
            "1 2",
            "1,000",
            "$2",
            "NaN",
            "inf",
            "-Infinity",
            "1e",
            "1e+",
            "1ee2",
            "1e1.5",
            "1e1000001",
            "1e-1000001",
            "1e999999999999999999999",
            "0e1000001",
            "\u{a0}2",
        ] {
            assert!(spec.key(invalid.as_bytes(), 0).is_err(), "{invalid}");
        }
        assert!(spec.key(b"\xff", 0).is_err());
        let long_number = vec![b'1'; 1024 * 1024];
        assert_eq!(
            spec.key(&long_number, 0).unwrap().len(),
            long_number.len() + NUMERIC_KEY_OVERHEAD
        );
    }

    #[test]
    fn numeric_multipass_sort_is_exact_stable_and_applies_sparse_edits() {
        let directory = case();
        let source = directory.join("source.csv");
        let rows = [
            "a,10\n",
            "b,2\n",
            "c,02\n",
            "d,2.0\n",
            "e,+2e0\n",
            "f,-0\n",
            "g,+0.00\n",
            "h,0e1000000\n",
            "i,9007199254740993\n",
            "j,9007199254740992\n",
            "k,-1.01\n",
            "l,-1\n",
            "m,-.01\n",
            "n,.01\n",
            "o,\n",
            "p, \t \n",
            "q\n",
            "r,replace me\n",
            "s,1e1000000\n",
            "t,1e-1000000\n",
            "u,-1e1000000\n",
            "v,-1e-1000000\n",
            "w,1.00000000000000000001\n",
            "x,1.00000000000000000002\n",
            "y,1.0\n",
        ];
        let source_bytes = format!("\u{feff}id,key\n{}", rows.concat());
        fs::write(&source, &source_bytes).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        for (direction, expected_order) in [
            (SortDirection::Ascending, "opqurklmvfghtnywxbcdeajis"),
            (SortDirection::Descending, "sijabcdexwyntfghvmlkruopq"),
        ] {
            let destination = directory.join(format!("{direction:?}.csv"));
            let job = start_custom(
                &source_session,
                BTreeMap::from([(0, b"ID".to_vec())]),
                BTreeMap::from([((18, 1), b"-2.5".to_vec())]),
                number_spec(direction),
                &destination,
                SortConfig {
                    run_memory_bytes: 1,
                    ..tiny_config()
                },
            );
            wait_done(&job);
            let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                panic!("sort unexpectedly cancelled");
            };
            let expected = format!(
                "\u{feff}ID,key\n{}",
                expected_order
                    .bytes()
                    .map(|id| {
                        if id == b'r' {
                            "r,-2.5\n"
                        } else {
                            rows[(id - b'a') as usize]
                        }
                    })
                    .collect::<String>()
            );
            assert_eq!(
                fs::read(&destination).unwrap(),
                expected.as_bytes(),
                "{direction:?}"
            );
            assert_eq!(summary.rows_sorted, rows.len() as u64);
            assert!(summary.merge_passes > 2);
            assert!(summary.stable_ties_verified);
            assert!(summary.record_multiset_verified);
            assert!(
                summary.peak_temporary_bytes
                    <= estimate_sort_temporary_bytes(source_bytes.len() as u64, rows.len() as u64)
            );
            assert!(sort_artifacts(&directory).is_empty());
        }
        assert_eq!(fs::read(&source).unwrap(), source_bytes.as_bytes());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn invalid_numeric_edits_report_data_coordinates_and_remove_sort_artifacts() {
        for header_mode in [HeaderMode::FirstRow, HeaderMode::NoHeader] {
            let directory = case();
            let source = directory.join("source.csv");
            let destination = directory.join("sorted.csv");
            let header = if header_mode == HeaderMode::FirstRow {
                "id,key\n"
            } else {
                ""
            };
            let source_bytes = format!("{header}a,3\nb,2\nc,1\n");
            fs::write(&source, &source_bytes).unwrap();
            let source_session = session(&source, header_mode);
            let job = start_custom(
                &source_session,
                BTreeMap::new(),
                BTreeMap::from([((2 + u64::from(!header.is_empty()), 1), b"ten".to_vec())]),
                number_spec(SortDirection::Ascending),
                &destination,
                SortConfig {
                    run_memory_bytes: 1,
                    ..tiny_config()
                },
            );
            wait_done(&job);
            assert!(job.progress().runs_created > 0);
            assert_eq!(
                job.error().unwrap(),
                "Cannot sort as Number at data row 3, column 2: expected a number (for example -12.5 or 1e3)."
            );
            assert!(matches!(
                job.wait(),
                Err(QuarryError::InvalidNumericSortValue {
                    data_row: 3,
                    column: 2
                })
            ));
            assert!(!destination.exists());
            assert!(sort_artifacts(&directory).is_empty());
            assert_eq!(fs::read(&source).unwrap(), source_bytes.as_bytes());
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn numeric_merge_accepts_expanded_keys_and_rejects_oversized_run_keys() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        fs::write(&source, b"9\n1\n8\n2\n").unwrap();
        let source_session = session(&source, HeaderMode::NoHeader);
        let config = SortConfig {
            max_record_bytes: 2,
            run_memory_bytes: 1,
            ..tiny_config()
        };
        let job = start_custom(
            &source_session,
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                column: 0,
                ..number_spec(SortDirection::Ascending)
            },
            &destination,
            config,
        );
        wait_done(&job);
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("sort unexpectedly cancelled");
        };
        assert_eq!(fs::read(&destination).unwrap(), b"1\n2\n8\n9\n");
        assert!(summary.merge_passes > 1);
        assert!(summary.peak_temporary_bytes <= estimate_sort_temporary_bytes(8, 4));
        let workspace = RunWorkspace::create_in(output_parent(&destination), "sort").unwrap();
        let (path, mut writer) = workspace.create_run().unwrap();
        write_entry_parts(
            &mut writer,
            &vec![0; maximum_sort_key_bytes(config.max_record_bytes) + 1],
            b"1\n",
            0,
        )
        .unwrap();
        writer.flush().unwrap();
        let error = read_head(
            &mut BufReader::new(File::open(path).unwrap()),
            config.max_record_bytes,
        )
        .unwrap_err();
        assert!(error.to_string().contains("invalid sort key length"));
        workspace.cleanup().unwrap();
        assert!(sort_artifacts(&directory).is_empty());
        assert!(
            validate_config(SortConfig {
                max_record_bytes: DEFAULT_MAX_RECORD_BYTES + 1,
                ..tiny_config()
            })
            .is_err()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn case_insensitive_multipass_sort_keeps_equal_case_variants_stable() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let source_bytes = b"\xEF\xBB\xBFid,note,key\r\n1,\"first\nline\",B\r\n2,\"quoted \"\"value\"\"\",A\r\n3,ragged\r\n4,last,a";
        let expected = b"\xEF\xBB\xBFID,note,key\r\n3,ragged\r\n1,\"first\nline\",a\r\n2,\"changed,comma\",A\r\n4,last,a";
        fs::write(&source, source_bytes).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        let job = start_custom(
            &source_session,
            BTreeMap::from([(0, b"ID".to_vec())]),
            BTreeMap::from([((1, 2), b"a".to_vec()), ((2, 1), b"changed,comma".to_vec())]),
            SortSpec {
                mode: SortMode::Text,
                column: 2,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Insensitive,
            },
            &destination,
            tiny_config(),
        );

        wait_done(&job);
        let progress = job.progress();
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("sort unexpectedly cancelled");
        };
        assert_eq!(fs::read(&destination).unwrap(), expected);
        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(summary.rows_sorted, 4);
        assert!(summary.runs_created >= 6, "multipass merge was not forced");
        assert_eq!(summary.bytes_written, expected.len() as u64);
        assert_eq!(progress.bytes_written, summary.bytes_written);
        assert_eq!(progress.bytes_scanned, source_bytes.len() as u64);
        assert_eq!(progress.rows_sorted, 4);
        assert_eq!(summary.header_rows, 1);
        assert_eq!(progress.header_rows, summary.header_rows);
        assert_eq!(summary.merge_passes, 2);
        assert_eq!(progress.merge_passes, summary.merge_passes);
        assert_eq!(progress.peak_temporary_bytes, summary.peak_temporary_bytes);
        assert!(summary.peak_temporary_bytes > summary.bytes_written);
        assert!(summary.elapsed >= progress.elapsed);
        assert!(progress.cancellation_latency.is_none());
        assert!(summary.record_multiset_verified);
        assert!(summary.stable_ties_verified);
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn descending_sort_preserves_tie_order_bom_and_valid_record_boundaries() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let source_bytes = b"\xEF\xBB\xBFone,b\ntwo,a\nthree,b";
        let expected = b"\xEF\xBB\xBFone,b\nthree,b\ntwo,a\n";
        fs::write(&source, source_bytes).unwrap();
        let source_session = session(&source, HeaderMode::NoHeader);
        let mut config = tiny_config();
        config.run_memory_bytes = 1;
        let job = start_custom(
            &source_session,
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                mode: SortMode::Text,
                column: 1,
                direction: SortDirection::Descending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            &destination,
            config,
        );

        wait_done(&job);
        assert!(matches!(job.wait().unwrap(), SortOutcome::Complete(_)));
        assert_eq!(fs::read(&destination).unwrap(), expected);
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn quoted_multiline_keys_sort_by_decoded_value_and_keep_ties_stable() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let source_bytes = b"id,key\n1,\"z\nline\"\n2,\"a,comma\"\n3,\n4,\"z\nline\"\n";
        let expected = b"id,key\n3,\n2,\"a,comma\"\n1,\"z\nline\"\n4,\"z\nline\"\n";
        fs::write(&source, source_bytes).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        let job = start_custom(
            &source_session,
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                mode: SortMode::Text,
                column: 1,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            &destination,
            tiny_config(),
        );

        wait_done(&job);
        assert!(matches!(job.wait().unwrap(), SortOutcome::Complete(_)));
        assert_eq!(fs::read(&destination).unwrap(), expected);
        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn output_verifier_rejects_a_dropped_record_replaced_by_a_duplicate() {
        let mut expected = RecordMultisetFingerprint::default();
        for record in [b"alpha\n".as_slice(), b"bravo\n", b"charlie"] {
            expected.observe(record);
        }
        let mut verifier = OutputVerifier::new(expected);
        verifier.observe(b"alpha\n", b"").unwrap();
        verifier.observe(b"bravo\n", b"").unwrap();
        verifier.observe(b"bravo\n", b"").unwrap();

        let error = verifier.finish().unwrap_err();
        assert!(matches!(
            error,
            QuarryError::Io(ref error) if error.kind() == io::ErrorKind::InvalidData
        ));
        assert!(
            error
                .to_string()
                .contains("did not preserve the effective record multiset")
        );
    }

    #[test]
    fn output_verifier_allows_only_a_record_terminator_difference() {
        let mut expected = RecordMultisetFingerprint::default();
        expected.observe(b"unterminated");
        let mut verifier = OutputVerifier::new(expected);
        verifier.observe(b"unterminated", b"\r\n").unwrap();

        let verification = verifier.finish().unwrap();
        assert!(verification.record_multiset_verified);
        assert!(verification.stable_ties_verified);
    }

    #[test]
    fn adjacent_tie_verifier_rejects_reordered_equal_key_ordinals() {
        let mut verifier = OutputVerifier::new(RecordMultisetFingerprint::default());
        let error = verifier
            .verify_adjacent(b"same", 1, b"same", 0)
            .unwrap_err();
        assert!(matches!(
            error,
            QuarryError::Io(ref error) if error.kind() == io::ErrorKind::InvalidData
        ));
        assert!(error.to_string().contains("changed equal-key row order"));
    }

    #[test]
    fn output_verifier_rejects_a_missing_adjacency_check() {
        let mut expected = RecordMultisetFingerprint::default();
        expected.observe(b"first\n");
        expected.observe(b"second\n");
        let mut verifier = OutputVerifier::new(expected);
        verifier.observe(b"first\n", b"").unwrap();
        verifier.observe(b"second\n", b"").unwrap();

        let error = verifier.finish().unwrap_err();
        assert!(matches!(
            error,
            QuarryError::Io(ref error) if error.kind() == io::ErrorKind::InvalidData
        ));
        assert!(
            error
                .to_string()
                .contains("did not verify every adjacent row")
        );
    }

    #[test]
    fn initial_run_flush_cancellation_propagates_as_cancelled() {
        let directory = case();
        let destination = directory.join("sorted.csv");
        let workspace = RunWorkspace::create_in(output_parent(&destination), "sort").unwrap();
        let shared = SharedState::new(4);
        let header_renames = BTreeMap::new();
        let cell_edits = BTreeMap::new();
        let mut builder = InitialRunBuilder::new(
            b',',
            false,
            &header_renames,
            &cell_edits,
            SortSpec {
                mode: SortMode::Text,
                column: 0,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            false,
            SortConfig {
                run_memory_bytes: 1024,
                ..tiny_config()
            },
            &workspace,
            &shared,
        );
        assert_eq!(builder.process(b"b\n", 0).unwrap(), BuilderStep::Complete);
        assert_eq!(builder.process(b"a\n", 1).unwrap(), BuilderStep::Complete);
        shared.request_cancel();

        assert!(matches!(builder.finish(2).unwrap(), ScanOutcome::Cancelled));
        workspace.cleanup().unwrap();
        assert!(sort_artifacts(&directory).is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn initial_run_scan_reports_the_longest_decoded_key() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        fs::write(&source, b"id,key\n1,x\n2,\"long,key\"\n").unwrap();
        let mut source_file = File::open(&source).unwrap();
        let workspace = RunWorkspace::create_in(output_parent(&destination), "sort").unwrap();
        let shared = SharedState::new(fs::metadata(&source).unwrap().len());

        let outcome = create_initial_runs(
            &mut source_file,
            b',',
            true,
            &BTreeMap::new(),
            &BTreeMap::new(),
            SortSpec {
                mode: SortMode::Text,
                column: 1,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            false,
            SortConfig {
                run_memory_bytes: 1024,
                ..tiny_config()
            },
            &workspace,
            &shared,
        )
        .unwrap();
        let ScanOutcome::Complete(summary) = outcome else {
            panic!("scan unexpectedly cancelled");
        };
        assert_eq!(summary.max_key_bytes, b"long,key".len());

        workspace.cleanup().unwrap();
        assert!(sort_artifacts(&directory).is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cancellation_removes_private_output_and_all_sort_runs() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        fs::write(&source, b"value,key\n".repeat(100_000)).unwrap();
        let source_session = session(&source, HeaderMode::NoHeader);
        let job = start_custom(
            &source_session,
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                mode: SortMode::shuffle(),
                column: usize::MAX,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            &destination,
            SortConfig {
                chunk_bytes: 1,
                ..tiny_config()
            },
        );
        job.cancel();

        wait_done(&job);
        let progress = job.progress();
        let cancellation_latency = progress
            .cancellation_latency
            .expect("cancelled sort should report cancellation latency");
        assert!(progress.elapsed >= cancellation_latency);
        assert!(progress.done);
        assert!(progress.cancelled);
        assert_eq!(job.wait().unwrap(), SortOutcome::Cancelled);
        assert!(!destination.exists());
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn inserted_line_ending_cannot_exceed_the_output_record_limit() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        fs::write(&source, b"z\naaaa,a").unwrap();
        let source_session = session(&source, HeaderMode::NoHeader);
        let job = start_custom(
            &source_session,
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                mode: SortMode::Text,
                column: 0,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            &destination,
            SortConfig {
                chunk_bytes: 1,
                max_record_bytes: 6,
                run_memory_bytes: 1,
                merge_fan_in: 2,
                encoding: Encoding::Utf8,
                header_offset_rows: 0,
            },
        );

        wait_done(&job);
        assert!(matches!(
            job.wait(),
            Err(QuarryError::RecordTooLarge { limit: 6 })
        ));
        assert!(!destination.exists());
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn source_change_before_publication_discards_output_and_runs() {
        let directory = case();
        let source_path = directory.join("source.csv");
        let moved_source = directory.join("opened-source.csv");
        let destination = directory.join("sorted.csv");
        let source_bytes = b"id,key\n1,b\n2,a\n";
        fs::write(&source_path, source_bytes).unwrap();
        let source_session = session(&source_path, HeaderMode::FirstRow);
        let source = File::open(&source_path).unwrap();
        let output = ExportTarget::new_private_guarded(
            &source_path,
            destination.clone(),
            &source,
            source_session.source_stamp.clone(),
        )
        .unwrap();
        fs::rename(&source_path, &moved_source).unwrap();
        fs::write(&source_path, b"external,change\n").unwrap();
        let shared = Arc::new(SharedState::new(source_bytes.len() as u64));

        let result = run_sort(
            source,
            &source_path,
            &source_session.source_stamp,
            b',',
            true,
            crate::FrozenHeaderEdits::default(),
            BTreeMap::new(),
            SortPlan::from(SortSpec {
                mode: SortMode::Text,
                column: 1,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            }),
            destination.clone(),
            output,
            false,
            tiny_config(),
            shared,
            None,
            None,
            None,
            1,
            parallel::DEFAULT_MIN_PARALLEL_STRIPE_BYTES,
        );

        assert!(matches!(result, Err(QuarryError::SourceChanged)));
        assert_eq!(fs::read(&moved_source).unwrap(), source_bytes);
        assert_eq!(fs::read(&source_path).unwrap(), b"external,change\n");
        assert!(!destination.exists());
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn sort_runs_and_working_copy_are_owner_only() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let workspace = RunWorkspace::create_in(output_parent(&destination), "sort").unwrap();
        assert_eq!(
            fs::metadata(&workspace.path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let (run_path, run) = workspace.create_run().unwrap();
        assert_eq!(
            fs::metadata(run_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(run);
        workspace.cleanup().unwrap();
        fs::write(&source, b"one,b\ntwo,a\n").unwrap();
        let source_session = session(&source, HeaderMode::NoHeader);
        let job = start_custom(
            &source_session,
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                mode: SortMode::Text,
                column: 1,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            &destination,
            tiny_config(),
        );

        wait_done(&job);
        assert!(matches!(job.wait().unwrap(), SortOutcome::Complete(_)));
        assert_eq!(
            fs::metadata(&destination).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn temporary_disk_estimate_covers_two_generations_of_framed_keyed_runs() {
        assert_eq!(estimate_sort_temporary_bytes(123, 7), 968);
        assert_eq!(estimate_sort_temporary_bytes(u64::MAX, 1), u64::MAX);
        assert_eq!(estimate_sort_temporary_bytes(1, u64::MAX), u64::MAX);
    }

    #[test]
    fn observed_key_width_uses_a_wide_stable_merge() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        fs::write(&source, b"value,key\nr1,b\nr2,a\nr3,c\nr4,a\nr5,b\n").unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        let job = start_custom(
            &source_session,
            BTreeMap::new(),
            BTreeMap::new(),
            SortSpec {
                mode: SortMode::Text,
                column: 1,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            &destination,
            SortConfig {
                run_memory_bytes: 1,
                merge_fan_in: 4,
                ..tiny_config()
            },
        );

        wait_done(&job);
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("sort unexpectedly cancelled");
        };
        assert_eq!(
            fs::read(&destination).unwrap(),
            b"value,key\nr2,a\nr4,a\nr1,b\nr5,b\nr3,c\n"
        );
        assert_eq!(summary.merge_passes, 2);
        assert!(summary.stable_ties_verified);
        assert!(sort_artifacts(&directory).is_empty());

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn merge_fan_in_keeps_every_retained_payload_within_the_memory_budget() {
        assert_eq!(
            effective_merge_fan_in(DEFAULT_SORT_CONFIG, 32),
            DEFAULT_MERGE_FAN_IN
        );
        let fan_in = effective_merge_fan_in(
            DEFAULT_SORT_CONFIG,
            DEFAULT_SORT_CONFIG.max_record_bytes + NUMERIC_KEY_OVERHEAD,
        );
        assert_eq!(fan_in, 2);
        let max_key_bytes = DEFAULT_SORT_CONFIG.max_record_bytes + NUMERIC_KEY_OVERHEAD;
        let heap_keys = fan_in.saturating_mul(max_key_bytes);
        let pending_key = max_key_bytes;
        let pending_record = DEFAULT_SORT_CONFIG.max_record_bytes;
        let retained_payload = heap_keys
            .saturating_add(pending_key)
            .saturating_add(pending_record);
        assert_eq!(retained_payload, MERGE_MEMORY_BUDGET_BYTES);
    }

    /// Build exact-case levels for tests whose expected order is computed independently.
    fn level(column: usize, mode: SortMode, direction: SortDirection) -> SortSpec {
        SortSpec {
            column,
            mode,
            direction,
            case_sensitivity: CaseSensitivity::Sensitive,
        }
    }

    #[test]
    fn composite_encoding_matches_independent_tuple_comparisons() {
        let values: &[&[u8]] = &[b"", b"a", b"ab", b"a\0", b"\0", b"\xff"];
        for first in [SortDirection::Ascending, SortDirection::Descending] {
            for second in [SortDirection::Ascending, SortDirection::Descending] {
                let plan = SortPlan {
                    keys: vec![
                        level(0, SortMode::Text, first),
                        level(1, SortMode::Text, second),
                    ],
                };
                for &a in values {
                    for &b in values {
                        for &c in values {
                            for &d in values {
                                let left = [a, b];
                                let right = [c, d];
                                let expected_first = if first == SortDirection::Ascending {
                                    a.cmp(c)
                                } else {
                                    c.cmp(a)
                                };
                                let expected = expected_first.then_with(|| {
                                    if second == SortDirection::Ascending {
                                        b.cmp(d)
                                    } else {
                                        d.cmp(b)
                                    }
                                });
                                assert_eq!(
                                    plan.key(|i| left[i], 0)
                                        .unwrap()
                                        .cmp(&plan.key(|i| right[i], 0).unwrap()),
                                    expected,
                                    "{first:?}, {second:?}, {left:?}, {right:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn multi_sort_spills_stably_with_edits_against_an_independent_oracle() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let mut rows: Vec<Vec<Vec<u8>>> = (0..360)
            .map(|id| {
                vec![
                    id.to_string().into_bytes(),
                    (if id % 2 == 0 {
                        ["B", "A", "C"][id % 3]
                    } else {
                        ["b", "a", "c"][id % 3]
                    })
                    .as_bytes()
                    .to_vec(),
                    (if id % 13 == 0 {
                        String::new()
                    } else {
                        ((id * 7) % 11).to_string()
                    })
                    .into_bytes(),
                    format!("2026-10-{:02}", id % 4 + 1).into_bytes(),
                    b"quoted, note\nnext line".to_vec(),
                ]
            })
            .collect();
        let mut input = UTF8_BOM.to_vec();
        input.extend_from_slice(b"id,group,amount,date,note\r\n");
        for row in &rows {
            input.extend(serialize_fields(row, b',', b"\r\n", 4096).unwrap());
        }
        fs::write(&source, &input).unwrap();
        let session = session(&source, HeaderMode::FirstRow);
        let mut group = level(1, SortMode::Text, SortDirection::Ascending);
        group.case_sensitivity = CaseSensitivity::Insensitive;
        let plan = SortPlan {
            keys: vec![
                group,
                level(2, SortMode::Number, SortDirection::Descending),
                level(
                    3,
                    SortMode::DateTime {
                        format: DateTimeFormat::YearMonthDay,
                    },
                    SortDirection::Ascending,
                ),
            ],
        };
        rows[41][2] = b"100".to_vec();
        let job = start_custom(
            &session,
            BTreeMap::from([(0, b"ID".to_vec())]),
            BTreeMap::from([((42, 2), b"100".to_vec())]),
            plan,
            &destination,
            SortConfig {
                run_memory_bytes: 2048,
                ..tiny_config()
            },
        );
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("cancelled");
        };
        // Compare decoded fields directly; do not use the implementation's encoded keys.
        rows.sort_by(|a, b| {
            a[1].to_ascii_lowercase()
                .cmp(&b[1].to_ascii_lowercase())
                .then_with(|| {
                    let number =
                        |value: &[u8]| std::str::from_utf8(value).unwrap().parse::<i64>().ok();
                    number(&b[2]).cmp(&number(&a[2]))
                })
                .then_with(|| a[3].cmp(&b[3]))
        });
        let mut expected = UTF8_BOM.to_vec();
        expected.extend_from_slice(b"ID,group,amount,date,note\r\n");
        for row in rows {
            expected.extend(serialize_fields(&row, b',', b"\r\n", 4096).unwrap());
        }
        assert_eq!(fs::read(&destination).unwrap(), expected);
        assert_eq!(fs::read(&source).unwrap(), input);
        assert!(summary.runs_created > 2 && summary.merge_passes > 1);
        assert!(summary.stable_ties_verified && summary.record_multiset_verified);
        assert!(
            summary.peak_temporary_bytes
                <= estimate_multi_sort_temporary_bytes(input.len() as u64 + 200, 360, 3)
        );
        assert!(sort_artifacts(&directory).is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn multi_sort_handles_exact_numbers_missing_fields_and_secondary_errors() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let bytes =
            b"id,group,number\n1,a,9007199254740993\n2,a,9007199254740992\n3,a\n4,a,\n5,b,1\n";
        fs::write(&source, bytes).unwrap();
        let plan = SortPlan {
            keys: vec![
                level(1, SortMode::Text, SortDirection::Ascending),
                level(2, SortMode::Number, SortDirection::Ascending),
            ],
        };
        let SortOutcome::Complete(_) = session(&source, HeaderMode::FirstRow)
            .start_create_sorted_working_copy(
                BTreeMap::new(),
                BTreeMap::new(),
                plan.clone(),
                &destination,
            )
            .unwrap()
            .wait()
            .unwrap()
        else {
            panic!("cancelled");
        };
        assert_eq!(
            fs::read(&destination).unwrap(),
            b"id,group,number\n3,a\n4,a,\n2,a,9007199254740992\n1,a,9007199254740993\n5,b,1\n"
        );
        fs::remove_file(&destination).unwrap();
        let error = session(&source, HeaderMode::FirstRow)
            .start_create_sorted_working_copy(
                BTreeMap::new(),
                BTreeMap::from([((2, 2), b"bad".to_vec())]),
                plan,
                &destination,
            )
            .unwrap()
            .wait()
            .unwrap_err();
        assert!(matches!(
            error,
            QuarryError::InvalidNumericSortValue {
                data_row: 2,
                column: 3
            }
        ));
        assert!(!destination.exists());
        assert_eq!(fs::read(&source).unwrap(), bytes);
        assert!(sort_artifacts(&directory).is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn multi_sort_validation_and_cancellation_preserve_the_source() {
        let ascending = level(0, SortMode::Text, SortDirection::Ascending);
        assert!(SortPlan { keys: vec![] }.validate().is_err());
        assert!(
            SortPlan {
                keys: vec![ascending; MAX_SORT_KEYS + 1]
            }
            .validate()
            .is_err()
        );
        assert!(
            SortPlan {
                keys: vec![ascending, ascending]
            }
            .validate()
            .is_err()
        );
        assert!(
            SortPlan {
                keys: vec![
                    ascending,
                    level(1, SortMode::Reverse, SortDirection::Ascending)
                ]
            }
            .validate()
            .is_err()
        );
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let input = format!("a,b\n{}", "z,a\n".repeat(100_000)).into_bytes();
        fs::write(&source, &input).unwrap();
        let plan = SortPlan {
            keys: vec![
                ascending,
                level(1, SortMode::Text, SortDirection::Descending),
            ],
        };
        let job = start_custom(
            &session(&source, HeaderMode::FirstRow),
            BTreeMap::new(),
            BTreeMap::new(),
            plan,
            &destination,
            SortConfig {
                chunk_bytes: 1024,
                run_memory_bytes: 32768,
                ..tiny_config()
            },
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.progress().bytes_scanned == 0 && !job.progress().done {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        job.cancel();
        assert_eq!(job.wait().unwrap(), SortOutcome::Cancelled);
        assert!(!destination.exists());
        assert_eq!(fs::read(&source).unwrap(), input);
        assert!(sort_artifacts(&directory).is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn composite_key_payloads_and_disk_estimates_are_bounded() {
        let plan = SortPlan {
            keys: (0..MAX_SORT_KEYS)
                .map(|column| level(column, SortMode::Text, SortDirection::Descending))
                .collect(),
        };
        plan.validate().unwrap();
        let field = vec![0; 1024];
        let key = plan.key(|_| field.as_slice(), 0).unwrap();
        let record_bound = MAX_SORT_KEYS * (field.len() + 1);
        assert!(key.len() <= maximum_sort_key_bytes(record_bound));
        let widest = maximum_sort_key_bytes(DEFAULT_SORT_CONFIG.max_record_bytes);
        let fan_in = effective_merge_fan_in(DEFAULT_SORT_CONFIG, widest);
        assert_eq!(fan_in, 2);
        // ADR 0010 amendment: with Natural key expansion (3x multi-level NUL-escaped bound),
        // 3 widest keys + 1 64 MiB record stays strictly below 641 MiB.
        assert!((fan_in + 1) * widest + DEFAULT_SORT_CONFIG.max_record_bytes < 641 * 1024 * 1024);
        assert_eq!(
            estimate_multi_sort_temporary_bytes(123, 7, 1),
            estimate_sort_temporary_bytes(123, 7)
        );
        assert_eq!(
            estimate_multi_sort_temporary_bytes(u64::MAX, 1, MAX_SORT_KEYS),
            u64::MAX
        );
        assert_eq!(
            estimate_multi_sort_temporary_bytes(1, u64::MAX, MAX_SORT_KEYS),
            u64::MAX
        );
    }

    #[test]
    fn oversized_edited_rows_are_rejected_before_building_sort_keys() {
        let directory = case();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let input = format!(
            "{}\n{}\n",
            vec!["h"; MAX_SORT_KEYS].join(","),
            vec!["x"; MAX_SORT_KEYS].join(",")
        );
        fs::write(&source, &input).unwrap();
        let mut edits: BTreeMap<_, _> = (0..MAX_SORT_KEYS)
            .map(|column| ((1, column), vec![b'x'; 16]))
            .collect();
        // This invalid key would fail first if key construction preceded aggregate validation.
        edits.insert((1, 0), b"not numeric".to_vec());
        let mut keys: Vec<_> = (0..MAX_SORT_KEYS)
            .map(|column| level(column, SortMode::Text, SortDirection::Ascending))
            .collect();
        keys[0].mode = SortMode::Number;
        let job = start_custom(
            &session(&source, HeaderMode::FirstRow),
            BTreeMap::new(),
            edits,
            SortPlan { keys },
            &destination,
            SortConfig {
                max_record_bytes: 64,
                ..tiny_config()
            },
        );
        assert!(matches!(
            job.wait(),
            Err(QuarryError::RecordTooLarge { limit: 64 })
        ));
        assert!(!destination.exists());
        assert_eq!(fs::read(&source).unwrap(), input.as_bytes());
        assert!(sort_artifacts(&directory).is_empty());
        fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn utf16_header_limit_includes_native_bom_bytes() {
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
            let directory = case();
            let path = directory.join("source.csv");
            let destination = directory.join("sorted.csv");
            let mut bytes = encoding.bom().to_vec();
            bytes.extend_from_slice(&encoding.encode(b"abc\nz\na\n", 4096).unwrap());
            fs::write(&path, &bytes).unwrap();
            let session = Session::open_with_encoding(
                &path,
                crate::OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..Default::default()
                },
                Some(encoding),
            )
            .unwrap();
            let job = start_custom(
                &session,
                BTreeMap::from([(0, b"abcd".to_vec())]),
                BTreeMap::new(),
                SortSpec {
                    column: 0,
                    mode: SortMode::Text,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                },
                &destination,
                SortConfig {
                    max_record_bytes: 10,
                    encoding,
                    chunk_bytes: 2,
                    run_memory_bytes: 4096,
                    merge_fan_in: 2,
                    header_offset_rows: 0,
                },
            );
            assert!(matches!(
                job.wait(),
                Err(QuarryError::RecordTooLarge { limit: 10 })
            ));
            assert!(!destination.exists());
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(sort_artifacts(&directory).is_empty());
            fs::remove_dir_all(directory).unwrap();
        }
    }
    #[test]
    fn first_native_record_limit_includes_headerless_sort_bom() {
        for encoding in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be] {
            for fits in [false, true] {
                let directory = case();
                let source = directory.join("source.csv");
                let destination = directory.join("sorted.csv");
                let first = "z\n";
                let second = match (encoding, fits) {
                    (Encoding::Utf8, false) => "a123456\n",
                    (Encoding::Utf8, true) => "a123\n",
                    (_, false) => "aab\n",
                    (_, true) => "ab\n",
                };
                let mut bytes = encoding.bom().to_vec();
                bytes.extend_from_slice(
                    &encoding
                        .encode(format!("{first}{second}").as_bytes(), 4096)
                        .unwrap(),
                );
                fs::write(&source, &bytes).unwrap();
                let session = Session::open_with_encoding(
                    &source,
                    crate::OpenOptions {
                        header_mode: HeaderMode::NoHeader,
                        ..Default::default()
                    },
                    Some(encoding),
                )
                .unwrap();
                let job = start_custom(
                    &session,
                    BTreeMap::new(),
                    BTreeMap::new(),
                    SortSpec {
                        column: 0,
                        mode: SortMode::Text,
                        direction: SortDirection::Ascending,
                        case_sensitivity: CaseSensitivity::Sensitive,
                    },
                    &destination,
                    SortConfig {
                        chunk_bytes: 2,
                        max_record_bytes: 8,
                        run_memory_bytes: 4096,
                        merge_fan_in: 2,
                        encoding,
                        header_offset_rows: 0,
                    },
                );
                let result = job.wait();
                if fits {
                    assert!(
                        matches!(result, Ok(SortOutcome::Complete(_))),
                        "{encoding}: {result:?}"
                    );
                } else {
                    assert!(
                        matches!(result, Err(QuarryError::RecordTooLarge { limit: 8 })),
                        "{encoding}: {result:?}"
                    );
                    assert!(!destination.exists());
                }
                assert_eq!(fs::read(&source).unwrap(), bytes);
                fs::remove_dir_all(directory).unwrap();
            }
        }
    }
    /// Sort and duplicate spill files must not inherit access grants from shared scratch folders.
    #[cfg(target_os = "macos")]
    #[test]
    fn sort_spill_files_do_not_inherit_shared_folder_acls() {
        use std::process::Command;
        let directory = tempfile::tempdir().unwrap();
        assert!(Command::new("/bin/chmod")
            .args(["+a", "everyone allow list,search,readattr,readextattr,readsecurity,file_inherit,directory_inherit"])
            .arg(directory.path()).status().unwrap().success());
        let workspace = RunWorkspace::create_in(directory.path(), "sort").unwrap();
        let (run_path, mut run) = workspace.create_run().unwrap();
        run.write_all(b"synthetic CSV values").unwrap();
        run.flush().unwrap();
        for path in [workspace.path.as_path(), run_path.as_ref()] {
            let out = Command::new("/bin/ls")
                .arg("-lde")
                .arg(path)
                .output()
                .unwrap();
            assert!(out.status.success());
            let listing = String::from_utf8(out.stdout).unwrap();
            assert!(!listing.contains("group:everyone"), "{listing}");
        }
        drop(run);
        let path = workspace.path.clone();
        workspace.cleanup().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn adaptive_threshold_transition_matches_byte_for_byte_across_workers() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.csv");
        let mut data = String::from("id,score,note\n");
        for i in 0..3_000_u64 {
            let score = ((i * 7919) % 101) as i64 - 50;
            let note = if i % 17 == 0 {
                format!("\"line\n{i}\"")
            } else {
                format!("row-{i:04}")
            };
            data.push_str(&format!("{i:05},{score},{note}\n"));
        }
        fs::write(&source, data.as_bytes()).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        let index = source_session
            .start_indexing(IndexConfig {
                checkpoint_every: 256,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();
        let plan = SortPlan {
            keys: vec![
                SortSpec {
                    column: 1,
                    mode: SortMode::Number,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                },
                SortSpec {
                    column: 2,
                    mode: SortMode::Text,
                    direction: SortDirection::Descending,
                    case_sensitivity: CaseSensitivity::Insensitive,
                },
            ],
        };
        let edits = BTreeMap::from([((1500, 1), b"-999".to_vec()), ((10, 2), b"ZZZ".to_vec())]);

        let mut expected_bytes: Option<Vec<u8>> = None;
        for (label, threads, budget, expect_fast_path) in [
            ("serial-in-memory", 1, 2 * 1024 * 1024, true),
            ("serial-spilled", 1, 8 * 1024, false),
            ("parallel-in-memory", 4, 2 * 1024 * 1024, true),
            ("parallel-spilled", 4, 8 * 1024, false),
        ] {
            let destination = directory.path().join(format!("{label}.csv"));
            let job = SortJob::start_with_options_internal(
                source_session.path.clone(),
                source_session.file_size,
                source_session.dialect.delimiter,
                source_session.dialect.has_header,
                crate::FrozenHeaderEdits::default(),
                edits.clone(),
                plan.clone(),
                destination.clone(),
                source_session.source_stamp.clone(),
                SortConfig {
                    run_memory_bytes: budget,
                    merge_fan_in: 4,
                    ..DEFAULT_SORT_CONFIG
                },
                Some(directory.path().to_path_buf()),
                Some(index.indexed_rows()),
                Some(index.clone()),
                Some(threads),
                1,
            )
            .unwrap();
            let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                panic!("{label}: unexpectedly cancelled");
            };
            assert_eq!(summary.in_memory_fast_path, expect_fast_path, "{label}");
            if expect_fast_path {
                assert_eq!(summary.runs_created, 0, "{label}");
                assert_eq!(summary.merge_passes, 0, "{label}");
            } else {
                assert!(summary.runs_created >= 2, "{label}");
                assert!(summary.merge_passes >= 1, "{label}");
            }
            if threads > 1 {
                assert!(summary.effective_workers > 1, "{label}");
            } else {
                assert_eq!(summary.effective_workers, 1, "{label}");
            }
            assert!(summary.record_multiset_verified && summary.stable_ties_verified);
            assert!(sort_artifacts(directory.path()).is_empty());

            let bytes = fs::read(&destination).unwrap();
            if let Some(ref baseline) = expected_bytes {
                assert_eq!(&bytes, baseline, "{label} differed from serial baseline");
            } else {
                expected_bytes = Some(bytes);
            }
        }
    }

    #[test]
    fn parallel_multipass_sort_matches_serial_and_stays_within_disk_estimate_for_w_1_4_8() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.csv");
        let mut raw = UTF8_BOM.to_vec();
        raw.extend_from_slice(b"id,num,date,text\r\n");
        for i in 0..4_000_u64 {
            let num = ((i * 2654435761) % 37) as i64 - 18;
            let day = (i % 28) + 1;
            let text = if i % 23 == 0 {
                format!("\"quoted,\r\nval-{i}\"")
            } else {
                format!("Val-{}", i % 13)
            };
            let ending = if i == 3_999 { "" } else { "\r\n" };
            raw.extend_from_slice(
                format!("{i:05},{num},2026-03-{day:02},{text}{ending}").as_bytes(),
            );
        }
        fs::write(&source, &raw).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        let index = source_session
            .start_indexing(IndexConfig {
                checkpoint_every: 128,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();

        let edits = BTreeMap::from([
            ((1, 1), b"9999".to_vec()),
            ((2000, 3), b"edited-value".to_vec()),
        ]);
        let effective_estimate = estimate_edited_output_bytes(
            source_session.file_size,
            index.indexed_rows(),
            &BTreeMap::new(),
            &edits,
            None,
            None,
        );
        let data_rows = index.indexed_rows() - 1;

        for (name, plan) in [
            (
                "number",
                SortPlan::from(SortSpec {
                    column: 1,
                    mode: SortMode::Number,
                    direction: SortDirection::Descending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                }),
            ),
            (
                "date",
                SortPlan::from(SortSpec {
                    column: 2,
                    mode: SortMode::DateTime {
                        format: DateTimeFormat::YearMonthDay,
                    },
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                }),
            ),
            (
                "multi",
                SortPlan {
                    keys: vec![
                        SortSpec {
                            column: 1,
                            mode: SortMode::Number,
                            direction: SortDirection::Ascending,
                            case_sensitivity: CaseSensitivity::Sensitive,
                        },
                        SortSpec {
                            column: 3,
                            mode: SortMode::Text,
                            direction: SortDirection::Descending,
                            case_sensitivity: CaseSensitivity::Insensitive,
                        },
                    ],
                },
            ),
            (
                "shuffle",
                SortPlan::from(SortSpec {
                    column: 0,
                    mode: SortMode::Shuffle { seed: 42 },
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                }),
            ),
            (
                "reverse",
                SortPlan::from(SortSpec {
                    column: 0,
                    mode: SortMode::Reverse,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                }),
            ),
        ] {
            let disk_allowance =
                estimate_multi_sort_temporary_bytes(effective_estimate, data_rows, plan.keys.len());
            let mut baseline: Option<Vec<u8>> = None;
            for workers in [1_usize, 4, 8] {
                let destination = directory.path().join(format!("{name}-w{workers}.csv"));
                let job = SortJob::start_with_options_internal(
                    source_session.path.clone(),
                    source_session.file_size,
                    source_session.dialect.delimiter,
                    source_session.dialect.has_header,
                    crate::FrozenHeaderEdits::default(),
                    edits.clone(),
                    plan.clone(),
                    destination.clone(),
                    source_session.source_stamp.clone(),
                    SortConfig {
                        run_memory_bytes: 4 * 1024,
                        merge_fan_in: 3,
                        ..DEFAULT_SORT_CONFIG
                    },
                    Some(directory.path().to_path_buf()),
                    Some(index.indexed_rows()),
                    Some(index.clone()),
                    Some(workers),
                    1,
                )
                .unwrap();
                let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                    panic!("{name} w={workers} cancelled");
                };
                assert!(summary.merge_passes >= 2, "{name} w={workers}");
                assert!(
                    summary.peak_temporary_bytes <= disk_allowance,
                    "{name} w={workers}: peak {} exceeded allowance {}",
                    summary.peak_temporary_bytes,
                    disk_allowance
                );
                if workers > 1 {
                    assert!(summary.effective_workers > 1, "{name} w={workers}");
                }
                assert!(summary.record_multiset_verified && summary.stable_ties_verified);
                assert!(sort_artifacts(directory.path()).is_empty());

                let bytes = fs::read(&destination).unwrap();
                if let Some(ref expected) = baseline {
                    assert_eq!(&bytes, expected, "{name} w={workers} mismatch");
                } else {
                    baseline = Some(bytes);
                }
            }
        }
    }

    #[test]
    fn parallel_sort_reports_earliest_error_coordinates_identically_across_workers() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("bad.csv");
        let mut data = String::from("id,value\n");
        for i in 1..=2_000_u64 {
            if i == 17 || i == 900 || i == 1_900 {
                data.push_str(&format!("{i},not-a-number\n"));
            } else {
                data.push_str(&format!("{i},{i}\n"));
            }
        }
        fs::write(&source, data.as_bytes()).unwrap();
        let source_session = session(&source, HeaderMode::FirstRow);
        let index = source_session
            .start_indexing(IndexConfig {
                checkpoint_every: 100,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();

        for workers in [1_usize, 4, 8] {
            let destination = directory.path().join(format!("err-w{workers}.csv"));
            let job = SortJob::start_with_options_internal(
                source_session.path.clone(),
                source_session.file_size,
                source_session.dialect.delimiter,
                source_session.dialect.has_header,
                crate::FrozenHeaderEdits::default(),
                BTreeMap::new(),
                number_spec(SortDirection::Ascending),
                destination.clone(),
                source_session.source_stamp.clone(),
                SortConfig {
                    run_memory_bytes: 2 * 1024,
                    merge_fan_in: 3,
                    ..DEFAULT_SORT_CONFIG
                },
                Some(directory.path().to_path_buf()),
                Some(index.indexed_rows()),
                Some(index.clone()),
                Some(workers),
                1,
            )
            .unwrap();
            let err = job.wait().unwrap_err();
            assert!(
                matches!(
                    err,
                    QuarryError::InvalidNumericSortValue {
                        data_row: 17,
                        column: 2
                    }
                ),
                "w={workers}: got {err:?}"
            );
            assert!(!destination.exists());
            assert!(sort_artifacts(directory.path()).is_empty());
        }
    }

    #[test]
    fn parallel_sort_falls_back_to_serial_without_index_or_on_utf16() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("plain.csv");
        fs::write(&source, b"k,v\n3,c\n1,a\n2,b\n").unwrap();
        let s = session(&source, HeaderMode::FirstRow);
        let dest = directory.path().join("out.csv");
        let job = s
            .start_create_sorted_working_copy_with_options(
                BTreeMap::new(),
                BTreeMap::new(),
                SortSpec {
                    column: 0,
                    mode: SortMode::Number,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                },
                &dest,
                SortOptions {
                    threads: Some(4),
                    source_index: None,
                    ..SortOptions::default()
                },
            )
            .unwrap();
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("cancelled");
        };
        assert_eq!(summary.effective_workers, 1);
        assert!(summary.in_memory_fast_path);
        assert_eq!(fs::read(&dest).unwrap(), b"k,v\n1,a\n2,b\n3,c\n");

        let utf16_src = directory.path().join("utf16.csv");
        let mut encoded = vec![0xFF, 0xFE];
        for unit in "k,v\n2,b\n1,a\n".encode_utf16() {
            encoded.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&utf16_src, &encoded).unwrap();
        let s16 = Session::open_with_encoding(
            &utf16_src,
            QuarryOpenOptions {
                delimiter: Some(b','),
                header_mode: HeaderMode::FirstRow,
                ..QuarryOpenOptions::default()
            },
            Some(Encoding::Utf16Le),
        )
        .unwrap();
        let idx16 = s16
            .start_indexing(IndexConfig {
                checkpoint_every: 1,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();
        let dest16 = directory.path().join("out16.csv");
        let job16 = s16
            .start_create_sorted_working_copy_with_options(
                BTreeMap::new(),
                BTreeMap::new(),
                SortSpec {
                    column: 0,
                    mode: SortMode::Number,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                },
                &dest16,
                SortOptions {
                    threads: Some(4),
                    source_index: Some(&idx16),
                    ..SortOptions::default()
                },
            )
            .unwrap();
        let SortOutcome::Complete(summary16) = job16.wait().unwrap() else {
            panic!("cancelled");
        };
        assert_eq!(summary16.effective_workers, 1);
        assert!(summary16.in_memory_fast_path);
    }

    #[test]
    fn merge_concurrency_splits_budget_and_scales_down_for_fd_and_key_limits() {
        // Normal small keys with generous FD limit allows multiple concurrent merge groups.
        assert_eq!(
            parallel::compute_merge_concurrency(8, 6, 32, 64, 64 * 1024 * 1024, 128),
            3
        );
        // Tight FD limit scales concurrency down to 1 safely.
        assert_eq!(
            parallel::compute_merge_concurrency(8, 6, 32, 64, 64 * 1024 * 1024, 40),
            1
        );
        // Huge keys approaching the 256 MiB merge budget scale concurrency down to 1.
        assert_eq!(
            parallel::compute_merge_concurrency(8, 6, 4, 40 * 1024 * 1024, 64 * 1024 * 1024, 192),
            1
        );
        // Never exceeds group count or requested workers.
        assert_eq!(
            parallel::compute_merge_concurrency(8, 2, 16, 64, 1024 * 1024, 192),
            2
        );
    }

    #[test]
    fn concurrent_parallel_sorts_and_cancellation_stay_clean() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("concurrent.csv");
        let mut data = String::from("id,n\n");
        for i in 0..3_000_u64 {
            data.push_str(&format!("{i:05},{}\n", (i * 97) % 500));
        }
        fs::write(&source, data.as_bytes()).unwrap();
        let s = session(&source, HeaderMode::FirstRow);
        let idx = s
            .start_indexing(IndexConfig {
                checkpoint_every: 128,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();

        let d1 = directory.path().join("c1.csv");
        let d2 = directory.path().join("c2.csv");
        let d3 = directory.path().join("cancelled.csv");
        let j1 = SortJob::start_with_options_internal(
            s.path.clone(),
            s.file_size,
            s.dialect.delimiter,
            s.dialect.has_header,
            crate::FrozenHeaderEdits::default(),
            BTreeMap::new(),
            number_spec(SortDirection::Ascending),
            d1.clone(),
            s.source_stamp.clone(),
            SortConfig {
                run_memory_bytes: 8 * 1024,
                merge_fan_in: 3,
                ..DEFAULT_SORT_CONFIG
            },
            Some(directory.path().to_path_buf()),
            Some(idx.indexed_rows()),
            Some(idx.clone()),
            Some(4),
            1,
        )
        .unwrap();
        let j2 = SortJob::start_with_options_internal(
            s.path.clone(),
            s.file_size,
            s.dialect.delimiter,
            s.dialect.has_header,
            crate::FrozenHeaderEdits::default(),
            BTreeMap::new(),
            number_spec(SortDirection::Ascending),
            d2.clone(),
            s.source_stamp.clone(),
            SortConfig {
                run_memory_bytes: 8 * 1024,
                merge_fan_in: 3,
                ..DEFAULT_SORT_CONFIG
            },
            Some(directory.path().to_path_buf()),
            Some(idx.indexed_rows()),
            Some(idx.clone()),
            Some(4),
            1,
        )
        .unwrap();
        let j3 = SortJob::start_with_options_internal(
            s.path.clone(),
            s.file_size,
            s.dialect.delimiter,
            s.dialect.has_header,
            crate::FrozenHeaderEdits::default(),
            BTreeMap::new(),
            number_spec(SortDirection::Ascending),
            d3.clone(),
            s.source_stamp.clone(),
            SortConfig {
                run_memory_bytes: 4 * 1024,
                merge_fan_in: 2,
                ..DEFAULT_SORT_CONFIG
            },
            Some(directory.path().to_path_buf()),
            Some(idx.indexed_rows()),
            Some(idx),
            Some(4),
            1,
        )
        .unwrap();
        j3.cancel();

        let o1 = j1.wait().unwrap();
        let o2 = j2.wait().unwrap();
        let o3 = j3.wait().unwrap();
        assert!(matches!(o1, SortOutcome::Complete(_)));
        assert!(matches!(o2, SortOutcome::Complete(_)));
        assert_eq!(o3, SortOutcome::Cancelled);
        assert_eq!(fs::read(&d1).unwrap(), fs::read(&d2).unwrap());
        assert!(!d3.exists());
        assert!(sort_artifacts(directory.path()).is_empty());
    }

    #[test]
    fn parallel_sort_spills_completed_arenas_when_empty_worker_exceeds_remaining_budget() {
        // Reproduces the exact case where one worker finishes and retains a ~100 KiB arena
        // in `completed_arenas` while another empty worker tries to admit a ~100 KiB row
        // under a 150,000-byte budget. Must spill cleanly without deadlocking.
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("two-large-rows.csv");
        let payload_b = "x".repeat(100_000);
        let payload_a = "y".repeat(100_000);
        let content = format!("k,v\n2,{payload_b}\n1,{payload_a}\n");
        fs::write(&source, content.as_bytes()).unwrap();
        let s = session(&source, HeaderMode::FirstRow);
        let idx = s
            .start_indexing(IndexConfig {
                checkpoint_every: 1,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();
        let dest = directory.path().join("sorted.csv");
        let job = SortJob::start_with_options_internal(
            s.path.clone(),
            s.file_size,
            s.dialect.delimiter,
            s.dialect.has_header,
            crate::FrozenHeaderEdits::default(),
            BTreeMap::new(),
            SortSpec {
                column: 0,
                mode: SortMode::Number,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            dest.clone(),
            s.source_stamp.clone(),
            SortConfig {
                run_memory_bytes: 150_000,
                merge_fan_in: 4,
                ..DEFAULT_SORT_CONFIG
            },
            Some(directory.path().to_path_buf()),
            Some(idx.indexed_rows()),
            Some(idx),
            Some(2),
            1,
        )
        .unwrap();
        wait_done(&job);
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("sort cancelled");
        };
        assert!(!summary.in_memory_fast_path);
        assert_eq!(
            fs::read(&dest).unwrap(),
            format!("k,v\n1,{payload_a}\n2,{payload_b}\n").as_bytes()
        );
        assert!(sort_artifacts(directory.path()).is_empty());
    }

    #[test]
    fn pre_evaluation_bound_includes_row_cell_edits() {
        // A tiny raw row with a multi-megabyte cell edit must trigger LargeRecordGate pre-evaluation.
        let bound = parallel::conservative_record_expansion_bound(
            b"0001,short\n",
            b',',
            2 * 1024 * 1024,
            Encoding::Utf8,
            1,
        );
        assert!(
            bound > crate::pool::LARGE_RECORD_GATE_BYTES,
            "expected pre-evaluation bound ({bound}) to exceed LARGE_RECORD_GATE_BYTES"
        );
        // A 1.5 MiB UTF-8 row in a multi-column composite sort can expand up to ~3x due to NUL escaping.
        let nul_row = vec![0_u8; 1_500_000];
        let composite_bound =
            parallel::conservative_record_expansion_bound(&nul_row, b',', 0, Encoding::Utf8, 2);
        assert!(
            composite_bound > crate::pool::LARGE_RECORD_GATE_BYTES,
            "expected composite pre-evaluation bound ({composite_bound}) to exceed LARGE_RECORD_GATE_BYTES"
        );
        // A 200 KiB delimiter-heavy row (< 4 MiB raw) allocates millions of bytes of `Cow<[u8]>`
        // descriptors in `parse_record` and must take the large-record admission path, while a
        // 200 KiB two-column row stays below the gate.
        let comma_row = vec![b','; 200 * 1024];
        let delimiter_bound =
            parallel::conservative_record_expansion_bound(&comma_row, b',', 0, Encoding::Utf8, 1);
        assert!(
            delimiter_bound > crate::pool::LARGE_RECORD_GATE_BYTES,
            "expected delimiter-heavy bound ({delimiter_bound}) to exceed LARGE_RECORD_GATE_BYTES"
        );
        let wide_two_col = vec![b'a'; 200 * 1024];
        let wide_bound = parallel::conservative_record_expansion_bound(
            &wide_two_col,
            b',',
            0,
            Encoding::Utf8,
            1,
        );
        assert!(
            wide_bound < crate::pool::LARGE_RECORD_GATE_BYTES,
            "expected wide two-column row bound ({wide_bound}) to remain below LARGE_RECORD_GATE_BYTES"
        );

        // Verify an indexed parallel sort with short source rows and large cell edits succeeds
        // with exact sorted output.
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("short-rows.csv");
        let mut content = String::from("k,v\n");
        for i in (0..64).rev() {
            content.push_str(&format!("{i:04},s\n"));
        }
        fs::write(&source, content.as_bytes()).unwrap();
        let s = session(&source, HeaderMode::FirstRow);
        let idx = s
            .start_indexing(IndexConfig {
                checkpoint_every: 8,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();
        let big_a = vec![b'a'; 128 * 1024];
        let big_b = vec![b'b'; 128 * 1024];
        let mut edits = BTreeMap::new();
        edits.insert((1_u64, 1_usize), big_b.clone());
        edits.insert((64_u64, 1_usize), big_a.clone());
        let dest = directory.path().join("sorted-edited.csv");
        let job = SortJob::start_with_options_internal(
            s.path.clone(),
            s.file_size,
            s.dialect.delimiter,
            s.dialect.has_header,
            crate::FrozenHeaderEdits::default(),
            edits,
            SortSpec {
                column: 0,
                mode: SortMode::Number,
                direction: SortDirection::Ascending,
                case_sensitivity: CaseSensitivity::Sensitive,
            },
            dest.clone(),
            s.source_stamp.clone(),
            SortConfig {
                run_memory_bytes: 64 * 1024,
                merge_fan_in: 4,
                ..DEFAULT_SORT_CONFIG
            },
            Some(directory.path().to_path_buf()),
            Some(idx.indexed_rows()),
            Some(idx),
            Some(4),
            1,
        )
        .unwrap();
        wait_done(&job);
        let SortOutcome::Complete(summary) = job.wait().unwrap() else {
            panic!("sort cancelled");
        };
        assert_eq!(summary.rows_sorted, 64);
        let out = fs::read_to_string(&dest).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "k,v");
        assert_eq!(lines[1], format!("0000,{}", "a".repeat(128 * 1024)));
        assert_eq!(lines[64], format!("0063,{}", "b".repeat(128 * 1024)));
        assert!(sort_artifacts(directory.path()).is_empty());
    }

    #[test]
    fn concurrent_parallel_sorts_never_starve_engine_pool_on_shared_budget() {
        // Launch 3 concurrent parallel sorts each requesting the full default 300 MB budget
        // on the shared `engine_pool()`. Coordinator-side admission guarantees workers never
        // occupy shared pool threads waiting on cross-job budget.
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("concurrent.csv");
        let mut content = String::from("k,v\n");
        for i in (0..400).rev() {
            content.push_str(&format!("{i},payload-{i:04}-abcdef0123456789\n"));
        }
        fs::write(&source, content.as_bytes()).unwrap();
        let s = session(&source, HeaderMode::FirstRow);
        let idx = s
            .start_indexing(IndexConfig {
                checkpoint_every: 20,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();

        let full_budget = crate::pool::default_single_run_memory_budget_bytes();
        let mut jobs = Vec::new();
        let mut dests = Vec::new();
        for n in 0..3 {
            let dest = directory.path().join(format!("out-{n}.csv"));
            let job = SortJob::start_with_options_internal(
                s.path.clone(),
                s.file_size,
                s.dialect.delimiter,
                s.dialect.has_header,
                crate::FrozenHeaderEdits::default(),
                BTreeMap::new(),
                SortSpec {
                    column: 0,
                    mode: SortMode::Number,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                },
                dest.clone(),
                s.source_stamp.clone(),
                SortConfig {
                    run_memory_bytes: full_budget,
                    merge_fan_in: 4,
                    ..DEFAULT_SORT_CONFIG
                },
                Some(directory.path().to_path_buf()),
                Some(idx.indexed_rows()),
                Some(idx.clone()),
                Some(4),
                1,
            )
            .unwrap();
            jobs.push(job);
            dests.push(dest);
        }
        for job in &jobs {
            wait_done(job);
        }
        let mut outputs = Vec::new();
        for (job, dest) in jobs.into_iter().zip(dests.iter()) {
            let SortOutcome::Complete(summary) = job.wait().unwrap() else {
                panic!("sort cancelled");
            };
            assert_eq!(summary.rows_sorted, 400);
            outputs.push(fs::read(dest).unwrap());
        }
        assert_eq!(outputs[0], outputs[1]);
        assert_eq!(outputs[1], outputs[2]);
        assert!(sort_artifacts(directory.path()).is_empty());
    }

    #[test]
    fn job_memory_budget_retains_shared_reservation_until_live_arenas_drop() {
        let shared = Arc::new(crate::pool::ByteBudget::new(300_000_000));
        let cancelled = AtomicBool::new(false);
        let job = parallel::JobMemoryBudget::acquire_for_job(300_000_000, &shared, &cancelled)
            .expect("acquired job budget");
        assert_eq!(shared.used(), 300_000_000);

        // Hold 220 MiB (> 128 MiB steady-state spill cap) in a live arena guard.
        let live_bytes = 220 * 1024 * 1024;
        let live_guard = job
            .try_acquire_empty(live_bytes)
            .expect("live arena admitted");

        // Marking spilled must shrink only the unused headroom (300 MB -> 220 MiB), never
        // releasing bytes still occupied by live arenas.
        job.mark_spilled();
        assert_eq!(shared.used(), live_bytes);

        // A concurrent job wanting > 80 MB cannot over-commit the 300 MB shared budget until
        // the live arena actually flushes and drops its guard.
        let shared_clone = Arc::clone(&shared);
        let waiter_cancel = Arc::new(AtomicBool::new(false));
        let waiter_cancel_clone = Arc::clone(&waiter_cancel);
        let waiter = std::thread::spawn(move || {
            shared_clone
                .acquire_up_to(100 * 1024 * 1024, 150 * 1024 * 1024, &waiter_cancel_clone)
                .map(|g| g.bytes())
        });
        std::thread::sleep(Duration::from_millis(15));
        assert_eq!(shared.used(), live_bytes);

        // Dropping the live arena shrinks the reservation down to `EXTERNAL_SPILL_TOTAL_BYTES`
        // (128 MiB), freeing ~158 MiB so the concurrent job admits cleanly without over-commit.
        drop(live_guard);
        let granted = waiter.join().unwrap().expect("waiter admitted after flush");
        assert!(granted >= 100 * 1024 * 1024);
        assert!(granted <= 300_000_000 - 128 * 1024 * 1024);

        job.release_shared_reservation();
        assert_eq!(shared.used(), 0);
    }

    #[test]
    fn foreign_index_with_matching_size_and_rows_falls_back_to_serial_cleanly() {
        // Two distinct CSVs (> 2 * 64 KiB so the local index uses multiple parallel stripes)
        // with identical byte size, row count, delimiter, and encoding, where file_a's
        // checkpoints fall inside quoted multiline records of file_b.
        // Sorting file_b with its own index must run in parallel; passing file_a's index must
        // reject the foreign provenance and fall back cleanly to serial scanning instead of
        // failing with `SourceChanged`.
        let directory = tempfile::tempdir().unwrap();
        let file_a = directory.path().join("a.csv");
        let file_b = directory.path().join("b.csv");

        let mut a_bytes = String::from("k,v\n");
        let mut b_bytes = String::from("k,v\n");
        for i in (0..256).rev() {
            // Keep total byte size and 256-row count identical across both files, while shifting
            // logical record boundaries in `file_b` (row 0 is 100 bytes shorter, row 255 is 100
            // bytes longer) so `idx_a`'s interior checkpoints land strictly inside quoted fields
            // of `file_b`.
            a_bytes.push_str(&format!("{i:04},{}\n", "a".repeat(594)));
            let b_first_half = if i == 255 {
                100
            } else if i == 0 {
                300
            } else {
                200
            };
            b_bytes.push_str(&format!(
                "{i:04},\"{}\n{}\"\n",
                "b".repeat(b_first_half),
                "c".repeat(391)
            ));
        }
        assert_eq!(a_bytes.len(), b_bytes.len());
        assert!(a_bytes.len() > 140 * 1024);
        fs::write(&file_a, a_bytes.as_bytes()).unwrap();
        fs::write(&file_b, b_bytes.as_bytes()).unwrap();

        let sa = session(&file_a, HeaderMode::FirstRow);
        let sb = session(&file_b, HeaderMode::FirstRow);
        let idx_a = sa
            .start_indexing(IndexConfig {
                checkpoint_every: 16,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();
        let idx_b = sb
            .start_indexing(IndexConfig {
                checkpoint_every: 16,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(idx_a.indexed_bytes(), idx_b.indexed_bytes());
        assert_eq!(idx_a.indexed_rows(), idx_b.indexed_rows());
        // Prove an interior checkpoint of `idx_a` does NOT match `idx_b` and lands inside a
        // quoted field of `file_b`.
        let cp_a = idx_a.checkpoints()[1];
        let cp_b = idx_b.checkpoints()[1];
        assert_ne!(cp_a.offset, cp_b.offset);
        assert_eq!(b_bytes.as_bytes()[cp_a.offset as usize], b'b');
        assert!(idx_b.matches_provenance(&sb.source_stamp, sb.dialect.delimiter, sb.encoding));
        assert!(!idx_a.matches_provenance(&sb.source_stamp, sb.dialect.delimiter, sb.encoding));

        let spec = SortSpec {
            column: 0,
            mode: SortMode::Number,
            direction: SortDirection::Ascending,
            case_sensitivity: CaseSensitivity::Sensitive,
        };
        let dest_local = directory.path().join("sorted_b_local.csv");
        let SortOutcome::Complete(local_summary) = sb
            .start_create_sorted_working_copy_with_options(
                BTreeMap::new(),
                BTreeMap::new(),
                spec,
                &dest_local,
                SortOptions {
                    temporary_directory: Some(directory.path()),
                    threads: Some(4),
                    source_index: Some(&idx_b),
                    memory_budget_bytes: Some(1024 * 1024),
                },
            )
            .unwrap()
            .wait()
            .unwrap()
        else {
            panic!("local sort cancelled");
        };
        assert!(
            local_summary.effective_workers >= 2,
            "local index should enable parallel workers, got {}",
            local_summary.effective_workers
        );

        let dest_foreign = directory.path().join("sorted_b_foreign.csv");
        let SortOutcome::Complete(foreign_summary) = sb
            .start_create_sorted_working_copy_with_options(
                BTreeMap::new(),
                BTreeMap::new(),
                spec,
                &dest_foreign,
                SortOptions {
                    temporary_directory: Some(directory.path()),
                    threads: Some(4),
                    source_index: Some(&idx_a),
                    memory_budget_bytes: Some(1024 * 1024),
                },
            )
            .unwrap()
            .wait()
            .unwrap()
        else {
            panic!("foreign sort cancelled");
        };
        assert_eq!(foreign_summary.effective_workers, 1);
        assert_eq!(foreign_summary.rows_sorted, 256);
        assert_eq!(
            fs::read(&dest_foreign).unwrap(),
            fs::read(&dest_local).unwrap()
        );

        // Also exercise parallel sorting on delimiter-heavy rows (< 4 MiB raw, > 4 MiB descriptors).
        // Keep the header short (1 column) and measure gate admissions against a fresh isolated
        // `LargeRecordGate` so every acquisition proves a data row took the gate.
        let delim_source = directory.path().join("delimiter-heavy.csv");
        let commas = ",".repeat(120 * 1024);
        let mut delim_content = String::from("k\n");
        for key in (0..4).rev() {
            delim_content.push_str(&format!("{key}{commas}\n"));
        }
        fs::write(&delim_source, delim_content.as_bytes()).unwrap();
        let sd = session(&delim_source, HeaderMode::FirstRow);
        let idx_d = sd
            .start_indexing(IndexConfig {
                checkpoint_every: 1,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();
        let isolated_gate = Arc::new(crate::pool::LargeRecordGate::new());
        let isolated_shared_budget = Arc::new(crate::pool::ByteBudget::new(8 * 1024 * 1024));
        let isolated_shared = Arc::new(SharedState::new(sd.file_size));
        let isolated_job_budget = parallel::JobMemoryBudget::acquire_for_job(
            2 * 1024 * 1024,
            &isolated_shared_budget,
            &isolated_shared.cancel_requested,
        )
        .unwrap();
        let isolated_ws = Arc::new(parallel::LazyRunWorkspace::new(
            directory.path().to_path_buf(),
        ));
        let isolated_scan = parallel::create_initial_runs_adaptive(
            Arc::new(File::open(&delim_source).unwrap()),
            sd.file_size,
            sd.dialect.delimiter,
            sd.dialect.has_header,
            Arc::new(crate::FrozenHeaderEdits::default()),
            Arc::new(BTreeMap::new()),
            parallel::AdaptiveRunOrder::MultiSort(Arc::new(SortPlan::from(spec))),
            false,
            SortConfig {
                run_memory_bytes: 2 * 1024 * 1024,
                ..DEFAULT_SORT_CONFIG
            },
            Arc::clone(&isolated_ws),
            Arc::clone(&isolated_shared),
            Some(&idx_d),
            4,
            1,
            Arc::clone(&isolated_job_budget),
            Arc::clone(&isolated_gate),
            None,
        )
        .unwrap();
        let parallel::AdaptiveScanOutcome::Complete(isolated_summary) = isolated_scan else {
            panic!("isolated delimiter-heavy scan cancelled");
        };
        assert_eq!(isolated_summary.rows, 4);
        assert!(isolated_summary.effective_workers >= 2);
        assert_eq!(
            isolated_gate.acquisitions(),
            4,
            "expected exactly the 4 delimiter-heavy data rows to acquire LargeRecordGate"
        );
        drop(isolated_summary);
        isolated_job_budget.release_shared_reservation();
        Arc::try_unwrap(isolated_ws)
            .ok()
            .unwrap()
            .cleanup()
            .unwrap();

        let dest_delim = directory.path().join("sorted-delim.csv");
        let SortOutcome::Complete(delim_summary) = sd
            .start_create_sorted_working_copy_with_options(
                BTreeMap::new(),
                BTreeMap::new(),
                spec,
                &dest_delim,
                SortOptions {
                    temporary_directory: Some(directory.path()),
                    threads: Some(4),
                    source_index: Some(&idx_d),
                    memory_budget_bytes: Some(2 * 1024 * 1024),
                },
            )
            .unwrap()
            .wait()
            .unwrap()
        else {
            panic!("delimiter-heavy sort cancelled");
        };
        assert!(
            delim_summary.effective_workers >= 2,
            "delimiter-heavy sort should run in parallel, got {} worker(s)",
            delim_summary.effective_workers
        );
        assert_eq!(delim_summary.rows_sorted, 4);
        assert_eq!(
            fs::read_to_string(&dest_delim).unwrap(),
            format!("k\n0{commas}\n1{commas}\n2{commas}\n3{commas}\n")
        );
    }

    fn oracle_compare_natural(
        left: &[u8],
        right: &[u8],
        case_sensitivity: CaseSensitivity,
    ) -> CmpOrdering {
        let fold = |b: u8| {
            if case_sensitivity == CaseSensitivity::Insensitive {
                b.to_ascii_lowercase()
            } else {
                b
            }
        };
        let mut i = 0;
        let mut j = 0;
        while i < left.len() && j < right.len() {
            let l_digit = left[i].is_ascii_digit();
            let r_digit = right[j].is_ascii_digit();
            if l_digit && r_digit {
                let l_start = i;
                while i < left.len() && left[i].is_ascii_digit() {
                    i += 1;
                }
                let r_start = j;
                while j < right.len() && right[j].is_ascii_digit() {
                    j += 1;
                }
                let l_run = &left[l_start..i];
                let r_run = &right[r_start..j];
                let l_sig = l_run
                    .iter()
                    .position(|&b| b != b'0')
                    .map_or(&[][..], |pos| &l_run[pos..]);
                let r_sig = r_run
                    .iter()
                    .position(|&b| b != b'0')
                    .map_or(&[][..], |pos| &r_run[pos..]);
                let ord = l_sig.len().cmp(&r_sig.len()).then_with(|| l_sig.cmp(r_sig));
                if ord != CmpOrdering::Equal {
                    return ord;
                }
            } else if l_digit {
                let ord = b'0'.cmp(&fold(right[j]));
                if ord != CmpOrdering::Equal {
                    return ord;
                }
                unreachable!("non-digit byte cannot equal b'0'");
            } else if r_digit {
                let ord = fold(left[i]).cmp(&b'0');
                if ord != CmpOrdering::Equal {
                    return ord;
                }
                unreachable!("non-digit byte cannot equal b'0'");
            } else {
                let ord = fold(left[i]).cmp(&fold(right[j]));
                if ord != CmpOrdering::Equal {
                    return ord;
                }
                i += 1;
                j += 1;
            }
        }
        left.len()
            .saturating_sub(i)
            .cmp(&right.len().saturating_sub(j))
    }

    #[test]
    fn natural_sort_keys_match_reference_oracle_and_expansion_bounds() {
        let long_254 = format!("n{}", "9".repeat(254));
        let long_255 = format!("n1{}", "0".repeat(254));
        let long_255_padded = format!("n0001{}", "0".repeat(254));
        let long_256 = format!("n1{}", "0".repeat(255));
        let alt_digits = "1a1a1a1a1a1";
        let alt_zero_nul = b"0\x000\x000\x000";
        let corpus: Vec<&[u8]> = vec![
            b"",
            b" ",
            b"!",
            b"0",
            b"00",
            b"000",
            b"01",
            b"1",
            b"02",
            b"2",
            b"9",
            b"10",
            b"010",
            b"100",
            b"-2",
            b"-10",
            b"+2",
            b"+10",
            b"1.2",
            b"1.02",
            b"1.9",
            b"1.10",
            b"v1",
            b"v1 ",
            b"v1.",
            b"v1:",
            b"v1a",
            b"v1.9",
            b"v1.09",
            b"v1.10",
            b"V1.9",
            b"V1.10",
            b"a01b",
            b"a1b",
            b"a1c",
            b"a\x000",
            b"a\x001",
            b"a\x0010",
            "item2".as_bytes(),
            "item10".as_bytes(),
            "item٢".as_bytes(),
            "item２".as_bytes(),
            long_254.as_bytes(),
            long_255.as_bytes(),
            long_255_padded.as_bytes(),
            long_256.as_bytes(),
            alt_digits.as_bytes(),
            alt_zero_nul.as_slice(),
        ];

        for case in [CaseSensitivity::Sensitive, CaseSensitivity::Insensitive] {
            for &a in &corpus {
                let ka = natural_key(a, case).unwrap();
                assert!(
                    ka.len() <= a.len().saturating_mul(2).saturating_add(1),
                    "single-level natural key exceeded 2*len+1 for {a:?}: {} > {}",
                    ka.len(),
                    2 * a.len() + 1
                );
                // Verify multi-level composite NUL-escaped bound too.
                let plan = SortPlan {
                    keys: vec![
                        SortSpec {
                            column: 0,
                            mode: SortMode::Natural,
                            direction: SortDirection::Ascending,
                            case_sensitivity: case,
                        },
                        SortSpec {
                            column: 1,
                            mode: SortMode::Text,
                            direction: SortDirection::Ascending,
                            case_sensitivity: case,
                        },
                    ],
                };
                let comp = plan.key(|col| if col == 0 { a } else { b"" }, 0).unwrap();
                assert!(
                    comp.len() <= a.len().saturating_mul(3).saturating_add(4),
                    "multi-level natural key exceeded 3*len+4 for {a:?}: {}",
                    comp.len()
                );

                for &b in &corpus {
                    let kb = natural_key(b, case).unwrap();
                    let expected = oracle_compare_natural(a, b, case);
                    assert_eq!(
                        ka.cmp(&kb),
                        expected,
                        "asc mismatch for {a:?} vs {b:?} ({case:?})"
                    );

                    // Single-level descending vs multi-level descending equivalence.
                    let single_desc = kb.cmp(&ka);
                    let multi_desc_plan = SortPlan {
                        keys: vec![
                            SortSpec {
                                column: 0,
                                mode: SortMode::Natural,
                                direction: SortDirection::Descending,
                                case_sensitivity: case,
                            },
                            SortSpec {
                                column: 1,
                                mode: SortMode::Natural,
                                direction: SortDirection::Ascending,
                                case_sensitivity: case,
                            },
                        ],
                    };
                    let m_a = multi_desc_plan
                        .key(|col| if col == 0 { a } else { b"x" }, 0)
                        .unwrap();
                    let m_b = multi_desc_plan
                        .key(|col| if col == 0 { b } else { b"x" }, 1)
                        .unwrap();
                    assert_eq!(
                        m_a.cmp(&m_b),
                        single_desc,
                        "multi-level desc mismatch for {a:?} vs {b:?} ({case:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn natural_sort_end_to_end_single_and_multi_level_parallel_and_spilled() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("versions.csv");
        let rows = [
            "v1.10,r2\n",
            "v1.09,r1\n",
            "V1.2,r3\n",
            "v1.9,r4\n",
            "v1.10,r10\n",
            "v1.10,r1\n",
            "v1.2,r0\n",
        ];
        let mut bytes = b"ver,rev\n".to_vec();
        for r in &rows {
            bytes.extend_from_slice(r.as_bytes());
        }
        fs::write(&source, &bytes).unwrap();
        let session = Session::open(
            &source,
            crate::OpenOptions {
                header_mode: HeaderMode::FirstRow,
                delimiter: Some(b','),
                ..crate::OpenOptions::default()
            },
        )
        .unwrap();
        let index = session
            .start_indexing(IndexConfig {
                checkpoint_every: 1,
                ..IndexConfig::default()
            })
            .unwrap()
            .wait()
            .unwrap();

        // Single-level insensitive ascending: V1.2 == v1.2 (stable order), v1.09 == v1.9 (stable order), v1.10 last.
        let single_asc = SortPlan::from(SortSpec {
            column: 0,
            mode: SortMode::Natural,
            direction: SortDirection::Ascending,
            case_sensitivity: CaseSensitivity::Insensitive,
        });
        let dest_single = directory.path().join("single-asc.csv");
        let SortOutcome::Complete(summary) = session
            .start_create_sorted_working_copy_with_options(
                BTreeMap::new(),
                BTreeMap::new(),
                single_asc.clone(),
                &dest_single,
                SortOptions {
                    temporary_directory: Some(directory.path()),
                    source_index: Some(&index),
                    threads: Some(4),
                    memory_budget_bytes: Some(128),
                },
            )
            .unwrap()
            .wait()
            .unwrap()
        else {
            panic!("cancelled");
        };
        assert_eq!(
            fs::read_to_string(&dest_single).unwrap(),
            "ver,rev\nV1.2,r3\nv1.2,r0\nv1.09,r1\nv1.9,r4\nv1.10,r2\nv1.10,r10\nv1.10,r1\n"
        );
        assert!(
            summary.peak_temporary_bytes
                <= estimate_sort_plan_temporary_bytes(
                    bytes.len() as u64 * 4,
                    rows.len() as u64,
                    &single_asc
                )
        );

        // Multi-level: col 0 Natural Desc (insensitive), col 1 Natural Asc (sensitive).
        let multi = SortPlan {
            keys: vec![
                SortSpec {
                    column: 0,
                    mode: SortMode::Natural,
                    direction: SortDirection::Descending,
                    case_sensitivity: CaseSensitivity::Insensitive,
                },
                SortSpec {
                    column: 1,
                    mode: SortMode::Natural,
                    direction: SortDirection::Ascending,
                    case_sensitivity: CaseSensitivity::Sensitive,
                },
            ],
        };
        let dest_multi = directory.path().join("multi.csv");
        let SortOutcome::Complete(multi_summary) = session
            .start_create_sorted_working_copy_with_options(
                BTreeMap::new(),
                BTreeMap::new(),
                multi.clone(),
                &dest_multi,
                SortOptions {
                    temporary_directory: Some(directory.path()),
                    source_index: Some(&index),
                    threads: Some(4),
                    memory_budget_bytes: Some(128),
                },
            )
            .unwrap()
            .wait()
            .unwrap()
        else {
            panic!("cancelled");
        };
        assert_eq!(
            fs::read_to_string(&dest_multi).unwrap(),
            "ver,rev\nv1.10,r1\nv1.10,r2\nv1.10,r10\nv1.09,r1\nv1.9,r4\nv1.2,r0\nV1.2,r3\n"
        );
        assert!(
            multi_summary.peak_temporary_bytes
                <= estimate_sort_plan_temporary_bytes(
                    bytes.len() as u64 * 4,
                    rows.len() as u64,
                    &multi
                )
        );
        assert!(
            estimate_sort_plan_temporary_bytes(10_000, 100, &single_asc)
                > estimate_sort_temporary_bytes(10_000, 100)
        );
        assert!(
            estimate_sort_plan_temporary_bytes(10_000, 100, &multi)
                > estimate_multi_sort_temporary_bytes(10_000, 100, 2)
        );
    }
}
