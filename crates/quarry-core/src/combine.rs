//! Two-pass, source-preserving combination of delimited files (Strict & AlignByHeader).
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};

use crate::Encoding;
use crate::combine_expand::MAX_COMBINE_INPUTS;
use crate::encoding::RecordScanner;
use crate::export::{ExportTarget, UTF8_BOM, source_matches_stamp};
use crate::source_stamp::{FileIdentity, open_regular_file};
use crate::storage::{output_parent, storage_error};
use crate::unicode_nfc::unicode_case_fold;
use crate::{
    DEFAULT_MAX_RECORD_BYTES, DEFAULT_READ_CHUNK, DEFAULT_SAMPLE_BYTES, FilterExportOutcome,
    MAX_TRANSFORMATION_COLUMNS, QuarryError, SourceStamp, check_storage, detect_file_delimiter,
};
use quarry_delimited::parse_record_with_field_limit;

/// Maximum number of per-file drift entries retained in [`CombineDriftReport`].
pub const MAX_COMBINE_DRIFT_ITEMS: usize = 200;
/// Maximum UTF-8 bytes kept per individual display header/label in [`CombineDriftReport`].
const MAX_DRIFT_LABEL_BYTES: usize = 256;
/// Maximum column names listed per file in each drift category (`added`, `missing`, `mapped`).
const MAX_DRIFT_COLUMNS_PER_FILE: usize = 64;
/// Total text budget retained across all strings in [`CombineDriftReport`].
const MAX_DRIFT_REPORT_TEXT_BYTES: usize = 256 * 1024;

/// Frozen folder-expansion guard re-checked against the pinned destination directory at write time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombineExpansionGuard {
    pub root: PathBuf,
    pub glob: String,
    pub max_depth: usize,
}

/// Schema handling mode when combining multiple delimited files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CombineSchemaMode {
    /// Byte-preserving exact-schema mode (default). Headers, order, delimiters, and widths
    /// must match identically across all inputs; headerless files are permitted.
    #[default]
    Strict,
    /// Header-aligned union mode. Requires headers on every input, aligns reordered/drifted
    /// columns into first-seen union order, allows mixed delimiters, and re-serializes output.
    AlignByHeader,
}

/// How column headers are matched across files in [`CombineSchemaMode::AlignByHeader`]
/// (and when checking source-file column collisions).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeaderMatchMode {
    /// Exact decoded header text after BOM stripping.
    #[default]
    Exact,
    /// Trim leading/trailing whitespace and fold Unicode case (`to_lowercase`);
    /// non-exact matches are surfaced explicitly in [`CombineDriftReport`].
    Normalized,
}

/// Optional provenance column appended to every combined record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFileColumnOptions {
    /// Output header name (default `"_source_file"`).
    pub column_name: String,
}

impl Default for SourceFileColumnOptions {
    fn default() -> Self {
        Self {
            column_name: "_source_file".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombineOptions {
    /// `None` detects each input independently. In Strict mode all detected delimiters must match;
    /// in AlignByHeader mode mixed delimiters are allowed and the first file's delimiter is used
    /// for output.
    pub delimiter: Option<u8>,
    /// Explicit for all inputs: never infer whether a data row is a header.
    pub has_header: bool,
    /// Strict exact-schema byte-preserving default vs header-aligned union mode.
    pub schema_mode: CombineSchemaMode,
    /// Header matching behavior for `AlignByHeader` and `_source_file` collision checks.
    pub header_match: HeaderMatchMode,
    /// Optional `_source_file` metadata column appended to every row.
    pub source_file_column: Option<SourceFileColumnOptions>,
    /// Optional root folder (e.g. from folder expansion) used to render relative paths when
    /// `_source_file` automatically switches from basenames due to collisions.
    pub relative_root: Option<PathBuf>,
    /// Optional frozen folder-expansion rule re-checked against the pinned output parent in
    /// `CombinePlan::start_write` to prevent symlink-parent TOCTOU self-matching outputs.
    pub expansion_guard: Option<CombineExpansionGuard>,
}

impl Default for CombineOptions {
    fn default() -> Self {
        Self {
            delimiter: None,
            has_header: true,
            schema_mode: CombineSchemaMode::Strict,
            header_match: HeaderMatchMode::Exact,
            source_file_column: None,
            relative_root: None,
            expansion_guard: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedHeaderMapping {
    pub input_header: String,
    pub mapped_to: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombineFileDrift {
    pub path: PathBuf,
    pub display_name: String,
    pub delimiter: u8,
    pub reordered: bool,
    pub added_columns: Vec<String>,
    pub missing_columns: Vec<String>,
    pub normalized_mappings: Vec<NormalizedHeaderMapping>,
    pub truncated_normalized_mappings: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CombineDriftReport {
    pub union_headers: Vec<String>,
    pub source_file_column: Option<String>,
    pub source_file_uses_relative_paths: bool,
    pub mixed_delimiters: bool,
    pub reserialized: bool,
    pub files_with_drift: usize,
    pub entries: Vec<CombineFileDrift>,
    pub truncated_entries: usize,
}

impl CombineDriftReport {
    pub fn has_schema_drift(&self) -> bool {
        self.files_with_drift > 0 || self.mixed_delimiters
    }
}

#[derive(Clone, Debug)]
pub struct CombineInput {
    pub path: PathBuf,
    pub bytes: u64,
    pub data_rows: u64,
    pub delimiter: u8,
    pub source_label: String,
    stamp: SourceStamp,
    encoding: Encoding,
    /// Maps each input column index `j` to its output union column index in `0..union_cols`.
    /// Empty when using raw byte-preserving Strict mode.
    column_map: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct CombinePlan {
    pub inputs: Vec<CombineInput>,
    pub columns: usize,
    pub delimiter: u8,
    pub has_header: bool,
    pub encoding: Encoding,
    pub schema_mode: CombineSchemaMode,
    pub header_match: HeaderMatchMode,
    pub data_rows: u64,
    /// Exact output length, including terminators added to unterminated records.
    pub output_bytes: u64,
    pub drift: CombineDriftReport,
    reserialize: bool,
    leading_bom: bool,
    output_headers: Vec<Vec<u8>>,
    source_file_column_name: Option<Vec<u8>>,
    expansion_guard: Option<CombineExpansionGuard>,
}

#[derive(Debug)]
pub struct CombineSummary {
    pub destination: PathBuf,
    pub data_rows: u64,
    pub bytes_written: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct CombineProgress {
    pub file_index: usize,
    pub files: usize,
    pub bytes_scanned: u64,
    pub total_bytes: u64,
    pub done: bool,
}

struct Progress {
    file_index: AtomicUsize,
    files: usize,
    bytes: AtomicU64,
    total: AtomicU64,
    done: AtomicBool,
    cancel: AtomicBool,
}

struct Completion<'a>(&'a Progress);
impl Drop for Completion<'_> {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::Release);
    }
}

/// A bounded worker. `None` from `wait()` means cancellation; dropping also cancels and joins.
pub struct CombineJob<T> {
    state: Arc<Progress>,
    handle: Option<JoinHandle<Result<Option<T>, QuarryError>>>,
}

impl<T: Send + 'static> CombineJob<T> {
    fn spawn(
        files: usize,
        total: u64,
        work: impl FnOnce(&Progress) -> Result<Option<T>, QuarryError> + Send + 'static,
    ) -> Result<Self, QuarryError> {
        let state = Arc::new(Progress {
            file_index: AtomicUsize::new(0),
            files,
            bytes: AtomicU64::new(0),
            total: AtomicU64::new(total),
            done: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        });
        let worker = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("quarry-combine".into())
            .spawn(move || {
                let _completion = Completion(&worker);
                work(&worker)
            })?;
        Ok(Self {
            state,
            handle: Some(handle),
        })
    }

    pub fn wait(mut self) -> Result<Option<T>, QuarryError> {
        self.handle
            .take()
            .expect("combine worker exists")
            .join()
            .map_err(|_| QuarryError::WorkerPanicked)?
    }
}

impl<T> CombineJob<T> {
    pub fn cancel(&self) {
        self.state.cancel.store(true, Ordering::Release);
    }
    pub fn progress(&self) -> CombineProgress {
        CombineProgress {
            file_index: self.state.file_index.load(Ordering::Acquire),
            files: self.state.files,
            bytes_scanned: self.state.bytes.load(Ordering::Acquire),
            total_bytes: self.state.total.load(Ordering::Acquire),
            done: self.state.done.load(Ordering::Acquire),
        }
    }
}

impl<T> Drop for CombineJob<T> {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.cancel();
            let _ = handle.join();
        }
    }
}

fn input_error(path: &Path, record: Option<u64>, reason: impl ToString) -> QuarryError {
    QuarryError::CombineFile {
        path: path.to_path_buf(),
        record,
        reason: reason.to_string(),
    }
}

fn check_source(input: &CombineInput) -> Result<File, QuarryError> {
    let file =
        open_regular_file(&input.path).map_err(|error| input_error(&input.path, None, error))?;
    if !source_matches_stamp(&file, &input.path, &input.stamp)? {
        return Err(input_error(
            &input.path,
            None,
            "File changed after validation. Check the files again.",
        ));
    }
    Ok(file)
}

fn validate_source_column_name(
    options: &Option<SourceFileColumnOptions>,
) -> Result<Option<String>, QuarryError> {
    let Some(opts) = options else {
        return Ok(None);
    };
    let name = opts.column_name.trim();
    if name.is_empty() {
        return Err(QuarryError::InvalidOption(
            "source file column name cannot be empty",
        ));
    }
    if name.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n')) {
        return Err(QuarryError::InvalidOption(
            "source file column name cannot contain line breaks or NUL bytes",
        ));
    }
    Ok(Some(name.to_owned()))
}

fn header_key(bytes: &[u8], mode: HeaderMatchMode) -> Vec<u8> {
    match mode {
        HeaderMatchMode::Exact => bytes.to_vec(),
        HeaderMatchMode::Normalized => match std::str::from_utf8(bytes) {
            Ok(text) => unicode_case_fold(text.trim()).into_bytes(),
            Err(_) => bytes.trim_ascii().to_ascii_lowercase(),
        },
    }
}

fn truncate_display_label(raw: &[u8], max_bytes: usize) -> String {
    let text = String::from_utf8_lossy(raw);
    if text.len() <= max_bytes {
        return text.into_owned();
    }
    let mut end = max_bytes.saturating_sub(3);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn os_str_to_reversible_utf8(os: &std::ffi::OsStr) -> String {
    if let Some(s) = os.to_str() {
        return s.to_owned();
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = os.as_bytes();
        let mut out = String::with_capacity(bytes.len());
        let mut rest = bytes;
        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let (valid, after) = rest.split_at(err.valid_up_to());
                    if !valid.is_empty() {
                        out.push_str(std::str::from_utf8(valid).expect("valid utf8 prefix"));
                    }
                    let bad_len = err.error_len().unwrap_or(after.len());
                    for &b in &after[..bad_len] {
                        use std::fmt::Write;
                        let _ = write!(&mut out, "%{b:02X}");
                    }
                    rest = &after[bad_len..];
                }
            }
        }
        out
    }
    #[cfg(not(unix))]
    {
        os.to_string_lossy().into_owned()
    }
}

fn path_to_reversible_slash_string(path: &Path) -> String {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => parts.push(os_str_to_reversible_utf8(seg)),
            Component::CurDir => {}
            Component::ParentDir => parts.push("..".to_owned()),
            Component::RootDir => {}
            Component::Prefix(p) => parts.push(os_str_to_reversible_utf8(p.as_os_str())),
        }
    }
    parts.join("/")
}

