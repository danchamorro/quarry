//! Frontend-neutral state machines for multi-file workflows (`CombineWorkflow`,
//! `JoinWorkflow`) and file inspection/recovery (`InspectWorkflow`).

use crate::compressed::{COMPRESSED_DESTINATION, DecompressionSlot, DecompressionSlots};
use crate::{CapturedDocument, DelimiterMode, Document, DocumentId, DocumentProbe, FailedOpen};
use quarry_core::{
    CombineExpansionGuard, CombineExpansionReport, CombineFolderOptions, CombineJob,
    CombineOptions, CombinePlan, CombineProgress, CombineSchemaMode, CombineSummary,
    CompressedOpenConfig, CompressedRawDecompressJob, CompressedSourceGuard, DecompressedCopy,
    Diagnostic, Encoding, HeaderMatchMode, HeaderMode, InspectionEdits, InspectionJob,
    InspectionOptions, InspectionProgress, InspectionReport, InspectionStatus, JoinCase,
    JoinConfig, JoinFormat, JoinHeader, JoinInput, JoinJob, JoinMode, JoinOutputColumn,
    JoinOutputOptions, JoinPlan, JoinProgress, JoinSource, JoinSummary,
    MAX_COMBINE_RECURSION_DEPTH, QuarryError, RecoveryJob, RecoverySummary, Session,
    SourceFileColumnOptions, SourcePreview, StorageSpace, WorkingCopyCleanup,
    analyze_join_with_working, check_combine_destination_against_expansion,
    check_combine_files_with_encoding, check_storage, expand_combine_folder,
    expand_combine_folder_cancellable, read_join_header_with_format, read_join_working_header,
    sort_combine_paths_naturally,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::thread::{self, JoinHandle};

// =============================================================================
// Combine Files workflow
// =============================================================================

type ExpandFolderResult = Result<Option<CombineExpansionReport>, QuarryError>;

/// UI-neutral controller for multi-file combination (Strict default + AlignByHeader v2).
pub struct CombineWorkflow {
    pub paths: Vec<PathBuf>,
    pub has_header: bool,
    pub delimiter: DelimiterMode,
    pub encoding: Option<Encoding>,
    pub schema_mode: CombineSchemaMode,
    pub header_match: HeaderMatchMode,
    pub include_source_file: bool,
    pub source_file_column_name: String,
    /// Frozen folder-expansion guard attached to the active selection (immutable until replaced
    /// by another successful expansion or `clear_paths()`).
    pub frozen_expansion: Option<CombineExpansionGuard>,
    /// Editable glob pattern for the *next* folder expansion.
    pub folder_glob: String,
    /// Editable recursion depth for the *next* folder expansion.
    pub folder_max_depth: usize,
    pub expansion_report: Option<CombineExpansionReport>,
    pub plan: Option<CombinePlan>,
    expanding: Option<(JoinHandle<ExpandFolderResult>, Arc<AtomicBool>)>,
    checking: Option<CombineJob<CombinePlan>>,
    writing: Option<CombineJob<CombineSummary>>,
    storage_check: Option<JoinHandle<Result<StorageSpace, String>>>,
    pub destination: Option<PathBuf>,
    pub space: Option<StorageSpace>,
    pub result: Option<CombineSummary>,
    pub message: Option<String>,
    pub problem_path: Option<PathBuf>,
    pub problem_index: Option<usize>,
    pub cancel_requested: bool,
}

impl Default for CombineWorkflow {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            has_header: true,
            delimiter: DelimiterMode::Auto,
            encoding: None,
            schema_mode: CombineSchemaMode::Strict,
            header_match: HeaderMatchMode::Exact,
            include_source_file: false,
            source_file_column_name: SourceFileColumnOptions::default().column_name,
            frozen_expansion: None,
            folder_glob: "*.csv".to_owned(),
            folder_max_depth: 0,
            expansion_report: None,
            plan: None,
            expanding: None,
            checking: None,
            writing: None,
            storage_check: None,
            destination: None,
            space: None,
            result: None,
            message: None,
            problem_path: None,
            problem_index: None,
            cancel_requested: false,
        }
    }
}

impl CombineWorkflow {
    pub fn busy(&self) -> bool {
        self.expanding.is_some()
            || self.checking.is_some()
            || self.writing.is_some()
            || self.storage_check.is_some()
    }

    pub fn is_expanding(&self) -> bool {
        self.expanding.is_some()
    }

    pub fn folder_root(&self) -> Option<&Path> {
        self.frozen_expansion.as_ref().map(|g| g.root.as_path())
    }

    pub fn running_writer(&self) -> bool {
        self.checking.is_some() || self.writing.is_some()
    }

    pub fn reserved_output(&self) -> Option<&Path> {
        self.destination.as_deref()
    }

    pub fn check_progress(&self) -> Option<CombineProgress> {
        self.checking.as_ref().map(CombineJob::progress)
    }

    pub fn write_progress(&self) -> Option<CombineProgress> {
        self.writing.as_ref().map(CombineJob::progress)
    }

    pub fn invalidate(&mut self) {
        self.plan = None;
        self.destination = None;
        self.space = None;
        self.result = None;
        self.message = None;
        self.problem_path = None;
        self.problem_index = None;
    }

    pub fn add_paths(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        if self.busy() {
            return;
        }
        let mut changed = false;
        for path in paths {
            if !self.paths.contains(&path) {
                self.paths.push(path);
                changed = true;
            }
        }
        if changed {
            self.invalidate();
        }
    }

    pub fn remove_path(&mut self, index: usize) {
        if self.busy() || index >= self.paths.len() {
            return;
        }
        self.paths.remove(index);
        self.invalidate();
    }

    pub fn move_path(&mut self, from: usize, to: usize) {
        if self.busy() || from >= self.paths.len() || to >= self.paths.len() || from == to {
            return;
        }
        let path = self.paths.remove(from);
        self.paths.insert(to, path);
        self.invalidate();
    }

    pub fn set_options(
        &mut self,
        delimiter: DelimiterMode,
        has_header: bool,
        encoding: Option<Encoding>,
    ) {
        if self.busy() {
            return;
        }
        let effective_header = if self.schema_mode == CombineSchemaMode::AlignByHeader {
            true
        } else {
            has_header
        };
        if self.delimiter != delimiter
            || self.has_header != effective_header
            || self.encoding != encoding
        {
            self.delimiter = delimiter;
            self.has_header = effective_header;
            self.encoding = encoding;
            self.invalidate();
        }
    }

    pub fn set_schema_mode(&mut self, schema_mode: CombineSchemaMode) {
        if self.busy() || self.schema_mode == schema_mode {
            return;
        }
        self.schema_mode = schema_mode;
        if schema_mode == CombineSchemaMode::AlignByHeader {
            self.has_header = true;
        }
        self.invalidate();
    }

    pub fn set_header_match(&mut self, header_match: HeaderMatchMode) {
        if self.busy() || self.header_match == header_match {
            return;
        }
        self.header_match = header_match;
        self.invalidate();
    }

    pub fn set_source_file_column(&mut self, enabled: bool, column_name: String) {
        if self.busy() {
            return;
        }
        if self.include_source_file != enabled || self.source_file_column_name != column_name {
            self.include_source_file = enabled;
            self.source_file_column_name = column_name;
            self.invalidate();
        }
    }

    pub fn set_folder_query(&mut self, glob: String, max_depth: usize) {
        if self.busy() {
            return;
        }
        self.folder_glob = glob;
        self.folder_max_depth = max_depth.min(MAX_COMBINE_RECURSION_DEPTH);
    }

    pub fn clear_paths(&mut self) {
        if self.busy() {
            return;
        }
        self.paths.clear();
        self.frozen_expansion = None;
        self.expansion_report = None;
        self.invalidate();
    }

    pub fn sort_paths_naturally(&mut self) {
        if self.busy() || self.paths.len() < 2 {
            return;
        }
        let before = self.paths.clone();
        let root = self.folder_root().map(Path::to_path_buf);
        sort_combine_paths_naturally(&mut self.paths, root.as_deref());
        if self.paths != before {
            self.invalidate();
        }
    }

    fn apply_expansion_report(&mut self, report: CombineExpansionReport) {
        self.invalidate();
        self.paths = report.selected.clone();
        self.frozen_expansion = Some(CombineExpansionGuard {
            root: report.root.clone(),
            glob: report.glob.clone(),
            max_depth: report.max_depth,
        });
        let matched = report.selected.len();
        self.expansion_report = Some(report);
        if matched < 2 {
            self.message = Some(format!(
                "Folder expansion matched {matched} file(s); select at least 2 files to combine."
            ));
        }
    }

    /// Expands a folder synchronously (primarily for tests/headless callers).
    /// On error, preserves the previous selection and frozen expansion guard atomically.
    pub fn expand_folder(&mut self, root: PathBuf, glob: String, max_depth: usize) {
        if self.busy() {
            return;
        }
        let clamped_depth = max_depth.min(MAX_COMBINE_RECURSION_DEPTH);
        let effective_glob = if glob.trim().is_empty() {
            "*.csv".to_owned()
        } else {
            glob.trim().to_owned()
        };
        self.folder_glob = effective_glob.clone();
        self.folder_max_depth = clamped_depth;
        match expand_combine_folder(CombineFolderOptions {
            root,
            glob: effective_glob,
            max_depth: clamped_depth,
            destination: None,
        }) {
            Ok(report) => self.apply_expansion_report(report),
            Err(error) => self.record_error(error),
        }
    }

    /// Starts non-blocking, cancellable background folder expansion.
    /// On failure or cancellation, preserves the previous selection and frozen guard atomically.
    pub fn start_expand_folder(&mut self, root: PathBuf, glob: String, max_depth: usize) {
        if self.busy() {
            return;
        }
        let clamped_depth = max_depth.min(MAX_COMBINE_RECURSION_DEPTH);
        let effective_glob = if glob.trim().is_empty() {
            "*.csv".to_owned()
        } else {
            glob.trim().to_owned()
        };
        self.folder_glob = effective_glob.clone();
        self.folder_max_depth = clamped_depth;
        self.message = None;
        self.problem_path = None;
        self.problem_index = None;
        self.cancel_requested = false;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let handle = thread::spawn(move || {
            expand_combine_folder_cancellable(
                CombineFolderOptions {
                    root,
                    glob: effective_glob,
                    max_depth: clamped_depth,
                    destination: None,
                },
                Some(cancel_worker.as_ref()),
            )
        });
        self.expanding = Some((handle, cancel));
    }

    fn record_error(&mut self, error: QuarryError) {
        self.problem_path = match &error {
            QuarryError::CombineFile { path, .. } => Some(path.clone()),
            _ => None,
        };
        self.problem_index = self.problem_path.as_deref().and_then(|prob| {
            self.paths.iter().position(|p| p == prob).or_else(|| {
                let prob_canon = prob.canonicalize().ok();
                self.paths.iter().position(|p| {
                    p.canonicalize().ok().as_ref().is_some_and(|pc| {
                        pc.as_path() == prob || prob_canon.as_ref().is_some_and(|canon| canon == pc)
                    })
                })
            })
        });
        self.message = Some(Diagnostic::from_error(&error).details());
    }

    pub fn start_check(&mut self, write_slot_available: bool) {
        if self.busy() {
            return;
        }
        if !write_slot_available {
            self.message = Some("Two file operations are already running.".into());
            return;
        }
        self.invalidate();
        self.cancel_requested = false;
        let source_file_column = if self.include_source_file {
            Some(SourceFileColumnOptions {
                column_name: self.source_file_column_name.clone(),
            })
        } else {
            None
        };
        match check_combine_files_with_encoding(
            self.paths.clone(),
            CombineOptions {
                delimiter: self.delimiter.delimiter(),
                has_header: self.has_header,
                schema_mode: self.schema_mode,
                header_match: self.header_match,
                source_file_column,
                relative_root: self.folder_root().map(Path::to_path_buf),
                expansion_guard: self.frozen_expansion.clone(),
            },
            self.encoding,
        ) {
            Ok(job) => self.checking = Some(job),
            Err(error) => self.record_error(error),
        }
    }

    pub fn prepare_destination(
        &mut self,
        destination: PathBuf,
        is_protected: impl Fn(&Path) -> bool,
    ) {
        if self.busy() {
            return;
        }
        if quarry_core::is_compressed_destination(&destination) {
            self.space = None;
            self.destination = None;
            self.message = Some(COMPRESSED_DESTINATION.into());
            return;
        }
        if let Some(guard) = self.frozen_expansion.as_ref()
            && let Err(error) = check_combine_destination_against_expansion(
                &destination,
                &guard.root,
                &guard.glob,
                guard.max_depth,
            )
        {
            self.space = None;
            self.destination = None;
            self.record_error(error);
            return;
        }
        if is_protected(&destination) {
            self.space = None;
            self.destination = None;
            self.message = Some(
                "This file is open or being written in another tab. Choose another output.".into(),
            );
            return;
        }
        let Some(plan) = self.plan.as_ref() else {
            return;
        };
        self.message = None;
        self.space = None;
        let required = plan.output_bytes;
        let path = destination.clone();
        self.storage_check = Some(thread::spawn(move || {
            if path.try_exists().map_err(|error| error.to_string())? {
                return Err(
                    "The output file already exists. Choose a new file name; existing files are never overwritten."
                        .into(),
                );
            }
            check_storage(
                path.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
                required,
            )
            .map_err(|error| error.to_string())
        }));
        self.destination = Some(destination);
    }