fn compute_source_labels(
    canonical_paths: &[PathBuf],
    relative_root: Option<&Path>,
    require_unique: bool,
) -> Result<(Vec<String>, bool), QuarryError> {
    let basenames: Vec<String> = canonical_paths
        .iter()
        .map(|p| {
            p.file_name()
                .map(os_str_to_reversible_utf8)
                .unwrap_or_else(|| path_to_reversible_slash_string(p))
        })
        .collect();
    let mut seen = HashSet::with_capacity(basenames.len());
    let has_collision = basenames.iter().any(|name| !seen.insert(name.as_str()));
    if !has_collision {
        return Ok((basenames, false));
    }

    let preferred_root = relative_root
        .and_then(|r| r.canonicalize().ok().or_else(|| Some(r.to_path_buf())))
        .filter(|root| canonical_paths.iter().all(|p| p.starts_with(root)));
    let root = preferred_root.or_else(|| common_ancestor_dir(canonical_paths));

    let labels: Vec<String> = canonical_paths
        .iter()
        .map(|p| {
            let rel = root
                .as_deref()
                .and_then(|r| p.strip_prefix(r).ok())
                .unwrap_or(p.as_path());
            path_to_reversible_slash_string(rel)
        })
        .collect();
    if require_unique {
        let mut seen_rel = HashSet::with_capacity(labels.len());
        for (idx, label) in labels.iter().enumerate() {
            if !seen_rel.insert(label.as_str()) {
                return Err(input_error(
                    &canonical_paths[idx],
                    None,
                    format!(
                        "Source file label '{label}' is ambiguous across distinct input paths. Rename the colliding file or disable the source file column."
                    ),
                ));
            }
        }
    }
    Ok((labels, true))
}

fn common_ancestor_dir(paths: &[PathBuf]) -> Option<PathBuf> {
    let first_parent = paths.first()?.parent()?;
    let mut prefix: Vec<Component<'_>> = first_parent.components().collect();
    for path in &paths[1..] {
        let parent = path.parent()?;
        let comps: Vec<Component<'_>> = parent.components().collect();
        let common = prefix
            .iter()
            .zip(comps.iter())
            .take_while(|(a, b)| a == b)
            .count();
        prefix.truncate(common);
        if prefix.is_empty() {
            return None;
        }
    }
    let mut out = PathBuf::new();
    for comp in prefix {
        out.push(comp.as_os_str());
    }
    Some(out)
}

fn field_needs_quotes(field: &[u8], delimiter: u8, force_quotes: bool) -> bool {
    force_quotes
        || field
            .iter()
            .any(|&b| b == delimiter || b == b'"' || b == b'\n' || b == b'\r')
}

fn append_serialized_field_utf8(
    out: &mut Vec<u8>,
    field: &[u8],
    delimiter: u8,
    force_quotes: bool,
) {
    if !field_needs_quotes(field, delimiter, force_quotes) {
        out.extend_from_slice(field);
        return;
    }
    out.push(b'"');
    for &b in field {
        if b == b'"' {
            out.push(b'"');
        }
        out.push(b);
    }
    out.push(b'"');
}

fn serialized_field_encoded_len(
    field: &[u8],
    delimiter: u8,
    encoding: Encoding,
    force_quotes: bool,
) -> Result<usize, QuarryError> {
    let base = encoding.encoded_len(field)?;
    if !field_needs_quotes(field, delimiter, force_quotes) {
        return Ok(base);
    }
    let quote_count = field.iter().filter(|&&b| b == b'"').count();
    let extra_ascii = quote_count.saturating_add(2);
    Ok(base.saturating_add(extra_ascii.saturating_mul(encoding.width())))
}

fn serialize_record_utf8(
    out: &mut Vec<u8>,
    fields: &[&[u8]],
    delimiter: u8,
    leading_bom: bool,
    is_first_record: bool,
) {
    out.clear();
    if is_first_record && leading_bom {
        out.extend_from_slice(UTF8_BOM);
    }
    for (col, field) in fields.iter().enumerate() {
        if col > 0 {
            out.push(delimiter);
        }
        let force_quotes =
            is_first_record && !leading_bom && col == 0 && field.starts_with(UTF8_BOM);
        append_serialized_field_utf8(out, field, delimiter, force_quotes);
    }
    out.push(b'\n');
}

fn serialize_aligned_record_utf8<T: AsRef<[u8]>>(
    out: &mut Vec<u8>,
    fields: &[T],
    output_to_input: &[Option<usize>],
    source_label: Option<&[u8]>,
    delimiter: u8,
    leading_bom: bool,
    is_first_record: bool,
) {
    out.clear();
    if is_first_record && leading_bom {
        out.extend_from_slice(UTF8_BOM);
    }
    for (col, mapped) in output_to_input.iter().enumerate() {
        if col > 0 {
            out.push(delimiter);
        }
        let field = mapped.map(|ix| fields[ix].as_ref()).unwrap_or(&[]);
        let force_quotes =
            is_first_record && !leading_bom && col == 0 && field.starts_with(UTF8_BOM);
        append_serialized_field_utf8(out, field, delimiter, force_quotes);
    }
    if let Some(label) = source_label {
        if !output_to_input.is_empty() {
            out.push(delimiter);
        }
        let force_quotes = is_first_record
            && !leading_bom
            && output_to_input.is_empty()
            && label.starts_with(UTF8_BOM);
        append_serialized_field_utf8(out, label, delimiter, force_quotes);
    }
    out.push(b'\n');
}

/// Read and validate every record before offering a combined output for publication.
pub fn check_combine_files(
    paths: Vec<PathBuf>,
    options: CombineOptions,
) -> Result<CombineJob<CombinePlan>, QuarryError> {
    check_combine_files_with_encoding(paths, options, None)
}