    pub fn start_write(
        &mut self,
        write_slot_available: bool,
        is_protected: impl Fn(&Path) -> bool,
    ) {
        if self.busy() {
            return;
        }
        if !write_slot_available {
            self.message = Some("Two file operations are already running.".into());
            return;
        }
        let Some(destination) = self.destination.clone() else {
            return;
        };
        if self.space.is_none() {
            return;
        }
        if is_protected(&destination) {
            self.message = Some(
                "The output is now reserved by another operation. Choose a different path.".into(),
            );
            return;
        }
        let Some(plan) = self.plan.take() else {
            return;
        };
        self.message = None;
        self.cancel_requested = false;
        match plan.start_write(destination) {
            Ok(job) => self.writing = Some(job),
            Err(error) => {
                self.record_error(error);
                self.space = None;
            }
        }
    }

    pub fn cancel(&mut self) {
        if let Some((_, cancel)) = &self.expanding {
            cancel.store(true, AtomicOrdering::Release);
        }
        if let Some(job) = &self.checking {
            job.cancel();
        }
        if let Some(job) = &self.writing {
            job.cancel();
        }
        self.cancel_requested = true;
    }

    /// Returns `true` when any job transitioned or updated visible state.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if self
            .expanding
            .as_ref()
            .is_some_and(|(handle, _)| handle.is_finished())
        {
            changed = true;
            let (handle, cancel) = self.expanding.take().unwrap();
            let cancelled = self.cancel_requested || cancel.load(AtomicOrdering::Acquire);
            match handle.join() {
                Ok(Ok(Some(_))) | Ok(Ok(None)) | Ok(Err(_)) if cancelled => {
                    self.message = Some("Folder expansion cancelled.".into());
                }
                Ok(Ok(Some(report))) => self.apply_expansion_report(report),
                Ok(Ok(None)) => {
                    self.message = Some("Folder expansion cancelled.".into());
                }
                Ok(Err(error)) => self.record_error(error),
                Err(_) => {
                    self.message = Some("Folder expansion failed unexpectedly.".into());
                }
            }
            self.cancel_requested = false;
        }
        if self
            .checking
            .as_ref()
            .is_some_and(|job| job.progress().done)
        {
            changed = true;
            match self.checking.take().unwrap().wait() {
                Ok(Some(plan)) => self.plan = Some(plan),
                Ok(None) => {
                    self.message = Some("File check cancelled. No output was written.".into());
                }
                Err(error) => self.record_error(error),
            }
            self.cancel_requested = false;
        }
        if self
            .storage_check
            .as_ref()
            .is_some_and(|job| job.is_finished())
        {
            changed = true;
            match self.storage_check.take().unwrap().join() {
                Ok(Ok(space)) => self.space = Some(space),
                Ok(Err(error)) => {
                    self.destination = None;
                    self.message = Some(error);
                }
                Err(_) => {
                    self.destination = None;
                    self.message =
                        Some("The storage check failed. Choose the output again.".into());
                }
            }
        }
        if self.writing.as_ref().is_some_and(|job| job.progress().done) {
            changed = true;
            match self.writing.take().unwrap().wait() {
                Ok(Some(result)) => self.result = Some(result),
                Ok(None) => {
                    self.message =
                        Some("Combination cancelled. No combined file was published.".into());
                }
                Err(error) => {
                    self.record_error(error);
                    self.plan = None;
                    self.space = None;
                }
            }
            self.cancel_requested = false;
        }
        changed
    }
}

// =============================================================================
// 4-mode Join Files workflow (Inner, Left, Right, Full Outer) with DocumentLeases
// =============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinOutputColumnDraft {
    pub source: JoinSource,
    pub column: usize,
    pub included: bool,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinMatchRate {
    /// Exact percentage label: `"—"` (0 input rows), `"0%"` (exact zero), `"<0.1%"`,
    /// `"0.1%"`..`"99.9%"`, `">99.9%"`, or `"100%"` (exact 100%).
    pub percentage: String,
    /// Human-readable count and percentage summary (or `"No input rows"` when input_rows == 0).
    pub summary: String,
    pub matching_rows: u64,
    pub input_rows: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinSideMatchSummary {
    pub role: &'static str,
    pub input_name: String,
    pub input_rows: u64,
    pub matching_rows: u64,
    pub unmatched_rows: u64,
    pub empty_key_rows: u64,
    pub duplicate_groups: u64,
    pub match_rate: JoinMatchRate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinPreviewCell {
    Value(String),
    Empty,
    /// Value could not be sampled within the preview byte budget (never mislabeled as empty).
    Omitted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinAnalysisPreview {
    pub mode: JoinMode,
    pub output_rows: u64,
    pub output_bytes: u64,
    pub matching_pairs: u64,
    pub many_to_many_groups: u64,
    pub many_to_many_pairs: u64,
    pub zero_matches: bool,
    pub zero_match_explanation: Option<String>,
    pub sides: [JoinSideMatchSummary; 2],
    pub output_headers: Vec<String>,
    pub sample_rows: Vec<Vec<JoinPreviewCell>>,
    pub total_preview_rows: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinEarlyPreview {
    pub output_headers: Vec<String>,
    pub sample_rows: Vec<Vec<JoinPreviewCell>>,
    pub main_sample_count: usize,
    pub additional_sample_count: usize,
    pub skipped_clipped_keys: bool,
}

const MAX_JOIN_PREVIEW_DISPLAY_ROWS: usize = 10;
const MAX_JOIN_EARLY_PREVIEW_ROWS: usize = 5;

fn format_join_count(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format an exact per-side match rate (`matching_rows / input_rows`) using overflow-free
/// integer arithmetic. Never displays `"0%"` or `"100%"` unless exact (`"<0.1%"` / `">99.9%"`),
/// and displays `"—"` / `"No input rows"` when `input_rows == 0`.
pub fn format_join_match_rate(matching_rows: u64, input_rows: u64) -> JoinMatchRate {
    if input_rows == 0 {
        return JoinMatchRate {
            percentage: "—".to_owned(),
            summary: "No input rows".to_owned(),
            matching_rows: 0,
            input_rows: 0,
        };
    }
    let clamped_matching = matching_rows.min(input_rows);
    let percentage = if clamped_matching == 0 {
        "0%".to_owned()
    } else if clamped_matching == input_rows {
        "100%".to_owned()
    } else {
        // Exact round-half-up to tenths of a percent: round(matching * 1000 / input).
        let num = u128::from(clamped_matching) * 2_000;
        let den = u128::from(input_rows);
        let tenths = (num + den) / (den * 2);
        if tenths == 0 {
            "<0.1%".to_owned()
        } else if tenths >= 1_000 {
            ">99.9%".to_owned()
        } else {
            format!("{}.{}%", tenths / 10, tenths % 10)
        }
    };
    let summary = format!(
        "{} / {} matched ({percentage})",
        format_join_count(clamped_matching),
        format_join_count(input_rows)
    );
    JoinMatchRate {
        percentage,
        summary,
        matching_rows: clamped_matching,
        input_rows,
    }
}

/// Explain the output of a zero-match join for the selected join mode.
pub fn format_join_zero_match_explanation(
    mode: JoinMode,
    main_name: &str,
    additional_name: &str,
    input_rows: [u64; 2],
    output_rows: u64,
) -> String {
    let row_word = |n: u64| if n == 1 { "row" } else { "rows" };
    match mode {
        JoinMode::Inner => {
            "Zero matches found. The output is empty (0 rows) because Inner join includes only matching rows."
                .to_owned()
        }
        JoinMode::Left => format!(
            "Zero matches found. Left join keeps all {} {} from Main ({main_name}); all Additional ({additional_name}) columns will be empty.",
            format_join_count(input_rows[0]),
            row_word(input_rows[0]),
        ),
        JoinMode::Right => format!(
            "Zero matches found. Right join keeps all {} {} from Additional ({additional_name}); all Main ({main_name}) columns will be empty.",
            format_join_count(input_rows[1]),
            row_word(input_rows[1]),
        ),
        JoinMode::Full => format!(
            "Zero matches found. Full Outer join keeps all unmatched rows from both inputs ({} {} from Main ({main_name}) and {} {} from Additional ({additional_name}); {} output {} total) with empty columns for the opposite input.",
            format_join_count(input_rows[0]),
            row_word(input_rows[0]),
            format_join_count(input_rows[1]),
            row_word(input_rows[1]),
            format_join_count(output_rows),
            row_word(output_rows),
        ),
    }
}

#[derive(Clone, Debug)]
pub enum JoinSideSource {
    File(PathBuf),
    OpenTab {
        doc_id: DocumentId,
        label: String,
        path: PathBuf,
    },
}

/// UI-neutral controller for 4-mode Join Files with composite keys, output column ordering,
/// Preview, safety confirmations, and `DocumentLease` (`JOIN_INPUT_RESERVED`) protection.
pub struct JoinWorkflow {
    pub sides: [Option<JoinSideSource>; 2],
    captured: [Option<CapturedDocument>; 2],
    probes: [Option<DocumentProbe>; 2],
    pub headers: [Option<JoinHeader>; 2],
    pub formats: [JoinFormat; 2],
    pub mode: JoinMode,
    pub keys: Vec<[usize; 2]>,
    pub ignore_ascii_case: bool,
    pub output_columns: Vec<JoinOutputColumnDraft>,
    pub output_has_header: bool,
    pub require_unique: [bool; 2],
    pub acknowledge_expansion: bool,
    pub acknowledge_layout: bool,
    pub temporary: PathBuf,
    header_jobs: [Option<JoinJob<JoinHeader>>; 2],
    checking: Option<JoinJob<JoinPlan>>,
    writing: Option<JoinJob<JoinSummary>>,
    cleanups: Vec<JoinHandle<Result<(), String>>>,
    retired_ops: Vec<(JoinHandle<()>, Option<PathBuf>, usize)>,
    pub plan: Option<JoinPlan>,
    pub result: Option<JoinSummary>,
    pub destination: Option<PathBuf>,
    pub output_delimiter: u8,
    pub message: Option<String>,
    pub cancel_requested: bool,
}

impl JoinWorkflow {
    pub fn new(temporary: PathBuf) -> Self {
        Self {
            sides: [None, None],
            captured: [None, None],
            probes: [None, None],
            headers: [None, None],
            formats: [JoinFormat::default(); 2],
            mode: JoinMode::Left,
            keys: vec![[0, 0]],
            ignore_ascii_case: false,
            output_columns: Vec::new(),
            output_has_header: true,
            require_unique: [false, false],
            acknowledge_expansion: false,
            acknowledge_layout: false,
            temporary,
            header_jobs: [None, None],
            checking: None,
            writing: None,
            cleanups: Vec::new(),
            retired_ops: Vec::new(),
            plan: None,
            result: None,
            destination: None,
            output_delimiter: b',',
            message: None,
            cancel_requested: false,
        }
    }

    pub fn active_operation_count(&self) -> usize {
        self.header_jobs.iter().filter(|j| j.is_some()).count()
            + usize::from(self.checking.is_some())
            + usize::from(self.writing.is_some())
            + self.retired_ops.iter().map(|(_, _, n)| *n).sum::<usize>()
    }

    pub fn running_operation(&self) -> bool {
        self.active_operation_count() > 0
    }

    pub fn busy(&self) -> bool {
        self.header_jobs.iter().any(Option::is_some)
            || self.checking.is_some()
            || self.writing.is_some()
    }

    pub fn reserved_output(&self) -> Option<&Path> {
        self.destination.as_deref()
    }

    pub fn reserved_outputs(&self) -> Vec<&Path> {
        let mut out = Vec::new();
        if let Some(dest) = self.destination.as_deref() {
            out.push(dest);
        }
        out.extend(self.retired_reserved_outputs());
        out
    }

    pub fn retired_reserved_outputs(&self) -> Vec<&Path> {
        self.retired_ops
            .iter()
            .filter_map(|(_, dest, _)| dest.as_deref())
            .collect()
    }

    pub fn analysis_progress(&self) -> Option<JoinProgress> {
        self.checking.as_ref().map(JoinJob::progress)
    }

    pub fn write_progress(&self) -> Option<JoinProgress> {
        self.writing.as_ref().map(JoinJob::progress)
    }

    pub fn needs_expansion_confirmation(&self) -> bool {
        self.plan
            .as_ref()
            .is_some_and(|plan| plan.analysis().many_to_many_groups > 0)
    }

    pub fn needs_layout_confirmation(&self) -> bool {
        self.plan
            .as_ref()
            .is_some_and(|plan| plan.analysis().new_columns != [0, 0])
    }

    pub fn confirmations_complete(&self) -> bool {
        (!self.needs_expansion_confirmation() || self.acknowledge_expansion)
            && (!self.needs_layout_confirmation() || self.acknowledge_layout)
    }

    pub fn invalidate_plan(&mut self) {
        if let Some(plan) = self.plan.take() {
            self.cleanups.push(thread::spawn(move || {
                plan.release().map_err(|error| error.to_string())
            }));
        }
        self.result = None;
        self.destination = None;
        self.acknowledge_expansion = false;
        self.acknowledge_layout = false;
        self.message = None;
    }

    fn side_busy(&self, side: usize) -> bool {
        self.header_jobs[side].is_some() || self.checking.is_some() || self.writing.is_some()
    }

    pub fn clear_side(&mut self, side: usize) {
        if side >= 2 || self.side_busy(side) {
            return;
        }
        self.invalidate_plan();
        self.sides[side] = None;
        self.captured[side] = None;
        self.probes[side] = None;
        self.headers[side] = None;
        self.rebuild_output_columns();
    }

    pub fn set_file_side(
        &mut self,
        side: usize,
        path: PathBuf,
        write_slot_available: bool,
    ) -> Result<(), String> {
        if side >= 2 {
            return Err("Invalid join side.".into());
        }
        if self.side_busy(side) {
            return Err("Wait for the active join step to finish.".into());
        }
        if !write_slot_available {
            let msg = "Two file operations are already running.".to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        match read_join_header_with_format(path.clone(), self.formats[side]) {
            Ok(job) => {
                self.invalidate_plan();
                self.captured[side] = None;
                self.probes[side] = None;
                self.headers[side] = None;
                self.sides[side] = Some(JoinSideSource::File(path));
                self.header_jobs[side] = Some(job);
                Ok(())
            }
            Err(error) => {
                let msg = Diagnostic::from_error(&error).details();
                self.message = Some(msg.clone());
                Err(msg)
            }
        }
    }

    /// Toggles whether a file-backed input on `side` has a header row and reloads its columns.
    pub fn set_side_has_header(
        &mut self,
        side: usize,
        has_header: bool,
        write_slot_available: bool,
    ) -> Result<(), String> {
        if side >= 2 {
            return Err("Invalid join side.".into());
        }
        if self.side_busy(side) {
            return Err("Wait for the active join step to finish.".into());
        }
        if self.formats[side].has_header == has_header {
            return Ok(());
        }
        if let Some(JoinSideSource::File(path)) = self.sides[side].clone() {
            if !write_slot_available {
                let msg = "Two file operations are already running.".to_owned();
                self.message = Some(msg.clone());
                return Err(msg);
            }
            let mut next_format = self.formats[side];
            next_format.has_header = has_header;
            match read_join_header_with_format(path, next_format) {
                Ok(job) => {
                    self.formats[side] = next_format;
                    self.invalidate_plan();
                    self.headers[side] = None;
                    self.header_jobs[side] = Some(job);
                    Ok(())
                }
                Err(error) => {
                    let msg = Diagnostic::from_error(&error).details();
                    self.message = Some(msg.clone());
                    Err(msg)
                }
            }
        } else {
            self.formats[side].has_header = has_header;
            Ok(())
        }
    }

    /// Captures an open hydrated document for `side` (0 = Main, 1 = Additional), acquiring a
    /// [`crate::DocumentLease`] (`JOIN_INPUT_RESERVED`) that protects the tab until cleared/closed.
    pub fn set_open_tab_side(
        &mut self,
        side: usize,
        doc_id: DocumentId,
        label: String,
        doc: &mut Document,
        write_slot_available: bool,
    ) -> Result<(), String> {
        if side >= 2 {
            return Err("Invalid join side.".into());
        }
        if self.side_busy(side) {
            return Err("Wait for the active join step to finish.".into());
        }
        if !write_slot_available {
            let msg = "Two file operations are already running.".to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        let replacing_same_tab = matches!(
            self.sides[side],
            Some(JoinSideSource::OpenTab { doc_id: existing, .. }) if existing == doc_id
        );
        if replacing_same_tab {
            // Release our own reservation on the same tab before re-capturing it.
            self.invalidate_plan();
            self.captured[side] = None;
            self.probes[side] = None;
            self.headers[side] = None;
            self.sides[side] = None;
        }
        let captured = match doc.capture_join_document(doc_id.raw()) {
            Ok(captured) => captured,
            Err(error) => {
                if replacing_same_tab {
                    self.rebuild_output_columns();
                }
                self.message = Some(error.clone());
                return Err(error);
            }
        };
        let path = captured.path.clone();
        let probe = DocumentProbe::capture(doc_id.raw(), doc);
        let working = captured.source.clone();
        let known_cols = captured.columns;
        match read_join_working_header(working, known_cols) {
            Ok(job) => {
                self.invalidate_plan();
                self.headers[side] = None;
                self.sides[side] = Some(JoinSideSource::OpenTab {
                    doc_id,
                    label,
                    path,
                });
                self.captured[side] = Some(captured);
                self.probes[side] = Some(probe);
                self.header_jobs[side] = Some(job);
                Ok(())
            }
            Err(error) => {
                drop(captured);
                drop(probe);
                if replacing_same_tab {
                    self.rebuild_output_columns();
                }
                let msg = Diagnostic::from_error(&error).details();
                self.message = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub fn set_mode(&mut self, mode: JoinMode) {
        if self.busy() || self.mode == mode {
            return;
        }
        self.mode = mode;
        self.invalidate_plan();
    }

    pub fn set_ignore_ascii_case(&mut self, ignore: bool) {
        if self.busy() || self.ignore_ascii_case == ignore {
            return;
        }
        self.ignore_ascii_case = ignore;
        self.invalidate_plan();
    }

    pub fn set_require_unique(&mut self, side: usize, required: bool) {
        if side >= 2 || self.busy() || self.require_unique[side] == required {
            return;
        }
        self.require_unique[side] = required;
        self.invalidate_plan();
    }

    pub fn add_key_pair(&mut self) {
        if self.busy() || self.keys.len() >= 16 {
            return;
        }
        let max_main = self.headers[0]
            .as_ref()
            .map_or(1, |h| h.columns.len().max(1));
        let max_add = self.headers[1]
            .as_ref()
            .map_or(1, |h| h.columns.len().max(1));
        let used_main: BTreeSet<usize> = self.keys.iter().map(|k| k[0]).collect();
        let used_add: BTreeSet<usize> = self.keys.iter().map(|k| k[1]).collect();
        let next_main = (0..max_main).find(|c| !used_main.contains(c)).unwrap_or(0);
        let next_add = (0..max_add).find(|c| !used_add.contains(c)).unwrap_or(0);
        self.keys.push([next_main, next_add]);
        self.invalidate_plan();
    }

    pub fn remove_key_pair(&mut self, index: usize) {
        if self.busy() || self.keys.len() <= 1 || index >= self.keys.len() {
            return;
        }
        self.keys.remove(index);
        self.invalidate_plan();
    }

    pub fn set_key_column(&mut self, pair_index: usize, side: usize, column: usize) {
        if self.busy() || pair_index >= self.keys.len() || side >= 2 {
            return;
        }
        if self.keys[pair_index][side] != column {
            self.keys[pair_index][side] = column;
            self.invalidate_plan();
        }
    }

    pub fn toggle_output_column(&mut self, index: usize, included: bool) {
        if self.busy() || index >= self.output_columns.len() {
            return;
        }
        if self.output_columns[index].included != included {
            self.output_columns[index].included = included;
            self.invalidate_plan();
        }
    }

    pub fn move_output_column(&mut self, from: usize, to: usize) {
        if self.busy()
            || from >= self.output_columns.len()
            || to >= self.output_columns.len()
            || from == to
        {
            return;
        }
        let col = self.output_columns.remove(from);
        self.output_columns.insert(to, col);
        self.invalidate_plan();
    }

    fn rebuild_output_columns(&mut self) {
        self.output_columns.clear();
        let mut seen_names: BTreeMap<String, usize> = BTreeMap::new();
        for (side_ix, source) in [JoinSource::Main, JoinSource::Additional]
            .into_iter()
            .enumerate()
        {
            let Some(header) = self.headers[side_ix].as_ref() else {
                continue;
            };
            for (col_ix, raw_name) in header.columns.iter().enumerate() {
                let base = if raw_name.is_empty() {
                    format!("Column {}", col_ix + 1)
                } else {
                    raw_name.clone()
                };
                let count = seen_names.entry(base.clone()).or_insert(0);
                *count += 1;
                let name = if *count > 1 && source == JoinSource::Additional {
                    format!("{base} (Additional)")
                } else {
                    base
                };
                self.output_columns.push(JoinOutputColumnDraft {
                    source,
                    column: col_ix,
                    included: true,
                    name,
                });
            }
        }
        self.output_has_header = self.headers.iter().flatten().any(|h| h.has_header);
        if let Some(main_header) = self.headers[0].as_ref() {
            self.output_delimiter = main_header.delimiter;
        }
        // Clamp key indices into valid column ranges.
        let main_len = self.headers[0]
            .as_ref()
            .map_or(1, |h| h.columns.len().max(1));
        let add_len = self.headers[1]
            .as_ref()
            .map_or(1, |h| h.columns.len().max(1));
        for pair in &mut self.keys {
            pair[0] = pair[0].min(main_len - 1);
            pair[1] = pair[1].min(add_len - 1);
        }
    }

    pub fn ready_to_analyze(&self) -> bool {
        let open_tabs_captured = (0..2).all(|side| {
            !matches!(self.sides[side], Some(JoinSideSource::OpenTab { .. }))
                || self.captured[side].is_some()
        });
        !self.busy()
            && open_tabs_captured
            && self.sides[0].is_some()
            && self.sides[1].is_some()
            && self.headers[0].is_some()
            && self.headers[1].is_some()
            && !self.keys.is_empty()
            && self.output_columns.iter().any(|c| c.included)
    }

    pub fn start_analysis(&mut self, write_slot_available: bool) {
        if self.busy() {
            return;
        }
        if !write_slot_available {
            self.message = Some("Two file operations are already running.".into());
            return;
        }
        if !self.ready_to_analyze() {
            self.message = Some(
                "Select both Main and Additional inputs, at least one key pair, and at least one output column."
                    .into(),
            );
            return;
        }
        self.invalidate_plan();
        self.cancel_requested = false;

        let path_for = |side: usize| -> PathBuf {
            match self.sides[side].as_ref().unwrap() {
                JoinSideSource::File(p) => p.clone(),
                JoinSideSource::OpenTab { path, .. } => path.clone(),
            }
        };
        let main_keys: Vec<usize> = self.keys.iter().map(|k| k[0]).collect();
        let add_keys: Vec<usize> = self.keys.iter().map(|k| k[1]).collect();
        let inputs = [
            JoinInput {
                path: path_for(0),
                key_columns: main_keys,
                delimiter: self.headers[0].as_ref().map(|h| h.delimiter),
                has_header: self.headers[0].as_ref().is_some_and(|h| h.has_header),
                encoding: self.headers[0].as_ref().map(|h| h.encoding),
                require_unique: self.require_unique[0],
                expected_version: self.headers[0].as_ref().map(|h| h.source_version.clone()),
            },
            JoinInput {
                path: path_for(1),
                key_columns: add_keys,
                delimiter: self.headers[1].as_ref().map(|h| h.delimiter),
                has_header: self.headers[1].as_ref().is_some_and(|h| h.has_header),
                encoding: self.headers[1].as_ref().map(|h| h.encoding),
                require_unique: self.require_unique[1],
                expected_version: self.headers[1].as_ref().map(|h| h.source_version.clone()),
            },
        ];
        let working = [
            self.captured[0].as_ref().map(|c| c.source.clone()),
            self.captured[1].as_ref().map(|c| c.source.clone()),
        ];
        let config = JoinConfig {
            mode: self.mode,
            case: if self.ignore_ascii_case {
                JoinCase::AsciiInsensitive
            } else {
                JoinCase::Sensitive
            },
            ..JoinConfig::default()
        };
        let selected_cols: Vec<JoinOutputColumn> = self
            .output_columns
            .iter()
            .filter(|c| c.included)
            .map(|c| JoinOutputColumn {
                source: c.source,
                column: c.column,
                name: (!c.name.trim().is_empty()).then(|| c.name.clone()),
            })
            .collect();
        let known_widths = [
            self.headers[0].as_ref().map_or(0, |h| h.columns.len()),
            self.headers[1].as_ref().map_or(0, |h| h.columns.len()),
        ];
        let output_options = JoinOutputOptions {
            known_widths: Some(known_widths),
            columns: Some(selected_cols),
            include_header: Some(self.output_has_header),
        };
        match analyze_join_with_working(
            inputs,
            working,
            self.temporary.clone(),
            config,
            output_options,
        ) {
            Ok(job) => self.checking = Some(job),
            Err(error) => self.message = Some(Diagnostic::from_error(&error).details()),
        }
    }

    pub fn prepare_destination(
        &mut self,
        destination: PathBuf,
        is_protected: impl Fn(&Path) -> bool,
    ) -> Result<(), String> {
        if quarry_core::is_compressed_destination(&destination) {
            self.destination = None;
            let msg = COMPRESSED_DESTINATION.to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        if is_protected(&destination) {
            self.destination = None;
            let msg = "This file is open or being written in another tab. Choose another output."
                .to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        if destination.try_exists().unwrap_or(false) {
            self.destination = None;
            let msg = "The output file already exists. Choose a new file name; existing files are never overwritten.".to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        self.message = None;
        self.destination = Some(destination);
        Ok(())
    }

    pub fn start_write(
        &mut self,
        write_slot_available: bool,
        is_protected: impl Fn(&Path) -> bool,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("Wait for the active join step to finish.".into());
        }
        if !write_slot_available {
            let msg = "Two file operations are already running.".to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        if !self.confirmations_complete() {
            let msg =
                "Review and confirm the join safety checks before creating the output.".to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        let Some(destination) = self.destination.clone() else {
            return Err("Choose an output destination first.".into());
        };
        if is_protected(&destination) {
            let msg = "The output is now reserved by another operation. Choose a different path."
                .to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        let Some(plan) = self.plan.take() else {
            return Err("Run Preview before creating the joined file.".into());
        };
        self.message = None;
        self.cancel_requested = false;
        match plan.start_write_reviewed(
            destination,
            self.acknowledge_expansion,
            self.acknowledge_layout,
        ) {
            Ok(job) => {
                self.writing = Some(job);
                Ok(())
            }
            Err(error) => {
                let msg = Diagnostic::from_error(&error).details();
                self.message = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub fn cancel(&mut self) {
        for job in self.header_jobs.iter().flatten() {
            job.cancel();
        }
        if let Some(job) = &self.checking {
            job.cancel();
        }
        if let Some(job) = &self.writing {
            job.cancel();
        }
        self.cancel_requested = true;
    }

    /// Clears any open-tab side selections and headers whose captures are being released so
    /// subsequent analyses cannot fall back to unedited disk files.
    fn clear_open_tab_sides(&mut self) {
        let mut cleared_any = false;
        for side in 0..2 {
            if matches!(self.sides[side], Some(JoinSideSource::OpenTab { .. })) {
                self.sides[side] = None;
                self.headers[side] = None;
                cleared_any = true;
            }
            self.captured[side] = None;
            self.probes[side] = None;
        }
        if cleared_any {
            self.rebuild_output_columns();
        }
    }

    /// Non-blocking release used by UI dialog close handlers: signals cancellation and detaches
    /// any active workers, plan cleanup, and open-tab leases onto a background reaper thread so
    /// closing Join Files never blocks the UI thread while preserving write-slot and output
    /// reservations until the workers exit.
    pub fn release_all_async(&mut self) {
        self.cancel();
        let h0 = self.header_jobs[0].take();
        let h1 = self.header_jobs[1].take();
        let checking = self.checking.take();
        let writing = self.writing.take();
        let plan = self.plan.take();
        let cleanups = std::mem::take(&mut self.cleanups);
        let op_count = usize::from(h0.is_some())
            + usize::from(h1.is_some())
            + usize::from(checking.is_some())
            + usize::from(writing.is_some());
        let reserved_dest = writing.is_some().then(|| self.destination.take()).flatten();
        if reserved_dest.is_none() {
            self.destination = None;
        }
        // Keep captures alive until active workers exit; clear open-tab side selections immediately
        // so reopening Join cannot silently fall back to unedited disk files.
        let mut cleared_any = false;
        for side in 0..2 {
            if matches!(self.sides[side], Some(JoinSideSource::OpenTab { .. })) {
                self.sides[side] = None;
                self.headers[side] = None;
                cleared_any = true;
            }
        }
        let cap0 = self.captured[0].take();
        let cap1 = self.captured[1].take();
        let probe0 = self.probes[0].take();
        let probe1 = self.probes[1].take();
        if cleared_any {
            self.rebuild_output_columns();
        }
        if op_count > 0 || plan.is_some() || !cleanups.is_empty() {
            let handle = thread::spawn(move || {
                if let Some(job) = h0 {
                    let _ = job.wait();
                }
                if let Some(job) = h1 {
                    let _ = job.wait();
                }
                if let Some(job) = checking
                    && let Ok(Some(p)) = job.wait()
                {
                    let _ = p.release();
                }
                if let Some(job) = writing {
                    let _ = job.wait();
                }
                if let Some(p) = plan {
                    let _ = p.release();
                }
                for cleanup in cleanups {
                    let _ = cleanup.join();
                }
                drop((cap0, cap1, probe0, probe1));
            });
            self.retired_ops.push((handle, reserved_dest, op_count));
        }
    }

    /// Synchronously releases all open-tab `DocumentLease`s, workers, and analyzed workspaces.
    pub fn release_all(&mut self) {
        self.cancel();
        for slot in &mut self.header_jobs {
            if let Some(job) = slot.take() {
                let _ = job.wait();
            }
        }
        if let Some(job) = self.checking.take()
            && let Ok(Some(plan)) = job.wait()
        {
            let _ = plan.release();
        }
        if let Some(job) = self.writing.take() {
            let _ = job.wait();
        }
        if let Some(plan) = self.plan.take() {
            let _ = plan.release();
        }
        for cleanup in self.cleanups.drain(..) {
            let _ = cleanup.join();
        }
        for (handle, _, _) in self.retired_ops.drain(..) {
            let _ = handle.join();
        }
        self.clear_open_tab_sides();
        self.destination = None;
    }

    /// Returns `true` when any worker transitioned state.
    pub fn side_display_name(&self, side: usize) -> String {
        match self.sides.get(side).and_then(Option::as_ref) {
            None => if side == 0 { "Main" } else { "Additional" }.to_owned(),
            Some(JoinSideSource::File(p)) => p
                .file_name()
                .unwrap_or(p.as_os_str())
                .to_string_lossy()
                .into_owned(),
            Some(JoinSideSource::OpenTab { label, .. }) => label.clone(),
        }
    }

    /// Build the structured post-analysis preview summary (exact per-side match rates,
    /// mode-specific zero-match explanation, output headers, and sample rows).
    pub fn analysis_preview(&self) -> Option<JoinAnalysisPreview> {
        let plan = self.plan.as_ref()?;
        let a = plan.analysis();
        let main_name = self.side_display_name(0);
        let add_name = self.side_display_name(1);
        let zero_matches = a.matching_pairs == 0;
        let zero_match_explanation = zero_matches.then(|| {
            format_join_zero_match_explanation(
                self.mode,
                &main_name,
                &add_name,
                a.input_rows,
                a.output_rows,
            )
        });
        let sides = [
            JoinSideMatchSummary {
                role: "Main",
                input_name: main_name,
                input_rows: a.input_rows[0],
                matching_rows: a.matching_rows[0],
                unmatched_rows: a.unmatched_rows[0],
                empty_key_rows: a.empty_key_rows[0],
                duplicate_groups: a.duplicate_groups[0],
                match_rate: format_join_match_rate(a.matching_rows[0], a.input_rows[0]),
            },
            JoinSideMatchSummary {
                role: "Additional",
                input_name: add_name,
                input_rows: a.input_rows[1],
                matching_rows: a.matching_rows[1],
                unmatched_rows: a.unmatched_rows[1],
                empty_key_rows: a.empty_key_rows[1],
                duplicate_groups: a.duplicate_groups[1],
                match_rate: format_join_match_rate(a.matching_rows[1], a.input_rows[1]),
            },
        ];
        let output_headers: Vec<String> = if !a.output_headers.is_empty() {
            a.output_headers
                .iter()
                .enumerate()
                .map(|(ix, name)| {
                    if name.is_empty() {
                        format!("Column {}", ix + 1)
                    } else {
                        name.clone()
                    }
                })
                .collect()
        } else {
            let width = a.preview.first().map_or(0, Vec::len);
            (0..width).map(|ix| format!("Column {}", ix + 1)).collect()
        };
        let total_preview_rows = a.preview.len();
        let header_len = output_headers.len();
        let sample_rows = a
            .preview
            .iter()
            .take(MAX_JOIN_PREVIEW_DISPLAY_ROWS)
            .map(|row| {
                (0..header_len)
                    .map(|col_ix| match row.get(col_ix) {
                        Some(val) if val.is_empty() => JoinPreviewCell::Empty,
                        Some(val) => JoinPreviewCell::Value(val.clone()),
                        None => JoinPreviewCell::Omitted,
                    })
                    .collect()
            })
            .collect();
        Some(JoinAnalysisPreview {
            mode: self.mode,
            output_rows: a.output_rows,
            output_bytes: a.output_bytes,
            matching_pairs: a.matching_pairs,
            many_to_many_groups: a.many_to_many_groups,
            many_to_many_pairs: a.many_to_many_pairs,
            zero_matches,
            zero_match_explanation,
            sides,
            output_headers,
            sample_rows,
            total_preview_rows,
        })
    }

    /// Pre-analysis early preview showing selected output columns and bounded sample rows
    /// derived from each input's initial rows only (never provisional match counts or rates).
    pub fn early_preview(&self) -> Option<JoinEarlyPreview> {
        if self.plan.is_some()
            || self.checking.is_some()
            || self.writing.is_some()
            || self.result.is_some()
            || self.header_jobs.iter().any(Option::is_some)
        {
            return None;
        }
        let main_hdr = self.headers[0].as_ref()?;
        let add_hdr = self.headers[1].as_ref()?;
        let included: Vec<&JoinOutputColumnDraft> =
            self.output_columns.iter().filter(|c| c.included).collect();
        if included.is_empty() {
            return None;
        }
        let output_headers: Vec<String> = included
            .iter()
            .enumerate()
            .map(|(ix, col)| {
                if col.name.trim().is_empty() {
                    format!("Column {}", ix + 1)
                } else {
                    col.name.clone()
                }
            })
            .collect();

        #[derive(PartialEq, Eq)]
        enum EarlyKey {
            Exact(Vec<String>),
            Empty,
            Indeterminate,
        }

        let extract_key = |row: &[quarry_core::JoinSampleCell], side: usize| -> EarlyKey {
            if self.keys.is_empty() {
                return EarlyKey::Empty;
            }
            let mut key = Vec::with_capacity(self.keys.len());
            for pair in &self.keys {
                match row.get(pair[side]) {
                    None => return EarlyKey::Empty,
                    Some(cell) => match cell.display.as_deref() {
                        Some("") => return EarlyKey::Empty,
                        Some(value) if cell.complete => {
                            if self.ignore_ascii_case {
                                key.push(value.to_ascii_lowercase());
                            } else {
                                key.push(value.to_owned());
                            }
                        }
                        _ => return EarlyKey::Indeterminate,
                    },
                }
            }
            EarlyKey::Exact(key)
        };
        let project = |left: Option<&[quarry_core::JoinSampleCell]>,
                       right: Option<&[quarry_core::JoinSampleCell]>|
         -> Vec<JoinPreviewCell> {
            included
                .iter()
                .map(|col| {
                    let row = match col.source {
                        JoinSource::Main => left,
                        JoinSource::Additional => right,
                    };
                    let Some(row) = row else {
                        return JoinPreviewCell::Empty;
                    };
                    match row.get(col.column) {
                        None => JoinPreviewCell::Empty,
                        Some(cell) => match cell.display.as_deref() {
                            Some("") => JoinPreviewCell::Empty,
                            Some(val) => JoinPreviewCell::Value(val.to_owned()),
                            None => JoinPreviewCell::Omitted,
                        },
                    }
                })
                .collect()
        };

        let left_rows = &main_hdr.sample_rows;
        let right_rows = &add_hdr.sample_rows;
        let left_keys: Vec<EarlyKey> = left_rows.iter().map(|r| extract_key(r, 0)).collect();
        let right_keys: Vec<EarlyKey> = right_rows.iter().map(|r| extract_key(r, 1)).collect();
        let skipped_clipped_keys = left_keys
            .iter()
            .chain(right_keys.iter())
            .any(|k| matches!(k, EarlyKey::Indeterminate));

        let mut sample_rows: Vec<Vec<JoinPreviewCell>> = Vec::new();
        let mut right_matched = vec![false; right_rows.len()];

        match self.mode {
            JoinMode::Inner | JoinMode::Left | JoinMode::Full => {
                for (li, lrow) in left_rows.iter().enumerate() {
                    if sample_rows.len() >= MAX_JOIN_EARLY_PREVIEW_ROWS {
                        break;
                    }
                    if matches!(left_keys[li], EarlyKey::Indeterminate) {
                        continue;
                    }
                    let mut matched_any = false;
                    if let EarlyKey::Exact(ref lk) = left_keys[li] {
                        for (ri, rrow) in right_rows.iter().enumerate() {
                            if matches!(&right_keys[ri], EarlyKey::Exact(rk) if rk == lk) {
                                matched_any = true;
                                right_matched[ri] = true;
                                if sample_rows.len() < MAX_JOIN_EARLY_PREVIEW_ROWS {
                                    sample_rows.push(project(Some(lrow), Some(rrow)));
                                }
                            }
                        }
                    }
                    if !matched_any
                        && matches!(self.mode, JoinMode::Left | JoinMode::Full)
                        && sample_rows.len() < MAX_JOIN_EARLY_PREVIEW_ROWS
                    {
                        sample_rows.push(project(Some(lrow), None));
                    }
                }
                if self.mode == JoinMode::Full {
                    for (ri, rrow) in right_rows.iter().enumerate() {
                        if sample_rows.len() >= MAX_JOIN_EARLY_PREVIEW_ROWS {
                            break;
                        }
                        if matches!(right_keys[ri], EarlyKey::Indeterminate) {
                            continue;
                        }
                        if !right_matched[ri] {
                            sample_rows.push(project(None, Some(rrow)));
                        }
                    }
                }
            }
            JoinMode::Right => {
                for (ri, rrow) in right_rows.iter().enumerate() {
                    if sample_rows.len() >= MAX_JOIN_EARLY_PREVIEW_ROWS {
                        break;
                    }
                    if matches!(right_keys[ri], EarlyKey::Indeterminate) {
                        continue;
                    }
                    let mut matched_any = false;
                    if let EarlyKey::Exact(ref rk) = right_keys[ri] {
                        for (li, lrow) in left_rows.iter().enumerate() {
                            if matches!(&left_keys[li], EarlyKey::Exact(lk) if lk == rk) {
                                matched_any = true;
                                if sample_rows.len() < MAX_JOIN_EARLY_PREVIEW_ROWS {
                                    sample_rows.push(project(Some(lrow), Some(rrow)));
                                }
                            }
                        }
                    }
                    if !matched_any && sample_rows.len() < MAX_JOIN_EARLY_PREVIEW_ROWS {
                        sample_rows.push(project(None, Some(rrow)));
                    }
                }
            }
        }

        Some(JoinEarlyPreview {
            output_headers,
            sample_rows,
            main_sample_count: left_rows.len(),
            additional_sample_count: right_rows.len(),
            skipped_clipped_keys,
        })
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for side in 0..2 {
            if self.header_jobs[side]
                .as_ref()
                .is_some_and(|job| job.progress().done)
            {
                changed = true;
                match self.header_jobs[side].take().unwrap().wait() {
                    Ok(Some(header)) => {
                        self.headers[side] = Some(header);
                        self.rebuild_output_columns();
                    }
                    Ok(None) => {
                        self.message = Some("Column check cancelled.".into());
                    }
                    Err(error) => {
                        self.captured[side] = None;
                        self.probes[side] = None;
                        self.sides[side] = None;
                        self.message = Some(Diagnostic::from_error(&error).details());
                    }
                }
            }
        }
        if self
            .checking
            .as_ref()
            .is_some_and(|job| job.progress().done)
        {
            changed = true;
            match self.checking.take().unwrap().wait() {
                Ok(Some(plan)) => self.plan = Some(plan),
                Ok(None) => {
                    self.message = Some("Join preview cancelled. No output was written.".into());
                }
                Err(error) => {
                    self.message = Some(Diagnostic::from_error(&error).details());
                }
            }
            self.cancel_requested = false;
        }
        if self.writing.as_ref().is_some_and(|job| job.progress().done) {
            changed = true;
            match self.writing.take().unwrap().wait() {
                Ok(Some(summary)) => {
                    self.result = Some(summary);
                    // Release open-tab leases and clear open-tab selections so a later Preview
                    // cannot silently read unedited disk bytes without re-capturing.
                    self.clear_open_tab_sides();
                }
                Ok(None) => {
                    self.message = Some("Join cancelled. No joined file was published.".into());
                }
                Err(error) => {
                    self.message = Some(Diagnostic::from_error(&error).details());
                }
            }
            self.cancel_requested = false;
        }
        let mut remaining = Vec::with_capacity(self.cleanups.len());
        for handle in self.cleanups.drain(..) {
            if handle.is_finished() {
                changed = true;
                if let Ok(Err(err)) = handle.join() {
                    self.message = Some(err);
                }
            } else {
                remaining.push(handle);
            }
        }
        self.cleanups = remaining;
        let mut remaining_retired = Vec::with_capacity(self.retired_ops.len());
        for (handle, dest, ops) in self.retired_ops.drain(..) {
            if handle.is_finished() {
                changed = true;
                let _ = handle.join();
            } else {
                remaining_retired.push((handle, dest, ops));
            }
        }
        self.retired_ops = remaining_retired;
        changed
    }
}

impl Drop for JoinWorkflow {
    fn drop(&mut self) {
        self.release_all();
    }
}

// =============================================================================
// Inspect File & Recovery workflow
// =============================================================================

struct RawGzipDecompression {
    job: CompressedRawDecompressJob,
    cancelled: bool,
    _slot: DecompressionSlot,
}

const INSPECT_HEADER_OFFSET_UNSUPPORTED: &str = "Inspect File & Recovery is not supported for tabs with frozen header preamble rows. Reopen with Header offset set to 0 first.";

/// UI-neutral controller for file inspection, source previews, location jumps, and recovery copies.
pub struct InspectWorkflow {
    pub path: Option<PathBuf>,
    pub display_path: Option<PathBuf>,
    pub target_doc_id: Option<DocumentId>,
    pub delimiter: DelimiterMode,
    pub header_mode: HeaderMode,
    pub encoding: Option<Encoding>,
    header_offset_rows: usize,
    pub options: InspectionOptions,
    edits: InspectionEdits,
    session_for_compressed_guard: Option<Arc<Session>>,
    job: Option<InspectionJob>,
    recovery: Option<RecoveryJob>,
    raw_decompression: Option<RawGzipDecompression>,
    retired_jobs: Vec<(JoinHandle<()>, Option<PathBuf>, bool)>,
    pub report: Option<InspectionReport>,
    pub selected: BTreeSet<usize>,
    pub focused: usize,
    pub preview: Option<SourcePreview>,
    pub recovery_result: Option<RecoverySummary>,
    pub recovery_destination: Option<PathBuf>,
    pub message: Option<String>,
    pub operation_diagnostic: Option<Diagnostic>,
    working_directory: PathBuf,
    custom_working_directory: bool,
    require_zstd_checksum: bool,
    working_cleanup: WorkingCopyCleanup,
    decompression_slots: DecompressionSlots,
    // Declared last so private copy outlives any worker reading it.
    private_copy: Option<DecompressedCopy>,
}

impl InspectWorkflow {
    pub fn new(
        working_directory: PathBuf,
        custom_working_directory: bool,
        working_cleanup: WorkingCopyCleanup,
        decompression_slots: DecompressionSlots,
    ) -> Self {
        Self {
            path: None,
            display_path: None,
            target_doc_id: None,
            delimiter: DelimiterMode::Auto,
            header_mode: HeaderMode::Auto,
            encoding: None,
            header_offset_rows: 0,
            options: InspectionOptions::default(),
            edits: InspectionEdits::default(),
            session_for_compressed_guard: None,
            job: None,
            recovery: None,
            raw_decompression: None,
            retired_jobs: Vec::new(),
            report: None,
            selected: BTreeSet::new(),
            focused: 0,
            preview: None,
            recovery_result: None,
            recovery_destination: None,
            message: None,
            operation_diagnostic: None,
            working_directory,
            custom_working_directory,
            require_zstd_checksum: false,
            working_cleanup,
            decompression_slots,
            private_copy: None,
        }
    }

    pub fn set_working_directory(&mut self, directory: PathBuf, custom: bool) {
        self.working_directory = directory;
        self.custom_working_directory = custom;
    }

    pub fn set_require_zstd_checksum(&mut self, require: bool) {
        self.require_zstd_checksum = require;
    }

    pub fn busy(&self) -> bool {
        self.job.is_some() || self.recovery.is_some() || self.raw_decompression.is_some()
    }

    pub fn active_recovery_count(&self) -> usize {
        usize::from(self.recovery.is_some())
            + self
                .retired_jobs
                .iter()
                .filter(|(_, _, is_recovery)| *is_recovery)
                .count()
    }

    pub fn recovering(&self) -> bool {
        self.active_recovery_count() > 0
    }

    pub fn reserved_output(&self) -> Option<&Path> {
        self.recovery_destination.as_deref()
    }

    pub fn reserved_outputs(&self) -> Vec<&Path> {
        let mut out = Vec::new();
        if let Some(dest) = self.recovery_destination.as_deref() {
            out.push(dest);
        }
        out.extend(self.retired_reserved_outputs());
        out
    }

    pub fn retired_reserved_outputs(&self) -> Vec<&Path> {
        self.retired_jobs
            .iter()
            .filter_map(|(_, dest, _)| dest.as_deref())
            .collect()
    }

    pub fn progress(&self) -> Option<InspectionProgress> {
        self.job
            .as_ref()
            .map(InspectionJob::progress)
            .or_else(|| self.recovery.as_ref().map(RecoveryJob::progress))
    }

    pub fn header_offset_unsupported(&self) -> bool {
        self.header_offset_rows > 0
    }

    pub fn clear_report(&mut self) {
        self.report = None;
        self.selected.clear();
        self.focused = 0;
        self.preview = None;
        self.recovery_result = None;
        if self.recovery.is_none() {
            self.recovery_destination = None;
        }
        self.message =
            (self.header_offset_rows > 0).then(|| INSPECT_HEADER_OFFSET_UNSUPPORTED.to_owned());
    }

    /// Cancels and detaches any in-flight inspection, recovery, or raw decompression job so
    /// stale completions can never populate a newly configured target while keeping private
    /// copies, decompression slots, and recovery output reservations alive until exit.
    pub fn discard_in_flight(&mut self) {
        self.cancel();
        let job = self.job.take();
        let recovery = self.recovery.take();
        let raw = self.raw_decompression.take();
        let private_copy = self.private_copy.take();
        let is_recovery = recovery.is_some();
        let reserved_dest = is_recovery
            .then(|| self.recovery_destination.take())
            .flatten();
        if !is_recovery {
            self.recovery_destination = None;
        }
        if job.is_some() || is_recovery || raw.is_some() {
            let handle = thread::spawn(move || {
                if let Some(j) = job {
                    let _ = j.wait();
                }
                if let Some(r) = recovery {
                    let _ = r.wait();
                }
                if let Some(raw_decomp) = raw {
                    let _ = raw_decomp.job.wait();
                    drop(raw_decomp._slot);
                }
                drop(private_copy);
            });
            self.retired_jobs.push((handle, reserved_dest, is_recovery));
        }
    }

    pub fn configure_for_document(&mut self, doc_id: DocumentId, doc: &Document) {
        self.discard_in_flight();
        self.header_offset_rows = doc.session.header_offset_rows();
        self.clear_report();
        self.target_doc_id = Some(doc_id);
        self.operation_diagnostic = doc.pending_diagnostic.as_deref().cloned();
        self.delimiter = match doc.session.dialect.delimiter {
            b',' => DelimiterMode::Comma,
            b'\t' => DelimiterMode::Tab,
            b'|' => DelimiterMode::Pipe,
            b';' => DelimiterMode::Semicolon,
            _ => DelimiterMode::Auto,
        };
        self.header_mode = if doc.session.dialect.has_header {
            HeaderMode::FirstRow
        } else {
            HeaderMode::NoHeader
        };
        self.encoding = Some(doc.session.encoding());
        if self.header_offset_rows > 0 {
            self.edits = InspectionEdits::default();
            self.message = Some(INSPECT_HEADER_OFFSET_UNSUPPORTED.into());
        } else {
            self.edits = InspectionEdits {
                headers: doc
                    .header_renames
                    .iter()
                    .map(|(k, v)| (*k, v.as_bytes().to_vec()))
                    .collect(),
                cells: doc
                    .cell_edits
                    .iter()
                    .map(|(k, v)| (*k, v.as_ref().clone()))
                    .collect(),
            };
        }
        if let Some(raw_gz) = doc.raw_inspection_target() {
            self.path = Some(raw_gz.to_path_buf());
            self.display_path = Some(raw_gz.to_path_buf());
            self.session_for_compressed_guard = None;
        } else if doc.is_compressed() && doc.session.path().as_os_str().is_empty() {
            // Pending, preview-only, cancelled, or in-progress gzip tabs have no completed
            // private decompressed file yet; inspect the gzip source via raw decompression.
            self.path = Some(doc.logical_path.clone());
            self.display_path = Some(doc.logical_path.clone());
            self.session_for_compressed_guard = None;
        } else {
            self.path = Some(doc.session.path().to_path_buf());
            self.display_path = Some(doc.logical_path.clone());
            self.session_for_compressed_guard =
                doc.is_compressed().then(|| Arc::clone(&doc.session));
        }
    }

    pub fn configure_for_failed_open(&mut self, failed: &FailedOpen) {
        self.discard_in_flight();
        self.header_offset_rows = 0;
        self.clear_report();
        self.target_doc_id = None;
        self.session_for_compressed_guard = None;
        self.edits = InspectionEdits::default();
        self.path = Some(failed.path.clone());
        self.display_path = Some(failed.path.clone());
        self.delimiter = match failed.options.delimiter {
            Some(b',') => DelimiterMode::Comma,
            Some(b'\t') => DelimiterMode::Tab,
            Some(b'|') => DelimiterMode::Pipe,
            Some(b';') => DelimiterMode::Semicolon,
            _ => DelimiterMode::Auto,
        };
        self.header_mode = failed.options.header_mode;
        self.encoding = failed.encoding;
        self.message = Some(failed.message.clone());
        if !crate::compressed::compressed_source(&failed.path) {
            self.preview = SourcePreview::prefix(&failed.path, failed.encoding).ok();
        }
    }

    pub fn configure_for_path(&mut self, path: PathBuf) {
        self.discard_in_flight();
        self.header_offset_rows = 0;
        self.clear_report();
        self.target_doc_id = None;
        self.session_for_compressed_guard = None;
        self.edits = InspectionEdits::default();
        self.delimiter = DelimiterMode::Auto;
        self.header_mode = HeaderMode::Auto;
        self.encoding = None;
        self.path = Some(path.clone());
        self.display_path = Some(path);
    }

    pub fn start_inspect(&mut self, write_slot_available: bool) {
        if self.busy() {
            return;
        }
        if self.header_offset_rows > 0 {
            self.message = Some(INSPECT_HEADER_OFFSET_UNSUPPORTED.into());
            return;
        }
        let Some(path) = self.path.clone() else {
            self.message = Some("Choose a file to inspect first.".into());
            return;
        };
        self.clear_report();
        self.options = InspectionOptions {
            delimiter: self.delimiter.delimiter(),
            header_mode: self.header_mode,
            encoding: self.encoding,
            ..InspectionOptions::default()
        };
        if self.session_for_compressed_guard.is_none() {
            match quarry_core::detect_compression(&path) {
                Ok(Some(_)) => {
                    if !write_slot_available {
                        self.message = Some("Wait for an active file operation to finish.".into());
                        return;
                    }
                    if self.custom_working_directory
                        && let Err(error) =
                            quarry_core::validate_scratch_directory(&self.working_directory)
                    {
                        self.message = Some(crate::format_unavailable_scratch_notice(
                            &self.working_directory,
                            &error.to_string(),
                        ));
                        return;
                    }
                    let mut config = CompressedOpenConfig::new(self.working_directory.clone());
                    config.require_checksum = self.require_zstd_checksum;
                    let slot = self.decompression_slots.claim();
                    match CompressedRawDecompressJob::start(
                        &path,
                        config,
                        self.working_cleanup.clone(),
                    ) {
                        Ok(job) => {
                            self.raw_decompression = Some(RawGzipDecompression {
                                job,
                                cancelled: false,
                                _slot: slot,
                            });
                        }
                        Err(error) => self.message = Some(Diagnostic::from_error(&error).details()),
                    }
                    return;
                }
                Ok(None) => {}
                Err(error) => {
                    self.message = Some(Diagnostic::from_error(&error).details());
                    return;
                }
            }
        }
        let inspect_path = self
            .private_copy
            .as_ref()
            .map(|copy| copy.path().to_path_buf())
            .unwrap_or(path);
        match InspectionJob::start(&inspect_path, self.options, self.edits.clone()) {
            Ok(job) => self.job = Some(job),
            Err(error) => self.message = Some(Diagnostic::from_error(&error).details()),
        }
    }

    pub fn focus_finding(&mut self, index: usize) {
        let Some(report) = self.report.as_ref() else {
            return;
        };
        if index >= report.findings.len() {
            return;
        }
        self.focused = index;
        self.preview = match report.preview(index) {
            Ok(preview) => Some(preview),
            Err(error) => {
                self.message = Some(error.to_string());
                None
            }
        };
    }

    pub fn toggle_finding(&mut self, index: usize) {
        let Some(report) = self.report.as_ref() else {
            return;
        };
        if !report.can_omit(index) {
            return;
        }
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
    }

    pub fn select_all_eligible(&mut self) {
        let Some(report) = self.report.as_ref() else {
            return;
        };
        self.selected = (0..report.findings.len())
            .filter(|&i| report.can_omit(i))
            .collect();
    }

    /// Returns a 0-based `(source_row, optional_column)` target for navigating an open tab
    /// to the focused or specified finding.
    pub fn finding_jump_target(&self, index: usize) -> Option<(u64, Option<usize>)> {
        let report = self.report.as_ref()?;
        let finding = report.findings.get(index)?;
        let source_row = if let Some(record) = finding.record {
            record.saturating_sub(1)
        } else {
            let data_row = finding.data_row?;
            data_row
                .saturating_sub(1)
                .saturating_add(u64::from(report.has_header))
        };
        let col = finding.column.map(|c| c.saturating_sub(1));
        Some((source_row, col))
    }

    fn compressed_source_guard(&self) -> Option<CompressedSourceGuard> {
        self.private_copy
            .as_ref()
            .map(DecompressedCopy::source_guard)
            .or_else(|| {
                self.session_for_compressed_guard
                    .as_ref()
                    .and_then(|s| s.compressed_source_guard())
            })
    }

    pub fn start_recovery(
        &mut self,
        destination: PathBuf,
        write_slot_available: bool,
        is_protected: impl Fn(&Path) -> bool,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("Wait for the active inspection or recovery job to finish.".into());
        }
        if self.header_offset_rows > 0 {
            let msg = INSPECT_HEADER_OFFSET_UNSUPPORTED.to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        if !write_slot_available {
            let msg = "Two file operations are already running.".to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        if quarry_core::is_compressed_destination(&destination) {
            let msg = COMPRESSED_DESTINATION.to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        if is_protected(&destination) {
            let msg = "This file is open or being written in another tab. Choose another output."
                .to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        if destination.try_exists().unwrap_or(false) {
            let msg = "The output file already exists. Choose a new file name; existing files are never overwritten.".to_owned();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        let Some(report) = self.report.as_ref() else {
            return Err("Run Inspect before creating a recovery copy.".into());
        };
        let started = if let Some(guard) = self.compressed_source_guard() {
            RecoveryJob::start_with_source_guard(report, &self.selected, &destination, guard)
        } else {
            RecoveryJob::start(report, &self.selected, &destination)
        };
        match started {
            Ok(job) => {
                self.recovery = Some(job);
                self.recovery_destination = Some(destination);
                self.message = None;
                Ok(())
            }
            Err(error) => {
                let msg = Diagnostic::from_error(&error).details();
                self.message = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub fn cancel(&mut self) {
        if let Some(job) = &self.job {
            job.cancel();
        }
        if let Some(job) = &self.recovery {
            job.cancel();
        }
        if let Some(raw) = &mut self.raw_decompression {
            raw.cancelled = true;
            raw.job.cancel();
        }
    }

    /// Returns `true` when any background job finished or changed state.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if self
            .raw_decompression
            .as_ref()
            .is_some_and(|raw| raw.job.progress().done)
        {
            changed = true;
            let raw = self.raw_decompression.take().unwrap();
            match raw.job.wait() {
                Ok(Some(copy)) if !raw.cancelled => {
                    let copy_path = copy.path().to_path_buf();
                    self.private_copy = Some(copy);
                    match InspectionJob::start(&copy_path, self.options, self.edits.clone()) {
                        Ok(job) => self.job = Some(job),
                        Err(error) => self.message = Some(Diagnostic::from_error(&error).details()),
                    }
                }
                Ok(_) => {
                    self.message = Some(
                        "Decompression cancelled; temporary files were removed. Choose Inspect again to retry."
                            .into(),
                    );
                }
                Err(error) => self.message = Some(Diagnostic::from_error(&error).details()),
            }
        }
        if self.job.as_ref().is_some_and(|job| job.progress().done) {
            changed = true;
            match self.job.take().unwrap().wait() {
                Ok(report) => {
                    // The last finding explains a stopped scan, even when
                    // earlier warnings have filled the report.
                    self.focused = if report.status == InspectionStatus::Stopped {
                        report.findings.len().saturating_sub(1)
                    } else {
                        0
                    };
                    self.preview = report.preview(self.focused).ok();
                    self.selected.clear();
                    if report.status == InspectionStatus::Cancelled {
                        self.message = Some("Inspection cancelled.".into());
                    } else if report.findings.is_empty() {
                        self.message =
                            Some("No structural or encoding problems were found.".into());
                    }
                    self.report = Some(report);
                }
                Err(error) => self.message = Some(Diagnostic::from_error(&error).details()),
            }
        }
        if self
            .recovery
            .as_ref()
            .is_some_and(|job| job.progress().done)
        {
            changed = true;
            self.recovery_destination = None;
            match self.recovery.take().unwrap().wait() {
                Ok(Some(summary)) => {
                    self.recovery_result = Some(summary);
                }
                Ok(None) => {
                    self.message =
                        Some("Recovery cancelled. No recovery copy was published.".into());
                }
                Err(error) => self.message = Some(Diagnostic::from_error(&error).details()),
            }
        }
        let mut remaining = Vec::with_capacity(self.retired_jobs.len());
        for (handle, dest, is_rec) in self.retired_jobs.drain(..) {
            if handle.is_finished() {
                changed = true;
                let _ = handle.join();
            } else {
                remaining.push((handle, dest, is_rec));
            }
        }
        self.retired_jobs = remaining;
        changed
    }
}

impl Drop for InspectWorkflow {
    fn drop(&mut self) {
        self.discard_in_flight();
        for (handle, _, _) in self.retired_jobs.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{OpenOptions, WindowId, WorkbenchScheduler, WorkbenchSchedulerConfig};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use std::time::Duration;

    fn wait_combine(wf: &mut CombineWorkflow) {
        for _ in 0..400 {
            wf.poll();
            if !wf.busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("CombineWorkflow timed out");
    }

    fn wait_join(wf: &mut JoinWorkflow) {
        for _ in 0..400 {
            wf.poll();
            if !wf.busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("JoinWorkflow timed out");
    }

    fn wait_inspect(wf: &mut InspectWorkflow) {
        for _ in 0..400 {
            wf.poll();
            if !wf.busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("InspectWorkflow timed out");
    }

    #[test]
    fn combine_workflow_validates_schema_rejects_gzip_and_writes_output() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.csv");
        let b = dir.path().join("b.csv");
        std::fs::write(&a, "id,name\n1,Alice\n").unwrap();
        std::fs::write(&b, "id,name\n2,Bob\n").unwrap();

        let mut wf = CombineWorkflow::default();
        wf.add_paths([a, b]);
        wf.start_check(true);
        wait_combine(&mut wf);
        assert!(wf.plan.is_some());

        // Reject compressed destination.
        wf.prepare_destination(dir.path().join("out.csv.gz"), |_| false);
        assert!(wf.destination.is_none());
        assert!(wf.message.as_deref().unwrap_or("").contains(".gz"));

        // Existing destination fails preflight and must clear `destination` while keeping `plan`.
        wf.prepare_destination(dir.path().join("a.csv"), |_| false);
        wait_combine(&mut wf);
        assert!(wf.destination.is_none());
        assert!(wf.plan.is_some());

        let out = dir.path().join("combined.csv");
        wf.prepare_destination(out.clone(), |_| false);
        wait_combine(&mut wf);
        assert!(wf.space.is_some());

        wf.start_write(true, |_| false);
        wait_combine(&mut wf);
        let summary = wf.result.as_ref().expect("combine summary");
        assert_eq!(summary.destination, out);
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "id,name\n1,Alice\n2,Bob\n"
        );
    }

    #[test]
    fn join_workflow_supports_all_four_modes_composite_keys_and_document_leases() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("main.csv");
        let add_path = dir.path().join("add.csv");
        std::fs::write(&main_path, "k1,k2,val\nA,1,m1\nB,2,m2\n").unwrap();
        std::fs::write(&add_path, "k1,k2,extra\nA,1,e1\nC,3,e3\n").unwrap();

        let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
            working_directory: scratch.path().to_path_buf(),
            index_cache_enabled: false,
            ..Default::default()
        });
        let ids = scheduler
            .open_many_lazy(
                WindowId::PRIMARY,
                [main_path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        for _ in 0..400 {
            let _ = scheduler.poll_all();
            if scheduler
                .tab(ids[0])
                .unwrap()
                .document
                .as_ref()
                .unwrap()
                .progress
                .done
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let mut wf = JoinWorkflow::new(scratch.path().to_path_buf());
        {
            let doc = scheduler
                .tab_mut(ids[0])
                .unwrap()
                .document
                .as_mut()
                .unwrap();
            wf.set_open_tab_side(0, ids[0], "main.csv".into(), doc, true)
                .unwrap();
            assert!(
                doc.join_reserved(),
                "open tab must hold DocumentLease while in join"
            );
        }
        // Reject when global write cap is full.
        assert!(wf.set_file_side(1, add_path.clone(), false).is_err());
        wf.set_file_side(1, add_path.clone(), true).unwrap();
        wait_join(&mut wf);
        assert!(wf.headers[0].is_some() && wf.headers[1].is_some());

        // Composite key on (k1, k2).
        wf.add_key_pair();
        wf.set_key_column(0, 0, 0);
        wf.set_key_column(0, 1, 0);
        wf.set_key_column(1, 0, 1);
        wf.set_key_column(1, 1, 1);

        for (mode, expected_rows) in [
            (JoinMode::Inner, 1u64),
            (JoinMode::Left, 2),
            (JoinMode::Right, 2),
            (JoinMode::Full, 3),
        ] {
            wf.set_mode(mode);
            wf.start_analysis(true);
            wait_join(&mut wf);
            let analysis = wf.plan.as_ref().unwrap().analysis();
            assert_eq!(analysis.output_rows, expected_rows, "mode {mode:?}");
        }

        let out = dir.path().join("joined-full.csv");
        wf.prepare_destination(out.clone(), |_| false).unwrap();
        wf.start_write(true, |_| false).unwrap();
        wait_join(&mut wf);
        assert!(wf.result.is_some());
        assert!(out.exists());

        // Lease AND open-tab selection must be cleared automatically after write completion so
        // reopening Join cannot silently run against unedited disk bytes.
        let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
        assert!(!doc.join_reserved());
        assert!(wf.sides[0].is_none());
        assert!(wf.headers[0].is_none());
        assert!(!wf.ready_to_analyze());

        // Also verify release_all() clears OpenTab side selections & headers.
        {
            let doc = scheduler
                .tab_mut(ids[0])
                .unwrap()
                .document
                .as_mut()
                .unwrap();
            wf.set_open_tab_side(0, ids[0], "main.csv".into(), doc, true)
                .unwrap();
        }
        wait_join(&mut wf);
        assert!(wf.ready_to_analyze());
        wf.release_all_async();
        assert!(wf.sides[0].is_none());
        assert!(wf.headers[0].is_none());
        assert!(!wf.ready_to_analyze());
        wf.release_all();

        // Headerless file input retains record 0 when `has_header` is toggled off.
        let headless_main = dir.path().join("headless_main.csv");
        let headless_add = dir.path().join("headless_add.csv");
        std::fs::write(&headless_main, "1,alpha\n2,beta\n").unwrap();
        std::fs::write(&headless_add, "1,first\n").unwrap();
        let mut hwf = JoinWorkflow::new(scratch.path().to_path_buf());
        hwf.set_file_side(0, headless_main, true).unwrap();
        hwf.set_file_side(1, headless_add, true).unwrap();
        wait_join(&mut hwf);
        hwf.set_side_has_header(0, false, true).unwrap();
        hwf.set_side_has_header(1, false, true).unwrap();
        wait_join(&mut hwf);
        hwf.set_mode(JoinMode::Left);
        hwf.start_analysis(true);
        wait_join(&mut hwf);
        assert_eq!(
            hwf.plan.as_ref().unwrap().analysis().output_rows,
            2,
            "headerless join must retain record 0 from both inputs"
        );
    }

    #[test]
    fn inspect_failed_preview_does_not_show_the_previous_finding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("changed.csv");
        std::fs::write(&path, "a,b\n1,2\nshort\nextra,3,4\n").unwrap();
        let mut wf = InspectWorkflow::new(
            dir.path().to_path_buf(),
            true,
            WorkingCopyCleanup::default(),
            DecompressionSlots::default(),
        );
        wf.configure_for_path(path.clone());
        wf.delimiter = DelimiterMode::Comma;
        wf.header_mode = HeaderMode::FirstRow;
        wf.start_inspect(true);
        wait_inspect(&mut wf);
        assert!(wf.preview.is_some());
        std::fs::remove_file(path).unwrap();
        wf.focus_finding(1);
        assert_eq!(wf.focused, 1);
        assert!(wf.message.is_some());
        assert!(wf.preview.is_none(), "previous source preview is stale");
    }

    #[test]
    fn inspect_workflow_finds_bad_rows_recovers_copy_and_inspects_raw_gzip() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let bad = dir.path().join("uneven.csv");
        std::fs::write(&bad, "a,b\n1,2\n3,4,5\n6,7\n").unwrap();

        let mut wf = InspectWorkflow::new(
            scratch.path().to_path_buf(),
            true,
            WorkingCopyCleanup::default(),
            DecompressionSlots::default(),
        );
        wf.configure_for_path(bad);
        wf.start_inspect(true);
        wait_inspect(&mut wf);
        let report = wf.report.as_ref().expect("inspection report");
        assert!(!report.findings.is_empty());
        wf.select_all_eligible();
        assert!(!wf.selected.is_empty());
        assert!(wf.finding_jump_target(0).is_some());

        let recovered = dir.path().join("recovered.csv");
        wf.start_recovery(recovered.clone(), true, |_| false)
            .unwrap();
        wait_inspect(&mut wf);
        let summary = wf.recovery_result.as_ref().expect("recovery summary");
        assert_eq!(summary.removed_records, 1);
        assert_eq!(
            std::fs::read_to_string(&recovered).unwrap(),
            "a,b\n1,2\n6,7\n"
        );

        // Also test raw gzip inspection end to end, both by path and via a pending gzip Document
        // whose preview session has an empty backing path.
        let gz_path = dir.path().join("uneven.csv.gz");
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(b"a,b\n1,2\n3,4,5\n").unwrap();
        std::fs::write(&gz_path, enc.finish().unwrap()).unwrap();
        wf.configure_for_path(gz_path.clone());
        wf.start_inspect(true);
        wait_inspect(&mut wf);
        assert!(!wf.report.as_ref().unwrap().findings.is_empty());

        let pending_gz_doc =
            Document::prepare_with_encoding(&gz_path, OpenOptions::default(), None).unwrap();
        assert!(pending_gz_doc.awaiting_decompression());
        assert!(pending_gz_doc.session.path().as_os_str().is_empty());
        wf.configure_for_document(DocumentId::new(1), &pending_gz_doc);
        assert_eq!(wf.path.as_deref(), Some(gz_path.as_path()));
        wf.start_inspect(true);
        wait_inspect(&mut wf);
        assert!(
            !wf.report.as_ref().unwrap().findings.is_empty(),
            "inspecting a pending gzip tab must decompress and inspect logical_path"
        );

        // Reconfiguring target while an inspection job is in flight must discard the old worker
        // so poll() never installs the old file's report under the new target.
        let clean = dir.path().join("clean.csv");
        std::fs::write(&clean, "x,y\n10,20\n").unwrap();
        let big_bad = dir.path().join("big_bad.csv");
        let mut buf = String::from("a,b\n");
        for _ in 0..10_000 {
            buf.push_str("1,2,3\n");
        }
        std::fs::write(&big_bad, buf).unwrap();
        wf.configure_for_path(big_bad);
        wf.start_inspect(true);
        wf.configure_for_path(clean.clone());
        assert!(!wf.busy());
        for _ in 0..40 {
            wf.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            wf.report.is_none(),
            "stale inspection from prior target must never populate the newly configured target"
        );
        assert_eq!(wf.display_path.as_deref(), Some(clean.as_path()));

        // A retired recovery worker keeps its output destination reserved until exit.
        let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
        let gate_worker = gate.clone();
        let retired_dest = dir.path().join("retired-recovery.csv");
        let handle = thread::spawn(move || {
            gate_worker.wait();
        });
        wf.retired_jobs
            .push((handle, Some(retired_dest.clone()), true));
        assert_eq!(wf.retired_reserved_outputs(), vec![retired_dest.as_path()]);
        assert_eq!(wf.active_recovery_count(), 1);
        gate.wait();
        for _ in 0..40 {
            wf.poll();
            if wf.retired_reserved_outputs().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(wf.retired_reserved_outputs().is_empty());
        assert_eq!(wf.active_recovery_count(), 0);
    }

    #[test]
    fn inspect_workflow_rejects_offset_header_documents_until_reopened_at_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preamble.csv");
        std::fs::write(
            &path,
            "# Report,Q4\n# Generated,2026\nid,name\n1,Alice\n2,Bob,extra\n",
        )
        .unwrap();
        let mut doc = Document::prepare_with_encoding(
            &path,
            OpenOptions {
                header_mode: HeaderMode::FirstRow,
                header_offset_rows: 2,
                ..OpenOptions::default()
            },
            None,
        )
        .unwrap();
        doc.begin_header_edit(0);
        doc.header_edit.as_mut().unwrap().draft = "new_id".into();
        doc.commit_header_edit();
        doc.edit_preamble_cell(0, 1, "Q5".into()).unwrap();

        let mut wf = InspectWorkflow::new(
            dir.path().to_path_buf(),
            false,
            WorkingCopyCleanup::default(),
            DecompressionSlots::default(),
        );
        wf.configure_for_document(DocumentId::new(7), &doc);
        assert!(wf.header_offset_unsupported());
        assert!(
            wf.message
                .as_deref()
                .is_some_and(|m| m.contains("Header offset set to 0")),
            "expected offset notice, got {:?}",
            wf.message
        );
        wf.clear_report();
        assert!(
            wf.message
                .as_deref()
                .is_some_and(|m| m.contains("Header offset set to 0")),
            "clearing report while offset-bearing target is configured must preserve the notice"
        );
        wf.start_inspect(true);
        assert!(
            !wf.busy(),
            "start_inspect must reject offset-bearing documents without spawning a worker"
        );
        assert!(wf.report.is_none());
        let recovery_err = wf
            .start_recovery(dir.path().join("out.csv"), true, |_| false)
            .unwrap_err();
        assert!(recovery_err.contains("Header offset set to 0"));

        wf.configure_for_path(path);
        assert!(!wf.header_offset_unsupported());
        assert!(wf.message.is_none());
    }

    #[test]
    fn combine_workflow_expands_folder_aligns_headers_and_rejects_glob_destination() {
        let dir = tempfile::tempdir().unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("part10.csv"), "b,a,c\n10,x,z\n").unwrap();
        std::fs::write(dir.path().join("part2.csv"), "a,b\n2,y\n").unwrap();
        std::fs::write(dir.path().join("._part2.csv"), "appledouble").unwrap();
        std::fs::write(dir.path().join("part3.csv.gz"), b"\x1f\x8b\x08\x00").unwrap();

        let mut wf = CombineWorkflow::default();
        wf.expand_folder(dir.path().to_path_buf(), "*.csv".to_owned(), 0);
        assert_eq!(wf.paths.len(), 2);
        assert!(wf.paths[0].ends_with("part2.csv"));
        assert!(wf.paths[1].ends_with("part10.csv"));
        let exp = wf.expansion_report.as_ref().expect("expansion report");
        assert_eq!(exp.apple_double_skipped, 1);
        assert_eq!(exp.compressed_excluded, 1);

        wf.set_schema_mode(CombineSchemaMode::AlignByHeader);
        wf.set_source_file_column(true, "_source_file".to_owned());
        wf.start_check(true);
        for _ in 0..200 {
            wf.poll();
            if !wf.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(wf.message.is_none(), "unexpected error: {:?}", wf.message);
        let plan = wf.plan.as_ref().expect("combine plan");
        assert_eq!(plan.drift.union_headers, vec!["a", "b", "c"]);
        assert_eq!(
            plan.drift.source_file_column.as_deref(),
            Some("_source_file")
        );
        assert_eq!(plan.drift.files_with_drift, 2);

        // Destination matching the folder expansion glob must be rejected immediately,
        // even if the user edits the pending folder glob to `*.tsv` afterwards (H2).
        wf.set_folder_query("*.tsv".to_owned(), 0);
        wf.prepare_destination(dir.path().join("combined.csv"), |_| false);
        assert!(wf.destination.is_none());
        assert!(
            wf.message
                .as_deref()
                .is_some_and(|m| m.contains("matches this folder expansion pattern")),
            "expected glob alias error against frozen expansion, got {:?}",
            wf.message
        );

        // A failed replacement expansion preserves the active selection and frozen guard atomically.
        wf.start_expand_folder(dir.path().join("nonexistent-dir"), "*.csv".to_owned(), 0);
        for _ in 0..200 {
            wf.poll();
            if !wf.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(wf.paths.len(), 2);
        assert!(wf.frozen_expansion.is_some());
        assert!(wf.plan.is_some());

        // Cancelling a replacement expansion even after its worker finishes must discard the
        // report and preserve the previous selection, frozen guard, and checked plan intact.
        let other_dir = tempfile::tempdir().unwrap();
        std::fs::write(other_dir.path().join("other1.csv"), "k\n1\n").unwrap();
        std::fs::write(other_dir.path().join("other2.csv"), "k\n2\n").unwrap();
        let prev_paths = wf.paths.clone();
        let prev_guard = wf.frozen_expansion.clone();
        wf.start_expand_folder(other_dir.path().to_path_buf(), "*.csv".to_owned(), 0);
        while wf
            .expanding
            .as_ref()
            .is_some_and(|(handle, _)| !handle.is_finished())
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        wf.cancel();
        assert!(wf.poll());
        assert!(!wf.busy());
        assert_eq!(wf.paths, prev_paths);
        assert_eq!(wf.frozen_expansion, prev_guard);
        assert!(wf.plan.is_some());
        assert_eq!(wf.message.as_deref(), Some("Folder expansion cancelled."));

        // Saving outside the folder succeeds end-to-end.
        let out_path = out_dir.path().join("combined.csv");
        wf.prepare_destination(out_path.clone(), |_| false);
        for _ in 0..200 {
            wf.poll();
            if !wf.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(wf.space.is_some());
        wf.start_write(true, |_| false);
        for _ in 0..200 {
            wf.poll();
            if !wf.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            wf.result.is_some(),
            "expected write result: {:?}",
            wf.message
        );
        let written = std::fs::read_to_string(&out_path).unwrap();
        assert_eq!(
            written,
            "a,b,c,_source_file\n2,y,,part2.csv\nx,10,z,part10.csv\n"
        );
    }

    #[test]
    fn join_match_rate_formatting_preserves_exact_boundaries_and_overflow_safety() {
        let zero_den = format_join_match_rate(0, 0);
        assert_eq!(zero_den.percentage, "—");
        assert_eq!(zero_den.summary, "No input rows");

        let exact_zero = format_join_match_rate(0, 10);
        assert_eq!(exact_zero.percentage, "0%");
        assert_eq!(exact_zero.summary, "0 / 10 matched (0%)");

        let tiny = format_join_match_rate(1, 10_000);
        assert_eq!(tiny.percentage, "<0.1%");
        assert_eq!(tiny.summary, "1 / 10,000 matched (<0.1%)");

        let sub_half_tenth = format_join_match_rate(1, 2_001);
        assert_eq!(sub_half_tenth.percentage, "<0.1%");

        let exact_half_tenth = format_join_match_rate(1, 2_000);
        assert_eq!(exact_half_tenth.percentage, "0.1%");

        assert_eq!(format_join_match_rate(1, 3).percentage, "33.3%");
        assert_eq!(format_join_match_rate(2, 3).percentage, "66.7%");
        assert_eq!(format_join_match_rate(1, 2).percentage, "50.0%");

        let near_full = format_join_match_rate(9_999, 10_000);
        assert_eq!(near_full.percentage, ">99.9%");
        assert_eq!(near_full.summary, "9,999 / 10,000 matched (>99.9%)");

        let exact_full = format_join_match_rate(10, 10);
        assert_eq!(exact_full.percentage, "100%");
        assert_eq!(exact_full.summary, "10 / 10 matched (100%)");

        // Overflow safety at u64::MAX.
        assert_eq!(format_join_match_rate(1, u64::MAX).percentage, "<0.1%");
        assert_eq!(
            format_join_match_rate(u64::MAX - 1, u64::MAX).percentage,
            ">99.9%"
        );
        assert_eq!(
            format_join_match_rate(u64::MAX, u64::MAX).percentage,
            "100%"
        );
    }

    #[test]
    fn join_zero_match_explanations_cover_all_four_modes() {
        let inner = format_join_zero_match_explanation(
            JoinMode::Inner,
            "Orders.csv",
            "Payments.csv",
            [3, 2],
            0,
        );
        assert!(inner.contains("empty") && inner.contains("Inner"));

        let left = format_join_zero_match_explanation(
            JoinMode::Left,
            "Orders.csv",
            "Payments.csv",
            [3, 2],
            3,
        );
        assert!(
            left.contains("Orders.csv")
                && left.contains("3 rows")
                && left.contains("Payments.csv")
                && left.contains("empty")
        );

        let right = format_join_zero_match_explanation(
            JoinMode::Right,
            "Orders.csv",
            "Payments.csv",
            [3, 1],
            1,
        );
        assert!(
            right.contains("Payments.csv")
                && right.contains("1 row")
                && right.contains("Orders.csv")
                && right.contains("empty")
        );

        let full = format_join_zero_match_explanation(
            JoinMode::Full,
            "Orders.csv",
            "Payments.csv",
            [3, 2],
            5,
        );
        assert!(
            full.contains("Full Outer")
                && full.contains("Orders.csv")
                && full.contains("Payments.csv")
                && full.contains("5 output rows")
        );
    }

    #[test]
    fn join_workflow_early_preview_and_exact_analysis_preview() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("Orders.csv");
        let add_path = dir.path().join("Payments.csv");
        let disjoint_path = dir.path().join("Other.csv");
        std::fs::write(
            &main_path,
            "id,customer,total\n1,Alice,10\n2,Bob,20\n3,Cara,30\n",
        )
        .unwrap();
        std::fs::write(&add_path, "id,status\n1,paid\n2,pending\n").unwrap();
        std::fs::write(&disjoint_path, "id,status\n99,refunded\n100,void\n").unwrap();

        let mut wf = JoinWorkflow::new(scratch.path().to_path_buf());
        wf.set_file_side(0, main_path.clone(), true).unwrap();
        wf.set_file_side(1, add_path, true).unwrap();
        wait_join(&mut wf);

        // Before running full analysis, early preview provides output columns and sample rows only.
        assert!(wf.analysis_preview().is_none());
        let early = wf.early_preview().expect("early preview");
        assert_eq!(
            early.output_headers,
            vec!["id", "customer", "total", "id (Additional)", "status"]
        );
        assert_eq!(early.sample_rows.len(), 3);
        assert_eq!(
            early.sample_rows[0],
            vec![
                JoinPreviewCell::Value("1".into()),
                JoinPreviewCell::Value("Alice".into()),
                JoinPreviewCell::Value("10".into()),
                JoinPreviewCell::Value("1".into()),
                JoinPreviewCell::Value("paid".into()),
            ]
        );
        assert_eq!(
            early.sample_rows[2],
            vec![
                JoinPreviewCell::Value("3".into()),
                JoinPreviewCell::Value("Cara".into()),
                JoinPreviewCell::Value("30".into()),
                JoinPreviewCell::Empty,
                JoinPreviewCell::Empty,
            ]
        );

        // Full analysis computes exact per-side match rates (2/3 = 66.7%, 2/2 = 100%).
        wf.start_analysis(true);
        wait_join(&mut wf);
        assert!(wf.early_preview().is_none());
        let analysis = wf.analysis_preview().expect("analysis preview");
        assert!(!analysis.zero_matches);
        assert!(analysis.zero_match_explanation.is_none());
        assert_eq!(analysis.sides[0].match_rate.percentage, "66.7%");
        assert_eq!(analysis.sides[1].match_rate.percentage, "100%");
        assert_eq!(analysis.output_rows, 3);
        assert_eq!(analysis.sample_rows.len(), 3);

        // Writing and completing a file-to-file join must never bring back early_preview().
        let out_path = dir.path().join("joined_out.csv");
        wf.prepare_destination(out_path.clone(), |_| false).unwrap();
        wf.start_write(true, |_| false).unwrap();
        assert!(
            wf.early_preview().is_none(),
            "early preview must remain hidden while writing"
        );
        wait_join(&mut wf);
        assert!(wf.result.is_some());
        assert!(
            wf.early_preview().is_none(),
            "early preview must remain hidden after a completed file-to-file join"
        );
        assert!(out_path.exists());

        // Disjoint inputs produce zero-match summary and mode-specific explanation.
        wf.set_file_side(1, disjoint_path, true).unwrap();
        wait_join(&mut wf);
        wf.set_mode(JoinMode::Left);
        wf.start_analysis(true);
        wait_join(&mut wf);
        let zero_left = wf.analysis_preview().expect("zero left preview");
        assert!(zero_left.zero_matches);
        assert_eq!(zero_left.sides[0].match_rate.percentage, "0%");
        assert_eq!(zero_left.sides[1].match_rate.percentage, "0%");
        assert!(
            zero_left
                .zero_match_explanation
                .as_deref()
                .is_some_and(|s| s.contains("Orders.csv") && s.contains("3 rows"))
        );

        wf.set_mode(JoinMode::Inner);
        wf.start_analysis(true);
        wait_join(&mut wf);
        let zero_inner = wf.analysis_preview().expect("zero inner preview");
        assert!(zero_inner.zero_matches);
        assert_eq!(zero_inner.output_rows, 0);
        assert!(zero_inner.sample_rows.is_empty());
        assert!(
            zero_inner
                .zero_match_explanation
                .as_deref()
                .is_some_and(|s| s.contains("empty"))
        );
    }

    #[test]
    fn join_early_preview_does_not_pair_clipped_keys_and_analysis_keeps_wide_columns() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();

        // Clipped keys with identical 128-byte prefix and differing suffixes must never produce
        // a false Inner match in early preview.
        let prefix = "p".repeat(128);
        let left_long = dir.path().join("left_long.csv");
        let right_long = dir.path().join("right_long.csv");
        std::fs::write(&left_long, format!("id,sub,val\n{prefix}1,ok,L1\n")).unwrap();
        std::fs::write(&right_long, format!("id,sub,note\n{prefix}2,ok,R2\n")).unwrap();

        let mut wf = JoinWorkflow::new(scratch.path().to_path_buf());
        wf.set_file_side(0, left_long, true).unwrap();
        wf.set_file_side(1, right_long, true).unwrap();
        wait_join(&mut wf);
        wf.set_mode(JoinMode::Inner);

        let early_single = wf.early_preview().expect("early preview single key");
        assert!(early_single.skipped_clipped_keys);
        assert!(
            early_single.sample_rows.is_empty(),
            "clipped keys must not falsely pair in single-key Inner early preview"
        );

        // Composite key where one component is clipped must also refuse to falsely pair.
        wf.add_key_pair();
        wf.set_key_column(1, 0, 1);
        wf.set_key_column(1, 1, 1);
        let early_composite = wf.early_preview().expect("early preview composite key");
        assert!(early_composite.skipped_clipped_keys);
        assert!(early_composite.sample_rows.is_empty());

        // Full analysis must preserve populated column 21 alongside genuinely empty column 22.
        let mut wide_hdr = vec!["id".to_owned()];
        let mut wide_row = vec!["1".to_owned()];
        for idx in 2..=25 {
            wide_hdr.push(format!("c{idx}"));
            if idx == 22 {
                wide_row.push(String::new());
            } else {
                wide_row.push(format!("val{idx}"));
            }
        }
        let wide_main = dir.path().join("wide_main.csv");
        let wide_add = dir.path().join("wide_add.csv");
        std::fs::write(
            &wide_main,
            format!("{}\n{}\n", wide_hdr.join(","), wide_row.join(",")),
        )
        .unwrap();
        std::fs::write(&wide_add, "id,status\n1,matched\n").unwrap();

        let mut wide_wf = JoinWorkflow::new(scratch.path().to_path_buf());
        wide_wf.set_file_side(0, wide_main, true).unwrap();
        wide_wf.set_file_side(1, wide_add, true).unwrap();
        wait_join(&mut wide_wf);
        wide_wf.start_analysis(true);
        wait_join(&mut wide_wf);

        let preview = wide_wf.analysis_preview().expect("wide analysis preview");
        assert_eq!(preview.output_headers.len(), 27);
        assert_eq!(preview.sample_rows.len(), 1);
        assert_eq!(
            preview.sample_rows[0][20],
            JoinPreviewCell::Value("val21".into())
        );
        assert_eq!(preview.sample_rows[0][21], JoinPreviewCell::Empty);
        assert_eq!(
            preview.sample_rows[0][24],
            JoinPreviewCell::Value("val25".into())
        );
        assert_eq!(
            preview.sample_rows[0][26],
            JoinPreviewCell::Value("matched".into())
        );
    }

    #[test]
    fn inspect_workflow_rejects_tar_archives_and_misnamed_zst_without_plain_scan() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let tar_zst = dir.path().join("bundle.tar.zst");
        std::fs::write(&tar_zst, [0x28, 0xb5, 0x2f, 0xfd, 0, 0, 0, 0]).unwrap();
        let misnamed = dir.path().join("plain.csv.zst");
        std::fs::write(&misnamed, b"a,b\n1,2\n").unwrap();

        let mut wf = InspectWorkflow::new(
            scratch.path().to_path_buf(),
            true,
            WorkingCopyCleanup::default(),
            DecompressionSlots::default(),
        );
        wf.configure_for_path(tar_zst);
        wf.start_inspect(true);
        assert!(!wf.busy(), "tar.zst must not start plain or raw inspection");
        assert!(
            wf.message
                .as_deref()
                .is_some_and(|m| m.contains("tar archive")),
            "{:?}",
            wf.message
        );

        wf.configure_for_path(misnamed);
        wf.start_inspect(true);
        assert!(
            !wf.busy(),
            "misnamed .zst must not fall through to plain inspection"
        );
        assert!(
            wf.message
                .as_deref()
                .is_some_and(|m| m.contains("Zstandard signature")),
            "{:?}",
            wf.message
        );
    }
}