/// Validate compatible encodings without guessing a legacy code page.
pub fn check_combine_files_with_encoding(
    paths: Vec<PathBuf>,
    options: CombineOptions,
    requested_encoding: Option<Encoding>,
) -> Result<CombineJob<CombinePlan>, QuarryError> {
    if paths.len() < 2 {
        return Err(QuarryError::InvalidOption(
            "select at least two files to combine",
        ));
    }
    if paths.len() > MAX_COMBINE_INPUTS {
        return Err(QuarryError::InvalidOption(
            "select at most 10,000 files to combine",
        ));
    }
    if options.schema_mode == CombineSchemaMode::AlignByHeader && !options.has_header {
        return Err(QuarryError::InvalidOption(
            "Align by header requires files with a header row. Use Strict mode for headerless files.",
        ));
    }
    let source_column_name = validate_source_column_name(&options.source_file_column)?;
    let reserialize =
        options.schema_mode == CombineSchemaMode::AlignByHeader || source_column_name.is_some();

    CombineJob::spawn(paths.len(), 0, move |state| {
        // Metadata pre-pass: resolve canonical paths, reject duplicates (path & OS file identity),
        // reject non-regular/compressed inputs, and determine source labels + total scan bytes.
        struct PreparedInput {
            canonical: PathBuf,
            stamp: SourceStamp,
            encoding: Encoding,
            delimiter: u8,
            bytes: u64,
        }

        let mut unique_paths = HashSet::with_capacity(paths.len());
        let mut unique_identities: HashSet<FileIdentity> = HashSet::with_capacity(paths.len());
        let mut prepared = Vec::with_capacity(paths.len());
        let mut common_encoding: Option<Encoding> = None;
        let mut strict_delimiter: Option<u8> = None;
        let mut first_delimiter: Option<u8> = None;
        let mut mixed_delimiters = false;
        let mut total_bytes_all = 0_u64;

        for (index, path) in paths.into_iter().enumerate() {
            if state.cancel.load(Ordering::Acquire) {
                return Ok(None);
            }
            state.file_index.store(index, Ordering::Release);
            let canonical = path
                .canonicalize()
                .map_err(|error| input_error(&path, None, error))?;
            if !unique_paths.insert(canonical.clone()) {
                return Err(input_error(
                    &path,
                    None,
                    "This file was selected more than once.",
                ));
            }
            let mut file =
                open_regular_file(&canonical).map_err(|error| input_error(&path, None, error))?;
            // Classify the open handle under the user's chosen name: a link named `.gz` to
            // plain text is rejected here as it is everywhere else.
            if let Some(problem) =
                crate::compressed::compressed_file_problem(&mut file, &path, "Combine Files")
                    .map_err(|error| input_error(&path, None, error))?
            {
                return Err(input_error(&path, None, problem));
            }
            let stamp = SourceStamp::from_file(&file)?;
            if let Some(identity) = stamp.file_identity()
                && !unique_identities.insert(identity)
            {
                return Err(input_error(
                    &path,
                    None,
                    "This file resolves to the same file on disk as another selected input (duplicate file identity).",
                ));
            }
            let encoding = Encoding::detect(&mut file, requested_encoding)
                .map_err(|error| input_error(&path, None, error))?;
            if common_encoding.is_some_and(|expected| expected != encoding) {
                return Err(input_error(
                    &path,
                    None,
                    "Encoding differs from the first file. Use Save As UTF-8 on each file before combining mixed encodings.",
                ));
            }
            common_encoding = Some(encoding);

            let observed_delimiter = if let Some(delimiter) = options.delimiter {
                RecordScanner::new(delimiter, encoding)?;
                delimiter
            } else {
                detect_file_delimiter(
                    &mut file,
                    Some(stamp.file_size()),
                    DEFAULT_SAMPLE_BYTES,
                    DEFAULT_MAX_RECORD_BYTES,
                    encoding,
                )
                .map_err(|error| input_error(&path, Some(1), error))?
            };

            if options.schema_mode == CombineSchemaMode::Strict {
                if let Some(expected) = strict_delimiter {
                    if expected != observed_delimiter {
                        return Err(input_error(
                            &path,
                            None,
                            "Delimiter differs from the first file. Select files with the same delimiter.",
                        ));
                    }
                } else {
                    strict_delimiter = Some(observed_delimiter);
                }
            }
            if let Some(first) = first_delimiter {
                if first != observed_delimiter {
                    mixed_delimiters = true;
                }
            } else {
                first_delimiter = Some(observed_delimiter);
            }

            let bytes = stamp.file_size();
            total_bytes_all = total_bytes_all.saturating_add(bytes);
            file.seek(SeekFrom::Start(0))?;
            drop(file);
            prepared.push(PreparedInput {
                canonical,
                stamp,
                encoding,
                delimiter: observed_delimiter,
                bytes,
            });
        }

        let common_encoding = common_encoding.expect("at least two inputs");
        let output_delimiter = options
            .delimiter
            .unwrap_or_else(|| first_delimiter.expect("at least two inputs"));
        state.total.store(total_bytes_all, Ordering::Release);

        let canonical_list: Vec<PathBuf> = prepared.iter().map(|p| p.canonical.clone()).collect();
        let (source_labels, source_uses_relative) = compute_source_labels(
            &canonical_list,
            options.relative_root.as_deref(),
            source_column_name.is_some(),
        )?;

        // Validate that `_source_file` column name & values can be encoded in `common_encoding`.
        if let Some(ref col_name) = source_column_name {
            common_encoding.encoded_len(col_name.as_bytes()).map_err(|e| {
                QuarryError::Encoding(format!(
                    "Source file column name '{col_name}' cannot be represented in the output encoding: {e}"
                ))
            })?;
            for (idx, label) in source_labels.iter().enumerate() {
                common_encoding
                    .encoded_len(label.as_bytes())
                    .map_err(|e| input_error(&canonical_list[idx], None, e))?;
            }
        }

        // Full Pass 1 validation scan (one open descriptor at a time).
        struct PerFileStats {
            input: CombineInput,
            added_columns: Vec<String>,
            added_columns_total: usize,
            reordered: bool,
            normalized_mappings: Vec<NormalizedHeaderMapping>,
            normalized_mappings_total: usize,
            data_payload_bytes: u64,
            max_data_payload_bytes: usize,
            max_data_utf8_payload_bytes: usize,
        }

        let mut file_stats: Vec<PerFileStats> = Vec::with_capacity(prepared.len());
        let mut strict_header: Option<Vec<Vec<u8>>> = None;
        let mut strict_width: Option<usize> = None;
        let mut union_headers: Vec<Vec<u8>> = Vec::new();
        let mut union_header_origins: Vec<usize> = Vec::new();
        let mut union_headers_utf8_bytes: usize = 0;
        let mut union_keys: HashMap<Vec<u8>, usize> = HashMap::new();
        let mut total_rows = 0_u64;
        let mut raw_output_bytes = 0_u64;
        let mut leading_bom = false;
        let mut retained_scan_drift_bytes = 0_usize;
        let mut retained_scan_drift_files = 0_usize;

        let extra_source_col = usize::from(source_column_name.is_some());
        let max_data_columns = MAX_TRANSFORMATION_COLUMNS.saturating_sub(extra_source_col);

        for (index, prep) in prepared.into_iter().enumerate() {
            if state.cancel.load(Ordering::Acquire) {
                return Ok(None);
            }
            state.file_index.store(index, Ordering::Release);

            let label = source_labels[index].clone();
            let source_label_encoded_len = if source_column_name.is_some() {
                serialized_field_encoded_len(
                    label.as_bytes(),
                    output_delimiter,
                    common_encoding,
                    false,
                )
                .map_err(|error| input_error(&prep.canonical, None, error))?
            } else {
                0
            };
            let source_label_utf8_len = if source_column_name.is_some() {
                serialized_field_encoded_len(
                    label.as_bytes(),
                    output_delimiter,
                    Encoding::Utf8,
                    false,
                )
                .map_err(|error| input_error(&prep.canonical, None, error))?
            } else {
                0
            };

            let mut input = CombineInput {
                path: prep.canonical,
                bytes: prep.bytes,
                data_rows: 0,
                delimiter: prep.delimiter,
                source_label: label,
                stamp: prep.stamp,
                encoding: prep.encoding,
                column_map: Vec::new(),
            };

            let mut source = check_source(&input)?;
            let mut records = 0_u64;
            let mut file_width: Option<usize> = None;
            let mut file_column_map: Vec<usize> = Vec::new();
            let mut file_added_columns: Vec<String> = Vec::new();
            let mut file_added_columns_total: usize = 0;
            let mut file_reordered = false;
            let mut file_norm_mappings: Vec<NormalizedHeaderMapping> = Vec::new();
            let mut file_norm_mappings_total: usize = 0;
            let mut file_data_payload_bytes = 0_u64;
            let mut file_max_data_payload_bytes = 0_usize;
            let mut file_max_data_utf8_payload_bytes = 0_usize;

            let complete = scan(
                &mut source,
                &input,
                input.delimiter,
                state,
                |record, row| {
                    let (bom, content) = if row == 0 {
                        input.encoding.strip_bom(record)
                    } else {
                        (&[][..], record)
                    };
                    let had_bom = !bom.is_empty();
                    if index == 0 && row == 0 {
                        leading_bom = had_bom;
                    }
                    let decoded = input
                        .encoding
                        .decode(content, DEFAULT_MAX_RECORD_BYTES)
                        .map_err(|error| input_error(&input.path, Some(row + 1), error))?;
                    let fields =
                        parse_record_with_field_limit(&decoded, input.delimiter, max_data_columns)
                            .map_err(|error| input_error(&input.path, Some(row + 1), error))?;

                    match options.schema_mode {
                        CombineSchemaMode::Strict => {
                            let expected = *strict_width.get_or_insert(fields.len());
                            if fields.len() != expected {
                                return Err(input_error(
                                    &input.path,
                                    Some(row + 1),
                                    format!(
                                        "Expected {expected} columns, found {}. No output was written.",
                                        fields.len()
                                    ),
                                ));
                            }
                            if row == 0 && options.has_header {
                                if let Some(expected_header) = &strict_header {
                                    if let Some(column) = expected_header
                                        .iter()
                                        .zip(&fields)
                                        .position(|(a, b)| a.as_slice() != b.as_ref())
                                    {
                                        return Err(input_error(
                                            &input.path,
                                            Some(1),
                                            format!(
                                                "Header column {} differs from the first file. Names and order must match exactly.",
                                                column + 1
                                            ),
                                        ));
                                    }
                                } else {
                                    strict_header =
                                        Some(fields.iter().map(|v| v.to_vec()).collect());
                                }
                            }
                            if row == 0 && resizes_or_maps(reserialize) {
                                file_column_map = (0..fields.len()).collect();
                            }
                        }
                        CombineSchemaMode::AlignByHeader => {
                            let expected = *file_width.get_or_insert(fields.len());
                            if fields.len() != expected {
                                return Err(input_error(
                                    &input.path,
                                    Some(row + 1),
                                    format!(
                                        "Expected {expected} columns (matching this file's header), found {}. No output was written.",
                                        fields.len()
                                    ),
                                ));
                            }
                            if row == 0 {
                                let mut seen_in_file: HashMap<Vec<u8>, usize> =
                                    HashMap::with_capacity(fields.len());
                                let mut prev_union_idx: Option<usize> = None;
                                file_column_map.reserve(fields.len());
                                for (col_ix, field) in fields.iter().enumerate() {
                                    let key = header_key(field, options.header_match);
                                    if let Some(&first_col) = seen_in_file.get(&key) {
                                        let display = String::from_utf8_lossy(field);
                                        return Err(input_error(
                                            &input.path,
                                            Some(1),
                                            format!(
                                                "Duplicate header '{display}' in columns {} and {}. Align by header requires unique column names in each file.",
                                                first_col + 1,
                                                col_ix + 1
                                            ),
                                        ));
                                    }
                                    seen_in_file.insert(key.clone(), col_ix);

                                    let union_idx = if let Some(&existing_idx) =
                                        union_keys.get(&key)
                                    {
                                        if options.header_match == HeaderMatchMode::Normalized
                                            && union_headers[existing_idx].as_slice()
                                                != field.as_ref()
                                        {
                                            file_norm_mappings_total += 1;
                                            if retained_scan_drift_files < MAX_COMBINE_DRIFT_ITEMS
                                                && file_norm_mappings.len()
                                                    < MAX_DRIFT_COLUMNS_PER_FILE
                                                && retained_scan_drift_bytes
                                                    < MAX_DRIFT_REPORT_TEXT_BYTES
                                            {
                                                let input_header = truncate_display_label(
                                                    field,
                                                    MAX_DRIFT_LABEL_BYTES,
                                                );
                                                let mapped_to = truncate_display_label(
                                                    &union_headers[existing_idx],
                                                    MAX_DRIFT_LABEL_BYTES,
                                                );
                                                let pair_bytes =
                                                    input_header.len() + mapped_to.len();
                                                if retained_scan_drift_bytes
                                                    .saturating_add(pair_bytes)
                                                    <= MAX_DRIFT_REPORT_TEXT_BYTES
                                                {
                                                    retained_scan_drift_bytes =
                                                        retained_scan_drift_bytes
                                                            .saturating_add(pair_bytes);
                                                    file_norm_mappings.push(
                                                        NormalizedHeaderMapping {
                                                            input_header,
                                                            mapped_to,
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                        existing_idx
                                    } else {
                                        if union_headers.len() >= max_data_columns {
                                            return Err(input_error(
                                                &input.path,
                                                Some(1),
                                                format!(
                                                    "Combined union exceeds the {MAX_TRANSFORMATION_COLUMNS}-column limit."
                                                ),
                                            ));
                                        }
                                        union_headers_utf8_bytes = union_headers_utf8_bytes
                                            .saturating_add(field.len())
                                            .saturating_add(1);
                                        if union_headers_utf8_bytes > DEFAULT_MAX_RECORD_BYTES {
                                            return Err(input_error(
                                                &input.path,
                                                Some(1),
                                                "Combined union header row exceeds the 64 MiB limit.",
                                            ));
                                        }
                                        let new_idx = union_headers.len();
                                        union_headers.push(field.to_vec());
                                        union_header_origins.push(index);
                                        union_keys.insert(key, new_idx);
                                        if index > 0 {
                                            file_added_columns_total += 1;
                                            if retained_scan_drift_files < MAX_COMBINE_DRIFT_ITEMS
                                                && file_added_columns.len()
                                                    < MAX_DRIFT_COLUMNS_PER_FILE
                                                && retained_scan_drift_bytes
                                                    < MAX_DRIFT_REPORT_TEXT_BYTES
                                            {
                                                let label = truncate_display_label(
                                                    field,
                                                    MAX_DRIFT_LABEL_BYTES,
                                                );
                                                if retained_scan_drift_bytes
                                                    .saturating_add(label.len())
                                                    <= MAX_DRIFT_REPORT_TEXT_BYTES
                                                {
                                                    retained_scan_drift_bytes =
                                                        retained_scan_drift_bytes
                                                            .saturating_add(label.len());
                                                    file_added_columns.push(label);
                                                }
                                            }
                                        }
                                        new_idx
                                    };
                                    if prev_union_idx.is_some_and(|prev| union_idx < prev) {
                                        file_reordered = true;
                                    }
                                    prev_union_idx = Some(union_idx);
                                    file_column_map.push(union_idx);
                                }
                            }
                        }
                    }

                    records += 1;

                    if !reserialize {
                        if included_record(options.has_header, index, row) {
                            let raw = output_record(record, index, row, input.encoding);
                            if raw.len().saturating_add(
                                output_ending(raw, input.encoding).len() * input.encoding.width(),
                            ) > DEFAULT_MAX_RECORD_BYTES
                            {
                                return Err(input_error(
                                    &input.path,
                                    Some(row + 1),
                                    "Adding the record ending would exceed the 64 MiB limit.",
                                ));
                            }
                            raw_output_bytes = raw_output_bytes
                                .checked_add(
                                    raw.len() as u64
                                        + (output_ending(raw, input.encoding).len()
                                            * input.encoding.width())
                                            as u64,
                                )
                                .ok_or(QuarryError::InvalidOption(
                                    "combined output size exceeds the supported limit",
                                ))?;
                        }
                    } else if !(options.has_header && row == 0) {
                        let is_first_output_record = !options.has_header && index == 0 && row == 0;
                        let mut row_payload = 0_usize;
                        let mut row_utf8_payload = 0_usize;
                        if is_first_output_record && leading_bom {
                            row_payload =
                                row_payload.saturating_add(common_encoding.encoded_len(UTF8_BOM)?);
                            row_utf8_payload = row_utf8_payload.saturating_add(UTF8_BOM.len());
                        }
                        for (col_ix, field) in fields.iter().enumerate() {
                            let force_quotes = is_first_output_record
                                && !leading_bom
                                && col_ix == 0
                                && field.starts_with(UTF8_BOM);
                            let flen = serialized_field_encoded_len(
                                field,
                                output_delimiter,
                                common_encoding,
                                force_quotes,
                            )
                            .map_err(|error| input_error(&input.path, Some(row + 1), error))?;
                            row_payload = row_payload.saturating_add(flen);
                            let utf8_len = if common_encoding == Encoding::Utf8 {
                                flen
                            } else {
                                serialized_field_encoded_len(
                                    field,
                                    output_delimiter,
                                    Encoding::Utf8,
                                    force_quotes,
                                )
                                .map_err(|error| input_error(&input.path, Some(row + 1), error))?
                            };
                            row_utf8_payload = row_utf8_payload.saturating_add(utf8_len);
                        }
                        row_payload = row_payload.saturating_add(source_label_encoded_len);
                        row_utf8_payload = row_utf8_payload.saturating_add(source_label_utf8_len);
                        file_max_data_payload_bytes = file_max_data_payload_bytes.max(row_payload);
                        file_max_data_utf8_payload_bytes =
                            file_max_data_utf8_payload_bytes.max(row_utf8_payload);
                        file_data_payload_bytes = file_data_payload_bytes
                            .checked_add(row_payload as u64)
                            .ok_or(QuarryError::InvalidOption(
                                "combined output size exceeds the supported limit",
                            ))?;
                    }
                    Ok(())
                },
            )?;
            if !complete {
                return Ok(None);
            }
            if records == 0 {
                return Err(input_error(
                    &input.path,
                    None,
                    "The file is empty. Remove it from the selection.",
                ));
            }
            check_source(&input)?;
            input.data_rows = records - u64::from(options.has_header);
            input.column_map = file_column_map;
            total_rows =
                total_rows
                    .checked_add(input.data_rows)
                    .ok_or(QuarryError::InvalidOption(
                        "combined row count exceeds the supported limit",
                    ))?;
            if !file_added_columns.is_empty() || !file_norm_mappings.is_empty() {
                retained_scan_drift_files += 1;
            }
            file_stats.push(PerFileStats {
                input,
                added_columns: file_added_columns,
                added_columns_total: file_added_columns_total,
                reordered: file_reordered,
                normalized_mappings: file_norm_mappings,
                normalized_mappings_total: file_norm_mappings_total,
                data_payload_bytes: file_data_payload_bytes,
                max_data_payload_bytes: file_max_data_payload_bytes,
                max_data_utf8_payload_bytes: file_max_data_utf8_payload_bytes,
            });
        }

        // Finalize output schema, check `_source_file` header collision, compute exact output_bytes,
        // and build bounded drift report.
        let mut output_headers: Vec<Vec<u8>> = match options.schema_mode {
            CombineSchemaMode::Strict => strict_header.unwrap_or_default(),
            CombineSchemaMode::AlignByHeader => union_headers,
        };
        let base_columns = match options.schema_mode {
            CombineSchemaMode::Strict => strict_width.expect("at least one file"),
            CombineSchemaMode::AlignByHeader => output_headers.len(),
        };

        if let Some(ref sc_name) = source_column_name
            && options.has_header
        {
            let sc_key = header_key(sc_name.as_bytes(), options.header_match);
            if let Some((col_idx, existing)) = output_headers
                .iter()
                .enumerate()
                .find(|(_, h)| header_key(h, options.header_match) == sc_key)
            {
                let origin_idx = match options.schema_mode {
                    CombineSchemaMode::Strict => 0,
                    CombineSchemaMode::AlignByHeader => {
                        union_header_origins.get(col_idx).copied().unwrap_or(0)
                    }
                };
                let existing_text = truncate_display_label(existing, MAX_DRIFT_LABEL_BYTES);
                return Err(QuarryError::CombineFile {
                    path: file_stats[origin_idx].input.path.clone(),
                    record: Some(1),
                    reason: format!(
                        "Input headers already contain '{existing_text}', which collides with the source file column '{sc_name}'. Choose a different source column name or disable the source file column."
                    ),
                });
            }
        }

        let source_file_column_bytes = source_column_name.as_ref().map(|s| s.as_bytes().to_vec());
        // Charge bounded `source_file_column` and retained `union_headers` display strings
        // against the global drift-report text budget while preserving the full name for output.
        let drift_source_column_label = source_column_name
            .as_deref()
            .map(|s| truncate_display_label(s.as_bytes(), MAX_DRIFT_LABEL_BYTES));
        let mut drift_text_bytes = drift_source_column_label.as_ref().map_or(0, String::len);
        let union_header_budget = MAX_DRIFT_REPORT_TEXT_BYTES / 2;
        let mut union_header_strings: Vec<String> = Vec::new();
        for header in &output_headers {
            let label = truncate_display_label(header, MAX_DRIFT_LABEL_BYTES);
            if drift_text_bytes.saturating_add(label.len()) <= union_header_budget {
                drift_text_bytes = drift_text_bytes.saturating_add(label.len());
                union_header_strings.push(label);
            } else {
                break;
            }
        }
        if let Some(ref sc_bytes) = source_file_column_bytes
            && options.has_header
        {
            output_headers.push(sc_bytes.clone());
        }
        let total_output_columns = base_columns + extra_source_col;

        let output_bytes = if !reserialize {
            raw_output_bytes
        } else {
            let delim_and_lf_utf8 = total_output_columns.saturating_sub(1).saturating_add(1);
            let delim_and_lf_bytes = delim_and_lf_utf8.saturating_mul(common_encoding.width());
            let mut total = 0_u64;
            if options.has_header {
                let mut hdr_buf = Vec::new();
                let hdr_refs: Vec<&[u8]> = output_headers.iter().map(Vec::as_slice).collect();
                serialize_record_utf8(&mut hdr_buf, &hdr_refs, output_delimiter, leading_bom, true);
                let hdr_encoded_len = common_encoding.encoded_len(&hdr_buf)?;
                if hdr_buf.len() > DEFAULT_MAX_RECORD_BYTES
                    || hdr_encoded_len > DEFAULT_MAX_RECORD_BYTES
                {
                    return Err(QuarryError::RecordTooLarge {
                        limit: DEFAULT_MAX_RECORD_BYTES,
                    });
                }
                total =
                    total
                        .checked_add(hdr_encoded_len as u64)
                        .ok_or(QuarryError::InvalidOption(
                            "combined output size exceeds the supported limit",
                        ))?;
            }
            for stat in &file_stats {
                if stat.input.data_rows > 0 {
                    let max_row_bytes = stat
                        .max_data_payload_bytes
                        .saturating_add(delim_and_lf_bytes);
                    let max_row_utf8 = stat
                        .max_data_utf8_payload_bytes
                        .saturating_add(delim_and_lf_utf8);
                    if max_row_bytes > DEFAULT_MAX_RECORD_BYTES
                        || max_row_utf8 > DEFAULT_MAX_RECORD_BYTES
                    {
                        return Err(input_error(
                            &stat.input.path,
                            None,
                            "Combined row with aligned columns exceeds the 64 MiB limit.",
                        ));
                    }
                    let sep_total = stat
                        .input
                        .data_rows
                        .checked_mul(delim_and_lf_bytes as u64)
                        .ok_or(QuarryError::InvalidOption(
                            "combined output size exceeds the supported limit",
                        ))?;
                    let file_total = stat.data_payload_bytes.checked_add(sep_total).ok_or(
                        QuarryError::InvalidOption(
                            "combined output size exceeds the supported limit",
                        ),
                    )?;
                    total = total
                        .checked_add(file_total)
                        .ok_or(QuarryError::InvalidOption(
                            "combined output size exceeds the supported limit",
                        ))?;
                }
            }
            total
        };

        // Build strictly bounded schema-drift report (capped by item count, per-file column count,
        // per-label bytes, and total retained text budget).
        let mut drift_entries = Vec::new();
        let mut files_with_drift = 0_usize;
        let mut truncated_entries = 0_usize;
        if options.schema_mode == CombineSchemaMode::AlignByHeader {
            let base_output_headers = &output_headers[..base_columns];
            let union_len = base_output_headers.len();
            for stat in &file_stats {
                let missing_count = union_len.saturating_sub(stat.input.column_map.len());
                let has_drift = stat.reordered
                    || stat.added_columns_total > 0
                    || missing_count > 0
                    || stat.normalized_mappings_total > 0
                    || stat.input.delimiter != output_delimiter;
                if has_drift {
                    files_with_drift += 1;
                    if drift_entries.len() < MAX_COMBINE_DRIFT_ITEMS
                        && drift_text_bytes < MAX_DRIFT_REPORT_TEXT_BYTES
                    {
                        let mut missing_columns = Vec::new();
                        if missing_count > 0 {
                            let present: HashSet<usize> =
                                stat.input.column_map.iter().copied().collect();
                            for (u, raw_header) in base_output_headers.iter().enumerate() {
                                if !present.contains(&u) {
                                    if missing_columns.len() < MAX_DRIFT_COLUMNS_PER_FILE {
                                        let label = union_header_strings
                                            .get(u)
                                            .cloned()
                                            .unwrap_or_else(|| {
                                                truncate_display_label(
                                                    raw_header,
                                                    MAX_DRIFT_LABEL_BYTES,
                                                )
                                            });
                                        missing_columns.push(label);
                                    } else {
                                        let rem =
                                            missing_count.saturating_sub(missing_columns.len());
                                        missing_columns.push(format!("… (+{rem} more)"));
                                        break;
                                    }
                                }
                            }
                        }
                        let mut added_columns = stat.added_columns.clone();
                        if stat.added_columns_total > added_columns.len() {
                            let rem = stat.added_columns_total - added_columns.len();
                            added_columns.push(format!("… (+{rem} more)"));
                        }
                        let truncated_normalized_mappings = stat
                            .normalized_mappings_total
                            .saturating_sub(stat.normalized_mappings.len());
                        let entry_bytes = stat.input.source_label.len()
                            + added_columns.iter().map(String::len).sum::<usize>()
                            + missing_columns.iter().map(String::len).sum::<usize>()
                            + stat
                                .normalized_mappings
                                .iter()
                                .map(|m| m.input_header.len() + m.mapped_to.len())
                                .sum::<usize>();
                        if drift_text_bytes.saturating_add(entry_bytes)
                            <= MAX_DRIFT_REPORT_TEXT_BYTES
                        {
                            drift_text_bytes = drift_text_bytes.saturating_add(entry_bytes);
                            drift_entries.push(CombineFileDrift {
                                path: stat.input.path.clone(),
                                display_name: stat.input.source_label.clone(),
                                delimiter: stat.input.delimiter,
                                reordered: stat.reordered,
                                added_columns,
                                missing_columns,
                                normalized_mappings: stat.normalized_mappings.clone(),
                                truncated_normalized_mappings,
                            });
                        } else {
                            truncated_entries += 1;
                        }
                    } else {
                        truncated_entries += 1;
                    }
                }
            }
        }

        let inputs: Vec<CombineInput> = file_stats.into_iter().map(|s| s.input).collect();
        for input in &inputs {
            if state.cancel.load(Ordering::Acquire) {
                return Ok(None);
            }
            check_source(input)?;
        }

        let drift = CombineDriftReport {
            union_headers: union_header_strings,
            source_file_column: drift_source_column_label,
            source_file_uses_relative_paths: source_uses_relative,
            mixed_delimiters,
            reserialized: reserialize,
            files_with_drift,
            entries: drift_entries,
            truncated_entries,
        };

        Ok(Some(CombinePlan {
            inputs,
            columns: total_output_columns,
            delimiter: output_delimiter,
            has_header: options.has_header,
            encoding: common_encoding,
            schema_mode: options.schema_mode,
            header_match: options.header_match,
            data_rows: total_rows,
            output_bytes,
            drift,
            reserialize,
            leading_bom,
            output_headers,
            source_file_column_name: source_file_column_bytes,
            expansion_guard: options.expansion_guard,
        }))
    })
}

fn resizes_or_maps(reserialize: bool) -> bool {
    reserialize
}

impl CombinePlan {
    /// Create a new file atomically. Existing destinations and source aliases are never replaced.
    pub fn start_write(
        self,
        destination: PathBuf,
    ) -> Result<CombineJob<CombineSummary>, QuarryError> {
        crate::compressed::reject_compressed_destination(&destination)?;
        if self
            .inputs
            .iter()
            .any(|input| input.encoding != self.encoding)
        {
            return Err(QuarryError::InvalidOption(
                "combine plan encoding changed after validation",
            ));
        }
        let total = self
            .inputs
            .iter()
            .fold(0_u64, |total, input| total.saturating_add(input.bytes));
        CombineJob::spawn(self.inputs.len(), total, move |state| {
            if state.cancel.load(Ordering::Acquire) {
                return Ok(None);
            }
            check_storage(output_parent(&destination), self.output_bytes)?;
            let guards = self
                .inputs
                .iter()
                .map(|input| (input.path.clone(), input.stamp.clone()))
                .collect();
            let prepared = crate::destination::PreparedDestination::new(destination.clone())?;
            if let Some(ref exp_guard) = self.expansion_guard {
                let physical = prepared.reported_path().map_err(|error| {
                    storage_error(output_parent(&prepared.physical_path()), error)
                })?;
                crate::combine_expand::check_combine_destination_against_expansion(
                    &physical,
                    &exp_guard.root,
                    &exp_guard.glob,
                    exp_guard.max_depth,
                )?;
            }
            let mut output = ExportTarget::new_combined_at(guards, prepared)?;
            output.configure(self.encoding, self.encoding, DEFAULT_MAX_RECORD_BYTES);

            if !self.reserialize {
                let mut bytes_written = 0_u64;
                for (index, input) in self.inputs.iter().enumerate() {
                    if state.cancel.load(Ordering::Acquire) {
                        return Ok(None);
                    }
                    state.file_index.store(index, Ordering::Release);
                    let mut source = check_source(input)?;
                    if !scan(&mut source, input, self.delimiter, state, |record, row| {
                        if included_record(self.has_header, index, row) {
                            let raw = output_record(record, index, row, self.encoding);
                            output.write_raw_all(raw)?;
                            bytes_written += raw.len() as u64;
                            let ending = output_ending(raw, self.encoding);
                            output.write_all(ending)?;
                            bytes_written += (ending.len() * self.encoding.width()) as u64;
                        }
                        Ok(())
                    })? {
                        return Ok(None);
                    }
                    check_source(input)?;
                }
                if bytes_written != self.output_bytes {
                    return Err(QuarryError::SourceChanged);
                }
                return match output.publish(self.data_rows, bytes_written, &state.cancel)? {
                    FilterExportOutcome::Complete(summary) => Ok(Some(CombineSummary {
                        destination: summary.destination,
                        data_rows: self.data_rows,
                        bytes_written,
                    })),
                    FilterExportOutcome::Cancelled => Ok(None),
                };
            }

            // Re-serialized streaming write (`AlignByHeader` and/or `_source_file` column).
            let mut row_buf = Vec::new();
            let has_source_col = self.source_file_column_name.is_some();
            let base_cols = self.columns.saturating_sub(usize::from(has_source_col));
            let max_data_columns =
                MAX_TRANSFORMATION_COLUMNS.saturating_sub(usize::from(has_source_col));

            if self.has_header {
                let hdr_refs: Vec<&[u8]> = self.output_headers.iter().map(Vec::as_slice).collect();
                serialize_record_utf8(
                    &mut row_buf,
                    &hdr_refs,
                    self.delimiter,
                    self.leading_bom,
                    true,
                );
                output.write_all(&row_buf)?;
            }

            for (index, input) in self.inputs.iter().enumerate() {
                if state.cancel.load(Ordering::Acquire) {
                    return Ok(None);
                }
                state.file_index.store(index, Ordering::Release);
                let mut source = check_source(input)?;
                let source_label_opt = has_source_col.then_some(input.source_label.as_bytes());
                let mut output_to_input: Vec<Option<usize>> = vec![None; base_cols];
                for (in_col, &out_col) in input.column_map.iter().enumerate() {
                    output_to_input[out_col] = Some(in_col);
                }

                if !scan(&mut source, input, input.delimiter, state, |record, row| {
                    if self.has_header && row == 0 {
                        return Ok(());
                    }
                    let content = if row == 0 {
                        input.encoding.strip_bom(record).1
                    } else {
                        record
                    };
                    let decoded = input
                        .encoding
                        .decode(content, DEFAULT_MAX_RECORD_BYTES)
                        .map_err(|error| input_error(&input.path, Some(row + 1), error))?;
                    let fields =
                        parse_record_with_field_limit(&decoded, input.delimiter, max_data_columns)
                            .map_err(|error| input_error(&input.path, Some(row + 1), error))?;
                    if fields.len() != input.column_map.len() {
                        return Err(QuarryError::SourceChanged);
                    }
                    let is_first_output_record = !self.has_header && index == 0 && row == 0;
                    serialize_aligned_record_utf8(
                        &mut row_buf,
                        &fields,
                        &output_to_input,
                        source_label_opt,
                        self.delimiter,
                        self.leading_bom,
                        is_first_output_record,
                    );
                    output.write_all(&row_buf)?;
                    Ok(())
                })? {
                    return Ok(None);
                }
                check_source(input)?;
            }

            let bytes_written = output.bytes_written();
            if bytes_written != self.output_bytes {
                return Err(QuarryError::SourceChanged);
            }
            match output.publish(self.data_rows, bytes_written, &state.cancel)? {
                FilterExportOutcome::Complete(summary) => Ok(Some(CombineSummary {
                    destination: summary.destination,
                    data_rows: self.data_rows,
                    bytes_written,
                })),
                FilterExportOutcome::Cancelled => Ok(None),
            }
        })
    }
}

fn included_record(has_header: bool, file: usize, row: u64) -> bool {
    !has_header || file == 0 || row != 0
}
fn output_record(record: &[u8], file: usize, row: u64, encoding: Encoding) -> &[u8] {
    if file != 0 && row == 0 {
        encoding.strip_bom(record).1
    } else {
        record
    }
}

fn output_ending(record: &[u8], encoding: Encoding) -> &'static [u8] {
    if encoding.ends_with_ascii(record, b'\n') {
        b""
    } else if encoding.ends_with_ascii(record, b'\r') {
        // The existing CR is field data. A separate CRLF terminator preserves it.
        b"\r\n"
    } else {
        b"\n"
    }
}

// Only the current record and a fixed read chunk are retained. The limit is checked
// before appending, including records spanning multiple chunks and the final record.
fn scan(
    file: &mut File,
    input: &CombineInput,
    delimiter: u8,
    state: &Progress,
    mut record_fn: impl FnMut(&[u8], u64) -> Result<(), QuarryError>,
) -> Result<bool, QuarryError> {
    let mut scanner = RecordScanner::new(delimiter, input.encoding)?;
    let mut chunk = vec![0; input.encoding.chunk_size(DEFAULT_READ_CHUNK)];
    let mut record = Vec::new();
    let mut offset = 0_u64;
    let mut row = 0_u64;
    loop {
        if state.cancel.load(Ordering::Acquire) {
            return Ok(false);
        }
        let read = input
            .encoding
            .read_chunk(file, &mut chunk)
            .map_err(|error| input_error(&input.path, Some(row + 1), error))?;
        if read == 0 {
            let mut last = false;
            scanner
                .finish(offset, |_| last = true)
                .map_err(|error| input_error(&input.path, Some(row + 1), error))?;
            if last {
                record_fn(&record, row)?;
            }
            return Ok(!state.cancel.load(Ordering::Acquire));
        }
        if offset.saturating_add(read as u64) > input.bytes {
            return Err(input_error(
                &input.path,
                None,
                "File changed during processing.",
            ));
        }
        let mut start = 0;
        let mut error = None;
        let scanned = scanner.scan_chunk(&chunk[..read], offset, |end| {
            if error.is_some() || state.cancel.load(Ordering::Acquire) {
                return;
            }
            let end = (end - offset) as usize;
            if record.len().saturating_add(end - start) > DEFAULT_MAX_RECORD_BYTES {
                error = Some(input_error(
                    &input.path,
                    Some(row + 1),
                    "Record exceeds the 64 MiB limit.",
                ));
                return;
            }
            record.extend_from_slice(&chunk[start..end]);
            if let Err(found) = record_fn(&record, row) {
                error = Some(found);
            }
            record.clear();
            row += 1;
            start = end;
        });
        if let Some(error) = error {
            return Err(error);
        }
        if state.cancel.load(Ordering::Acquire) {
            return Ok(false);
        }
        scanned.map_err(|error| input_error(&input.path, Some(row + 1), error))?;
        if record.len().saturating_add(read - start) > DEFAULT_MAX_RECORD_BYTES {
            return Err(input_error(
                &input.path,
                Some(row + 1),
                "Record exceeds the 64 MiB limit.",
            ));
        }
        record.extend_from_slice(&chunk[start..read]);
        offset += read as u64;
        state.bytes.fetch_add(read as u64, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combine_expand::{CombineFolderOptions, expand_combine_folder};
    use std::fs;

    fn inputs(dir: &Path, contents: &[&[u8]]) -> Vec<PathBuf> {
        contents
            .iter()
            .enumerate()
            .map(|(i, bytes)| {
                let path = dir.join(format!("input-{i}.csv"));
                fs::write(&path, bytes).unwrap();
                path
            })
            .collect()
    }
    fn plan(paths: Vec<PathBuf>, has_header: bool) -> Result<CombinePlan, QuarryError> {
        Ok(check_combine_files(
            paths,
            CombineOptions {
                has_header,
                ..CombineOptions::default()
            },
        )?
        .wait()?
        .unwrap())
    }

    #[test]
    fn combines_varied_file_counts_in_selected_order_with_duplicates_and_quoting() {
        for count in [2, 5, 10] {
            let dir = tempfile::tempdir().unwrap();
            let records = (0..count)
                .map(|i| format!("ID,Name\r\n{},\"line one\nline two\"", i / 2).into_bytes())
                .collect::<Vec<_>>();
            let mut paths = inputs(
                dir.path(),
                &records.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            );
            paths.reverse();
            let before = paths
                .iter()
                .map(fs::read)
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let plan = plan(paths.clone(), true).unwrap();
            assert_eq!(plan.inputs.len(), count);
            assert_eq!(plan.data_rows, count as u64);
            assert_eq!(plan.columns, 2);
            let mut expected = b"ID,Name\r\n".to_vec();
            for i in (0..count).rev() {
                expected
                    .extend_from_slice(format!("{},\"line one\nline two\"\n", i / 2).as_bytes());
            }
            assert_eq!(plan.output_bytes, expected.len() as u64);
            let destination = dir.path().join("combined.csv");
            let summary = plan
                .start_write(destination.clone())
                .unwrap()
                .wait()
                .unwrap()
                .unwrap();
            assert_eq!(summary.data_rows, count as u64);
            assert_eq!(summary.bytes_written, expected.len() as u64);
            assert_eq!(fs::read(destination).unwrap(), expected);
            for (path, bytes) in paths.iter().zip(before) {
                assert_eq!(fs::read(path).unwrap(), bytes);
            }
        }
    }

    #[test]
    fn order_unicode_boms_header_only_and_empty_cells_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = inputs(
            dir.path(),
            &[
                "\u{feff}ID,名称\r\n1,\"a,b\"\r\n".as_bytes(),
                "\u{feff}ID,名称\n2,\n".as_bytes(),
                "ID,名称\n".as_bytes(),
            ],
        );
        paths.swap(0, 1);
        let destination = dir.path().join("out.csv");
        plan(paths, true)
            .unwrap()
            .start_write(destination.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(destination).unwrap(),
            "\u{feff}ID,名称\n2,\n1,\"a,b\"\r\n".as_bytes()
        );
    }

    #[test]
    fn headerless_files_keep_their_first_rows_and_strip_only_input_boms() {
        let dir = tempfile::tempdir().unwrap();
        let paths = inputs(dir.path(), &[b"1,one", b"\xef\xbb\xbf2,two\n"]);
        let plan = plan(paths, false).unwrap();
        assert_eq!(plan.data_rows, 2);
        let destination = dir.path().join("out.csv");
        plan.start_write(destination.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(destination).unwrap(), b"1,one\n2,two\n");
    }

    #[test]
    fn auto_detects_unterminated_header_only_and_single_record_inputs() {
        for delimiter in [',', '\t', '|', ';'] {
            for (first, second, has_header, rows, expected) in [
                (
                    format!("ID{delimiter}Name"),
                    format!("ID{delimiter}Name\n2{delimiter}two\n"),
                    true,
                    1,
                    format!("ID{delimiter}Name\n2{delimiter}two\n"),
                ),
                (
                    format!("ID{delimiter}Name"),
                    format!("ID{delimiter}Name"),
                    true,
                    0,
                    format!("ID{delimiter}Name\n"),
                ),
                (
                    format!("1{delimiter}\"first\nvalue\""),
                    format!("2{delimiter}second"),
                    false,
                    2,
                    format!("1{delimiter}\"first\nvalue\"\n2{delimiter}second\n"),
                ),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let paths = inputs(dir.path(), &[first.as_bytes(), second.as_bytes()]);
                let opened =
                    crate::Session::open(&paths[0], crate::OpenOptions::default()).unwrap();
                assert_eq!(opened.dialect.delimiter, delimiter as u8);
                assert_eq!(opened.first_rows[0].fields.len(), 2);
                let checked = plan(paths, has_header).unwrap();
                assert_eq!(checked.delimiter, delimiter as u8);
                assert_eq!(checked.columns, 2);
                assert_eq!(checked.data_rows, rows);
                let output = dir.path().join("out.csv");
                checked
                    .start_write(output.clone())
                    .unwrap()
                    .wait()
                    .unwrap()
                    .unwrap();
                assert_eq!(fs::read(&output).unwrap(), expected.as_bytes());
                let reopened =
                    crate::Session::open(&output, crate::OpenOptions::default()).unwrap();
                assert_eq!(reopened.dialect.delimiter, delimiter as u8);
                assert_eq!(reopened.first_rows[0].fields.len(), 2);
            }
        }
    }

    #[test]
    fn detects_long_first_records_and_rejects_their_width_mismatches() {
        let payload = "x".repeat(DEFAULT_SAMPLE_BYTES + 32);
        for delimiter in [',', '\t', '|', ';'] {
            for quoted in [false, true] {
                let field = if quoted {
                    format!("\"{payload}\ninside{delimiter}field\"")
                } else {
                    payload.clone()
                };
                let first = format!("1{delimiter}{field}");
                let second = format!("2{delimiter}two\n");
                let dir = tempfile::tempdir().unwrap();
                let paths = inputs(dir.path(), &[first.as_bytes(), second.as_bytes()]);
                let opened =
                    crate::Session::open(&paths[0], crate::OpenOptions::default()).unwrap();
                assert_eq!(opened.dialect.delimiter, delimiter as u8);
                assert_eq!(opened.first_rows[0].fields.len(), 2);
                let checked = plan(paths, false).unwrap();
                assert_eq!(checked.delimiter, delimiter as u8);
                assert_eq!(checked.columns, 2);
                let output = dir.path().join("out.csv");
                checked.start_write(output.clone()).unwrap().wait().unwrap();
                assert_eq!(
                    fs::read(&output).unwrap(),
                    format!("{first}\n{second}").as_bytes()
                );

                let mismatched = format!("2{delimiter}{field}{delimiter}extra");
                let paths = inputs(dir.path(), &[first.as_bytes(), mismatched.as_bytes()]);
                let error = plan(paths, false).unwrap_err().to_string();
                assert!(error.contains("Expected 2 columns, found 3"), "{error}");
            }
        }
    }

    #[test]
    fn preserves_trailing_carriage_returns_as_field_data() {
        for (first, second, has_header, expected) in [
            (
                b"1,one\r".as_slice(),
                b"2,two\r".as_slice(),
                false,
                b"1,one\r\r\n2,two\r\r\n".as_slice(),
            ),
            (
                b"ID,Name\r".as_slice(),
                b"ID,\"Name\r\"\n2,two\r".as_slice(),
                true,
                b"ID,Name\r\r\n2,two\r\r\n".as_slice(),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let checked = plan(inputs(dir.path(), &[first, second]), has_header).unwrap();
            assert_eq!(checked.output_bytes, expected.len() as u64);
            let output = dir.path().join("out.csv");
            let summary = checked
                .start_write(output.clone())
                .unwrap()
                .wait()
                .unwrap()
                .unwrap();
            assert_eq!(summary.bytes_written, expected.len() as u64);
            assert_eq!(fs::read(&output).unwrap(), expected);
            let opened = crate::Session::open(output, crate::OpenOptions::default()).unwrap();
            assert_eq!(opened.first_rows[1].fields[1], b"two\r");
            assert_eq!(
                opened.first_rows[0].fields[1],
                if has_header {
                    b"Name\r".as_slice()
                } else {
                    b"one\r".as_slice()
                }
            );
        }
    }

    #[test]
    fn rejects_header_order_case_spaces_and_late_width_mismatches() {
        for bad in [
            b"Name,ID\na,2\n".as_slice(),
            b"id,Name\n2,b\n",
            b"ID,Name \n2,b\n",
            b"ID,Name\n2,b\n3\n",
            b"ID,Name\n2,b,c\n",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let paths = inputs(dir.path(), &[b"ID,Name\n1,a\n", bad]);
            let error = plan(paths, true).unwrap_err().to_string();
            assert!(error.contains("input-1.csv"), "{error}");
            assert!(error.contains("record"), "{error}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn rejects_empty_duplicate_malformed_and_differently_delimited_files() {
        for bad in [
            b"".as_slice(),
            b"ID\tName\n2\tb\n",
            b"ID,Name\n2,\"unfinished",
        ] {
            let dir = tempfile::tempdir().unwrap();
            assert!(plan(inputs(dir.path(), &[b"ID,Name\n1,a\n", bad]), true).is_err());
        }
        let dir = tempfile::tempdir().unwrap();
        let paths = inputs(dir.path(), &[b"a,b\n"]);
        assert!(check_combine_files(paths.clone(), CombineOptions::default()).is_err());
        assert!(
            plan(vec![paths[0].clone(), paths[0].clone()], true)
                .unwrap_err()
                .to_string()
                .contains("more than once")
        );
    }

    #[test]
    fn stale_inputs_and_existing_destinations_never_publish_or_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let paths = inputs(dir.path(), &[b"ID,Name\n1,a\n", b"ID,Name\n2,b\n"]);
        let checked = plan(paths.clone(), true).unwrap();
        let destination = dir.path().join("out.csv");
        fs::write(&destination, b"keep me").unwrap();
        assert!(
            checked
                .clone()
                .start_write(destination.clone())
                .unwrap()
                .wait()
                .is_err()
        );
        assert_eq!(fs::read(&destination).unwrap(), b"keep me");
        fs::remove_file(&destination).unwrap();
        fs::write(&paths[0], b"ID,Name\n9,a\n").unwrap();
        assert!(
            checked
                .start_write(destination.clone())
                .unwrap()
                .wait()
                .is_err()
        );
        assert!(!destination.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        let checked = plan(paths.clone(), true).unwrap();
        assert!(
            checked
                .start_write(paths[1].clone())
                .unwrap()
                .wait()
                .is_err()
        );
        assert_eq!(fs::read(&paths[1]).unwrap(), b"ID,Name\n2,b\n");
    }

    #[test]
    fn cancelled_scan_stops_within_a_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let paths = inputs(dir.path(), &[b"a,b\n1,2\n", b"a,b\n3,4\n"]);
        let checked = plan(paths, true).unwrap();
        let input = &checked.inputs[0];
        let state = Progress {
            file_index: AtomicUsize::new(0),
            files: 2,
            bytes: AtomicU64::new(0),
            total: AtomicU64::new(input.bytes),
            done: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        };
        let mut file = check_source(input).unwrap();
        let mut visited = 0;
        assert!(
            !scan(&mut file, input, b',', &state, |_, _| {
                visited += 1;
                state.cancel.store(true, Ordering::Release);
                Ok(())
            })
            .unwrap()
        );
        assert_eq!(visited, 1);
    }

    #[test]
    fn records_crossing_read_chunks_keep_exact_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let large = [
            b"ID,Name\n1,\"".as_slice(),
            &vec![b'x'; DEFAULT_READ_CHUNK + 5],
            b"\nend\"",
        ]
        .concat();
        let paths = inputs(dir.path(), &[&large, b"ID,Name\n2,last\n"]);
        let destination = dir.path().join("out.csv");
        plan(paths, true)
            .unwrap()
            .start_write(destination.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(destination).unwrap(),
            [large.as_slice(), b"\n2,last\n"].concat()
        );
    }

    #[test]
    fn publication_rechecks_every_input_and_cleans_up_on_conflict_or_cancel() {
        for cancel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let paths = inputs(dir.path(), &[b"ID,Name\n1,a\n", b"ID,Name\n2,b\n"]);
            let checked = plan(paths.clone(), true).unwrap();
            let destination = dir.path().join("out.csv");
            let guards = checked
                .inputs
                .iter()
                .map(|input| (input.path.clone(), input.stamp.clone()))
                .collect();
            let mut target = ExportTarget::new_combined(guards, destination.clone()).unwrap();
            target.write_all(b"ID,Name\n1,a\n2,b\n").unwrap();
            if !cancel {
                fs::write(&paths[1], b"ID,Name\nchanged,b\n").unwrap();
            }
            let result = target.publish(2, 20, &AtomicBool::new(cancel));
            if cancel {
                assert!(matches!(result, Ok(FilterExportOutcome::Cancelled)));
            } else {
                assert!(result.unwrap_err().to_string().contains("input-1.csv"));
            }
            assert!(!destination.exists());
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn panicking_worker_still_becomes_pollable_and_reports_failure() {
        let job = CombineJob::<()>::spawn(2, 0, |_| panic!("test worker failure")).unwrap();
        while !job.progress().done {
            thread::yield_now();
        }
        assert!(matches!(job.wait(), Err(QuarryError::WorkerPanicked)));
    }

    // =========================================================================
    // Phase 7A-2: Combine Files v2 tests
    // =========================================================================

    #[test]
    fn align_by_header_30_shard_shuffled_union_matches_oracle() {
        let dir = tempfile::tempdir().unwrap();
        let all_cols = ["id", "region", "amount", "note", "status", "extra"];
        let mut paths = Vec::new();
        let mut oracle_union: Vec<String> = Vec::new();
        let mut oracle_rows: Vec<(String, HashMap<String, String>)> = Vec::new();

        for shard in 0..30_usize {
            // Deterministic rotating & shuffled subset of columns per shard.
            let mut cols: Vec<&str> = Vec::new();
            let base_idx = shard % all_cols.len();
            let col_count = 3 + (shard % 3);
            for offset in 0..col_count {
                let c = all_cols[(base_idx + offset * 2) % all_cols.len()];
                if !cols.contains(&c) {
                    cols.push(c);
                }
            }
            if shard % 2 == 1 {
                cols.reverse();
            }
            for &c in &cols {
                if !oracle_union.iter().any(|u| u == c) {
                    oracle_union.push(c.to_owned());
                }
            }

            let delim = if shard % 4 == 3 { '\t' } else { ',' };
            let mut body = cols.join(&delim.to_string());
            body.push_str(if shard % 3 == 0 { "\r\n" } else { "\n" });
            let filename = format!("part{}.csv", shard + 1);
            for r in 0..3 {
                let mut row_map = HashMap::new();
                let mut vals = Vec::new();
                for &c in &cols {
                    let val = if c == "note" {
                        format!("line1\nval,{shard}-{r}")
                    } else {
                        format!("{c}_{shard}_{r}")
                    };
                    row_map.insert(c.to_owned(), val.clone());
                    if val.contains(delim) || val.contains('\n') || val.contains('"') {
                        vals.push(format!("\"{}\"", val.replace('"', "\"\"")));
                    } else {
                        vals.push(val);
                    }
                }
                oracle_rows.push((filename.clone(), row_map));
                body.push_str(&vals.join(&delim.to_string()));
                body.push('\n');
            }
            let p = dir.path().join(&filename);
            fs::write(&p, body.as_bytes()).unwrap();
            paths.push(p);
        }

        let expanded = expand_combine_folder(CombineFolderOptions {
            root: dir.path().to_path_buf(),
            glob: "part*.csv".to_owned(),
            max_depth: 0,
            destination: None,
        })
        .unwrap();
        assert_eq!(expanded.selected.len(), 30);
        // Natural order check: part2.csv comes before part10.csv.
        assert_eq!(
            expanded.selected[1].file_name().unwrap().to_str().unwrap(),
            "part2.csv"
        );
        assert_eq!(
            expanded.selected[9].file_name().unwrap().to_str().unwrap(),
            "part10.csv"
        );

        let checked = check_combine_files(
            expanded.selected,
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                source_file_column: Some(SourceFileColumnOptions::default()),
                relative_root: Some(expanded.root),
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();

        assert_eq!(checked.data_rows, 90);
        assert_eq!(checked.columns, oracle_union.len() + 1);
        assert_eq!(checked.drift.union_headers, oracle_union);
        assert_eq!(
            checked.drift.source_file_column.as_deref(),
            Some("_source_file")
        );
        assert!(!checked.drift.source_file_uses_relative_paths);
        assert!(checked.drift.mixed_delimiters);
        assert!(checked.drift.reserialized);
        assert!(checked.drift.files_with_drift > 0);

        let out = dir.path().join("combined.csv");
        let summary = checked
            .clone()
            .start_write(out.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(summary.bytes_written, checked.output_bytes);
        assert_eq!(summary.data_rows, 90);

        // Verify every single output cell against the independent oracle.
        let opened = crate::Session::open(&out, crate::OpenOptions::default()).unwrap();
        let expected_headers: Vec<Vec<u8>> = oracle_union
            .iter()
            .map(|h| h.as_bytes().to_vec())
            .chain(std::iter::once(b"_source_file".to_vec()))
            .collect();
        assert_eq!(opened.first_rows[0].fields, expected_headers);
        let index = opened
            .start_indexing(crate::IndexConfig::default())
            .unwrap()
            .wait()
            .unwrap();
        let window = opened.read_rows(&index, 1, 90).unwrap();
        assert_eq!(window.len(), 90);
        for (row, (fname, map)) in window.iter().zip(oracle_rows.iter()) {
            for (col_ix, col_name) in oracle_union.iter().enumerate() {
                let expected = map.get(col_name).map(String::as_str).unwrap_or("");
                assert_eq!(
                    std::str::from_utf8(&row.fields[col_ix]).unwrap(),
                    expected,
                    "mismatch in {fname} col {col_name}"
                );
            }
            assert_eq!(
                std::str::from_utf8(row.fields.last().unwrap()).unwrap(),
                fname.as_str()
            );
        }
    }

    #[test]
    fn align_by_header_normalized_matching_reports_mappings() {
        let dir = tempfile::tempdir().unwrap();
        let paths = inputs(
            dir.path(),
            &[
                b"\xef\xbb\xbfID,Amount\n1,10\n",
                b"  amount ,id,Region\n20,2,West\n",
            ],
        );
        let checked = check_combine_files(
            paths,
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                header_match: HeaderMatchMode::Normalized,
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();

        assert_eq!(checked.drift.union_headers, vec!["ID", "Amount", "Region"]);
        assert_eq!(checked.drift.files_with_drift, 2);
        let second = &checked.drift.entries[1];
        assert!(second.reordered);
        assert_eq!(second.added_columns, vec!["Region"]);
        assert_eq!(
            second.normalized_mappings,
            vec![
                NormalizedHeaderMapping {
                    input_header: "  amount ".to_owned(),
                    mapped_to: "Amount".to_owned(),
                },
                NormalizedHeaderMapping {
                    input_header: "id".to_owned(),
                    mapped_to: "ID".to_owned(),
                },
            ]
        );

        let out = dir.path().join("norm.csv");
        checked
            .start_write(out.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(&out).unwrap(),
            b"\xef\xbb\xbfID,Amount,Region\n1,10,\n2,20,West\n"
        );
    }

    #[test]
    fn source_file_switches_to_relative_paths_on_basename_collision_and_rejects_header_collision() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("2025")).unwrap();
        fs::create_dir_all(dir.path().join("2026")).unwrap();
        let a = dir.path().join("2025/sales.csv");
        let b = dir.path().join("2026/sales.csv");
        fs::write(&a, b"id,total\n1,100\n").unwrap();
        fs::write(&b, b"id,total\n2,200\n").unwrap();

        let checked = check_combine_files(
            vec![a.clone(), b.clone()],
            CombineOptions {
                source_file_column: Some(SourceFileColumnOptions::default()),
                relative_root: Some(dir.path().to_path_buf()),
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
        assert!(checked.drift.source_file_uses_relative_paths);
        let out = dir.path().join("out.csv");
        checked
            .start_write(out.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(&out).unwrap(),
            b"id,total,_source_file\n1,100,2025/sales.csv\n2,200,2026/sales.csv\n"
        );

        // Header collision with `_source_file` must be explicitly rejected.
        let c = dir.path().join("2025/collide.csv");
        let d = dir.path().join("2026/collide.csv");
        fs::write(&c, b"id,_source_file\n1,old\n").unwrap();
        fs::write(&d, b"id,_source_file\n2,old2\n").unwrap();
        let err = check_combine_files(
            vec![c.clone(), d.clone()],
            CombineOptions {
                source_file_column: Some(SourceFileColumnOptions::default()),
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap_err()
        .to_string();
        assert!(err.contains("collides"), "{err}");

        // Explicit resolution via custom column name succeeds.
        let resolved = check_combine_files(
            vec![c, d],
            CombineOptions {
                source_file_column: Some(SourceFileColumnOptions {
                    column_name: "origin_path".to_owned(),
                }),
                relative_root: Some(dir.path().to_path_buf()),
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
        let out2 = dir.path().join("out2.csv");
        resolved
            .start_write(out2.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(&out2).unwrap(),
            b"id,_source_file,origin_path\n1,old,2025/collide.csv\n2,old2,2026/collide.csv\n"
        );
    }

    #[test]
    fn align_by_header_rejects_headerless_ragged_rows_and_duplicate_file_headers() {
        let dir = tempfile::tempdir().unwrap();
        let paths = inputs(dir.path(), &[b"a,b\n1,2\n", b"a,b\n3,4\n"]);
        // Headerless rejected in AlignByHeader
        assert!(
            check_combine_files(
                paths,
                CombineOptions {
                    has_header: false,
                    schema_mode: CombineSchemaMode::AlignByHeader,
                    ..CombineOptions::default()
                },
            )
            .is_err()
        );

        // Ragged row rejected naming the bad row
        let ragged = inputs(dir.path(), &[b"a,b\n1,2\n", b"b,c\n3,4\n5,6,7\n"]);
        let err = check_combine_files(
            ragged,
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap_err()
        .to_string();
        assert!(err.contains("record 3"), "{err}");
        assert!(err.contains("Expected 2 columns"), "{err}");

        // Duplicate header in one file rejected
        let dup_hdr = inputs(dir.path(), &[b"a,b\n1,2\n", b"a,A\n3,4\n"]);
        let err = check_combine_files(
            dup_hdr,
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                header_match: HeaderMatchMode::Normalized,
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap_err()
        .to_string();
        assert!(err.contains("Duplicate header"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_hardlink_duplicate_file_identity_in_check_combine_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.csv");
        let hard = dir.path().join("a_hardlink.csv");
        fs::write(&a, b"id\n1\n").unwrap();
        fs::hard_link(&a, &hard).unwrap();
        let err = check_combine_files(vec![a, hard], CombineOptions::default())
            .unwrap()
            .wait()
            .unwrap_err()
            .to_string();
        assert!(err.contains("duplicate file identity"), "{err}");
    }

    #[test]
    fn align_by_header_preserves_utf16le_encoding_and_exact_output_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let enc = Encoding::Utf16Le;
        let f1 = enc
            .encode(
                "\u{feff}id,name\n1,Alice\n".as_bytes(),
                DEFAULT_MAX_RECORD_BYTES,
            )
            .unwrap();
        let f2 = enc
            .encode(
                "\u{feff}name,id,city\nBob,2,NYC\n".as_bytes(),
                DEFAULT_MAX_RECORD_BYTES,
            )
            .unwrap();
        let p1 = dir.path().join("u1.csv");
        let p2 = dir.path().join("u2.csv");
        fs::write(&p1, f1.as_ref()).unwrap();
        fs::write(&p2, f2.as_ref()).unwrap();

        let checked = check_combine_files(
            vec![p1, p2],
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                source_file_column: Some(SourceFileColumnOptions::default()),
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
        assert_eq!(checked.encoding, Encoding::Utf16Le);
        let out = dir.path().join("u_out.csv");
        let summary = checked
            .clone()
            .start_write(out.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(summary.bytes_written, checked.output_bytes);
        let expected = enc
            .encode(
                "\u{feff}id,name,city,_source_file\n1,Alice,,u1.csv\n2,Bob,NYC,u2.csv\n".as_bytes(),
                DEFAULT_MAX_RECORD_BYTES,
            )
            .unwrap();
        assert_eq!(fs::read(&out).unwrap(), expected.as_ref());
    }

    #[test]
    fn normalized_unicode_case_folding_handles_final_sigma_across_union_dups_and_source_col() {
        let dir = tempfile::tempdir().unwrap();
        // 1. Union matching: Greek capital Sigma (Σ) and final sigma (ς) fold together to σ.
        let p1 = dir.path().join("f1.csv");
        let p2 = dir.path().join("f2.csv");
        fs::write(&p1, "id,Σ\n1,alpha\n").unwrap();
        fs::write(&p2, "id,ς\n2,beta\n").unwrap();
        let checked = check_combine_files(
            vec![p1.clone(), p2.clone()],
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                header_match: HeaderMatchMode::Normalized,
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
        assert_eq!(checked.drift.union_headers, vec!["id", "Σ"]);
        assert_eq!(checked.columns, 2);
        assert_eq!(checked.drift.entries.len(), 1);
        assert_eq!(checked.drift.entries[0].normalized_mappings.len(), 1);
        assert_eq!(
            checked.drift.entries[0].normalized_mappings[0].input_header,
            "ς"
        );
        assert_eq!(
            checked.drift.entries[0].normalized_mappings[0].mapped_to,
            "Σ"
        );

        // 2. Within-file duplicate check rejects Σ and ς in the same header under Normalized.
        let dup_file = dir.path().join("dup_sigma.csv");
        fs::write(&dup_file, "Σ,ς\n1,2\n").unwrap();
        let dup_err = check_combine_files(
            vec![dup_file, p1.clone()],
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                header_match: HeaderMatchMode::Normalized,
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap_err();
        assert!(
            dup_err.to_string().contains("Duplicate header"),
            "expected duplicate header error for Σ vs ς, got {dup_err}"
        );

        // 3. Source-file column collision check rejects ς when input header has Σ under Normalized.
        let src_err = check_combine_files(
            vec![p1, p2],
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                header_match: HeaderMatchMode::Normalized,
                source_file_column: Some(SourceFileColumnOptions {
                    column_name: "ς".to_owned(),
                }),
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap_err();
        assert!(
            src_err
                .to_string()
                .contains("collides with the source file column"),
            "expected source column collision for Σ vs ς, got {src_err}"
        );
    }

    #[test]
    fn drift_report_caps_retained_label_bytes_for_oversized_headers() {
        let dir = tempfile::tempdir().unwrap();
        let big_name = "h".repeat(8192);
        let p1 = dir.path().join("big.csv");
        let p2 = dir.path().join("small.csv");
        fs::write(&p1, format!("id,{big_name}\n1,val\n")).unwrap();
        fs::write(&p2, "id\n2\n").unwrap();

        let checked = check_combine_files(
            vec![p1, p2],
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
        // Display headers are truncated cleanly while the actual written output keeps the full header.
        assert!(checked.drift.union_headers[1].len() <= MAX_DRIFT_LABEL_BYTES + 4);
        assert!(checked.drift.entries[0].missing_columns[0].len() <= MAX_DRIFT_LABEL_BYTES + 4);

        let out = dir.path().join("out.csv");
        checked
            .start_write(out.clone())
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        let written = fs::read_to_string(&out).unwrap();
        assert!(written.starts_with(&format!("id,{big_name}\n")));
    }

    #[cfg(unix)]
    #[test]
    fn ambiguous_non_utf8_source_labels_only_rejected_when_source_column_enabled() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = PathBuf::from("/tmp/combine-non-utf8-labels");
        let raw_path = dir.join(OsStr::from_bytes(b"\xff.csv"));
        let literal_path = dir.join("%FF.csv");
        let paths = vec![raw_path, literal_path];

        // When source column is disabled, ambiguous display labels must not fail combination.
        let (labels, used_rel) = compute_source_labels(&paths, Some(&dir), false).unwrap();
        assert_eq!(labels, vec!["%FF.csv", "%FF.csv"]);
        assert!(used_rel);

        // When source column is enabled, ambiguous final labels are rejected explicitly.
        let err = compute_source_labels(&paths, Some(&dir), true).unwrap_err();
        assert!(
            err.to_string()
                .contains("is ambiguous across distinct input paths"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn source_column_collision_reports_originating_file_and_tracks_truncated_mappings() {
        let dir = tempfile::tempdir().unwrap();
        let p1 = dir.path().join("first.csv");
        let p2 = dir.path().join("second.csv");
        fs::write(&p1, "id,name\n1,Alice\n").unwrap();
        fs::write(&p2, "id,_source_file\n2,oops\n").unwrap();

        let err = check_combine_files(
            vec![p1.clone(), p2.clone()],
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                source_file_column: Some(SourceFileColumnOptions::default()),
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap_err();
        match err {
            QuarryError::CombineFile { path, .. } => {
                assert_eq!(path, p2.canonicalize().unwrap());
            }
            other => panic!("expected CombineFile error on second file, got {other:?}"),
        }

        // Verify truncated_normalized_mappings reports overflow beyond MAX_DRIFT_COLUMNS_PER_FILE.
        let count = MAX_DRIFT_COLUMNS_PER_FILE + 6;
        let h1: Vec<String> = (0..count).map(|i| format!("col_{i}")).collect();
        let h2: Vec<String> = (0..count).map(|i| format!("COL_{i}")).collect();
        let row: Vec<&str> = (0..count).map(|_| "1").collect();
        let m1 = dir.path().join("m1.csv");
        let m2 = dir.path().join("m2.csv");
        fs::write(&m1, format!("{}\n{}\n", h1.join(","), row.join(","))).unwrap();
        fs::write(&m2, format!("{}\n{}\n", h2.join(","), row.join(","))).unwrap();

        let plan = check_combine_files(
            vec![m1, m2],
            CombineOptions {
                schema_mode: CombineSchemaMode::AlignByHeader,
                header_match: HeaderMatchMode::Normalized,
                ..CombineOptions::default()
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
        assert_eq!(plan.drift.entries.len(), 1);
        assert_eq!(
            plan.drift.entries[0].normalized_mappings.len(),
            MAX_DRIFT_COLUMNS_PER_FILE
        );
        assert_eq!(plan.drift.entries[0].truncated_normalized_mappings, 6);
    }
}
