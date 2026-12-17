//! Desktop-facing CSV-to-JSON scopes and cancellable work. The editor captures
//! one immutable document generation. A preview, check, copy and file write all
//! operate on that same generation and the same mapping.
use crate::{
    Document, DocumentId, DocumentLease, FdBudgetLedger, FdCategory, FdLease, MAX_COPY_BYTES,
};
use quarry_core::json_export::{
    Control, Example, Format, Mapping, Problems, ProfileMatch, Report, Review, Sample, Shape,
    Source, Staged, Suggestions,
};
use quarry_core::json_export::{Empty, KeyStyle, Kind, Missing};
use quarry_core::{BoundaryTrust, CaseSensitivity, MAX_TRANSFORMATION_COLUMNS};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

const LARGE_FILE: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    View,
    All,
    Selection,
}

#[derive(Clone)]
pub struct Projection {
    pub scope: Scope,
    pub label: &'static str,
    pub source: Source,
    pub columns: Vec<usize>,
    offset: u64,
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct Revision {
    instance: u64,
    source: u64,
    edits: u64,
    headers: u64,
    view: u64,
    filter: u64,
}

impl Revision {
    fn of(doc: &Document) -> Self {
        Self {
            instance: doc.instance_id,
            source: doc.source_generation,
            edits: doc.edit_revision,
            headers: doc.header_revision,
            view: doc.view_revision,
            filter: doc.filter_query_generation,
        }
    }
}

#[derive(Clone)]
pub struct PresetSource {
    pub path: PathBuf,
    pub match_headers: bool,
}

pub struct Input {
    id: DocumentId,
    revision: Revision,
    _lease: Arc<DocumentLease>,
    budget: FdBudgetLedger,
    pub path: PathBuf,
    pub scopes: Vec<Projection>,
    pub headers: Vec<Option<String>>,
    pub has_header: bool,
    pub filtered: bool,
    pub section: bool,
    pub edited: bool,
    pub hidden: usize,
    large: bool,
    custom_scratch: Option<PathBuf>,
    cli: Option<String>,
    filter_args: Option<String>,
}

impl Document {
    pub fn json_export_disabled_reason(&self) -> Option<&'static str> {
        if self.is_live_watching() {
            return Some("Stop Live Watch before exporting JSON.");
        }
        if self.source_changed || self.pending_verified_reopen.is_some() {
            return Some("Reload the changed file before exporting JSON.");
        }
        if self.is_section() && self.section_trust() != Some(BoundaryTrust::Verified) {
            return Some("Verify the section boundary before exporting JSON.");
        }
        if let Some(reason) = self.compressed_unavailable_reason() {
            return Some(reason);
        }
        if self.join_reserved() {
            return Some(crate::JOIN_INPUT_RESERVED);
        }
        if self.pending_materialization.is_some()
            || self.structural_job.is_some()
            || self.save_job.is_some()
            || self.export_job.is_some()
            || self.section_verify_job.is_some()
        {
            return Some("Wait for the current file operation.");
        }
        if self.header_edit.is_some() || self.cell_edit.is_some() {
            return Some("Finish editing the current cell.");
        }
        if self.job.is_some() || self.index.as_ref().is_none_or(|idx| !idx.is_complete()) {
            return Some("Finish indexing before exporting JSON.");
        }
        if self.filter_active()
            && (!self.is_filtered_export_ready()
                || self
                    .filter_index
                    .as_ref()
                    .is_none_or(|idx| !idx.is_complete())
                || self.filter_index_tag != Some(self.current_filter_tag()))
        {
            return Some("Finish or reapply the active filter before exporting JSON.");
        }
        if self.total_columns == 0 {
            return Some("Open a file with at least one column.");
        }
        if self.total_columns > MAX_TRANSFORMATION_COLUMNS {
            return Some("JSON export supports up to 65,536 source columns.");
        }
        None
    }

    pub fn json_input(
        &self,
        id: DocumentId,
        budget: FdBudgetLedger,
        scratch: Option<PathBuf>,
    ) -> Result<Arc<Input>, String> {
        if let Some(reason) = self.json_export_disabled_reason() {
            return Err(reason.into());
        }
        let index = self.index.as_ref().ok_or("No index available.")?;
        let width = self.total_columns.max(index.maximum_width());
        let original = self
            .original_session
            .as_ref()
            .map(|s| (s.path().to_owned(), s.source_guard()));
        let whole = Source::new(self.session.clone(), Arc::new(index.clone()), width)?
            .with_edits(self.cell_edits.clone())
            .with_scratch(scratch.clone())
            .with_original(original);
        let headers: Vec<_> = (0..width)
            .map(|column| self.raw_header_for_smart_copy(column))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        let mut view = whole.clone();
        let filtered = self.filter_active();
        if filtered {
            view = view.filtered(Arc::new(
                self.filter_index
                    .as_ref()
                    .ok_or("Missing filter results.")?
                    .clone(),
            ))?;
        }
        let visible = &self.columns.visible;
        let mut scopes = vec![];
        if !visible.is_empty() && (filtered || visible.iter().copied().ne(0..width)) {
            scopes.push(Projection {
                scope: Scope::View,
                source: view.clone(),
                columns: visible.clone(),
                offset: 0,
                label: if filtered {
                    "Filtered view"
                } else {
                    "Current view"
                },
            });
        }
        scopes.push(Projection {
            scope: Scope::All,
            source: whole,
            columns: (0..width).collect(),
            offset: 0,
            label: if self.is_section() {
                "Open section"
            } else {
                "Whole file"
            },
        });
        if let Ok(range) = self.resolve_smart_copy_range() {
            let offset = *range.normalized_rows().start();
            let columns = visible[range.normalized_cols()].to_vec();
            scopes.push(Projection {
                scope: Scope::Selection,
                source: view.range(offset, range.row_count())?,
                columns,
                offset,
                label: "Selection",
            });
        }
        // Without a filter the full scope is available by default. A filtered
        // document can never silently fall through to an unfiltered first scope.
        if filtered && scopes[0].scope != Scope::View {
            return Err("Show at least one column in the filtered view.".into());
        }
        let edited = self.is_dirty();
        let cli = (!edited && !self.is_section())
            .then(|| command_prefix(self))
            .flatten();
        let filter_args = self
            .active_filter_expression()
            .and_then(Result::ok)
            .map(|expr| {
                let case = if self
                    .filter_query
                    .as_ref()
                    .is_some_and(|q| q.case_sensitivity == CaseSensitivity::Insensitive)
                {
                    " --ignore-case"
                } else {
                    ""
                };
                format!(" --where {}{case}", shell_arg(&expr))
            });
        Ok(Arc::new(Input {
            id,
            revision: Revision::of(self),
            _lease: self.reserve_file_input()?,
            budget,
            path: self.logical_path.clone(),
            scopes,
            headers,
            has_header: self.session.dialect.has_header,
            filtered,
            section: self.is_section(),
            edited,
            hidden: width.saturating_sub(visible.len()),
            large: self.session.file_size >= LARGE_FILE,
            custom_scratch: scratch,
            cli,
            filter_args,
        }))
    }
}

fn shell_arg(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn command_prefix(doc: &Document) -> Option<String> {
    // The shell may run in a different directory. This also disambiguates
    // dash-prefixed names (including a literal "-") from options and stdin.
    let absolute = std::path::absolute(&doc.logical_path).ok()?;
    let path = absolute.to_str()?;
    let sep = doc.session.dialect.delimiter;
    if !sep.is_ascii() || sep == 0 {
        return None;
    }
    let delimiter = if sep == b'\t' {
        "tab".into()
    } else {
        shell_arg(&(sep as char).to_string())
    };
    let header = if doc.session.dialect.has_header {
        "first-row"
    } else {
        "none"
    };
    let offset = doc.session.header_offset_rows();
    let encoding = doc.session.encoding().to_string().replace(' ', "");
    if encoding.parse::<quarry_core::Encoding>() != Ok(doc.session.encoding()) {
        return None;
    }
    Some(format!(
        "quarry convert {} --header {header} --header-offset {offset} --delimiter {delimiter} --encoding {}",
        shell_arg(path),
        shell_arg(&encoding)
    ))
}

impl Input {
    pub fn current(&self, doc: &Document) -> bool {
        !doc.source_changed
            && doc.pending_verified_reopen.is_none()
            && self.revision == Revision::of(doc)
    }

    pub fn default_mapping(&self, scope: usize) -> Mapping {
        let mut mapping = Mapping::new(&self.headers, self.scopes[scope].columns.iter().copied());
        if self.large
            && self.scopes[scope].source.row_count() > quarry_core::json_export::MAX_PREVIEW_ROWS
        {
            mapping.format = Format::Ndjson;
        } else {
            mapping.indent = 2;
        }
        mapping
    }

    /// Do not allow a profile or map ID to pull a hidden column into a
    /// selection or view. The user can explicitly switch to the whole file.
    pub fn validate_scope(&self, scope: usize, mapping: &Mapping) -> Result<(), String> {
        let mut allowed = vec![false; self.headers.len()];
        for &i in &self.scopes.get(scope).ok_or("Unknown scope.")?.columns {
            allowed[i] = true;
        }
        let outside = |i: usize| !allowed.get(i).copied().unwrap_or(false);
        if mapping
            .fields
            .iter()
            .any(|f| f.included && outside(f.column))
            || (mapping.shape == Shape::Map && mapping.key_column.is_some_and(outside))
        {
            return Err("The preset needs columns outside this scope. Choose the whole file or show those columns.".into());
        }
        Ok(())
    }

    /// A preset made from a selection or CLI projection can list only some
    /// source columns. Present the rest of this view as unchecked choices.
    /// Required fields outside the scope must still fail before any preview.
    fn load_preset(&self, scope: usize, path: &Path) -> Result<ProfileMatch, String> {
        let mut profile = Mapping::review_profile(path, &self.headers)?;
        let mapping = &mut profile.mapping;
        self.validate_scope(scope, mapping)?;
        let columns = &self.scopes[scope].columns;
        let mut available = vec![false; self.headers.len()];
        for &i in columns {
            available[i] = true;
        }
        if mapping.key_column.is_some_and(|i| !available[i]) {
            // A saved, inactive choice in a non-keyed output shape.
            mapping.key_column = None;
        }
        mapping
            .fields
            .retain(|f| std::mem::take(&mut available[f.column]));
        let missing = columns.iter().copied().filter(|&i| available[i]);
        let mut extra = Mapping::new(&self.headers, missing).fields;
        for f in &mut extra {
            f.included = false;
        }
        mapping.fields.extend(extra);
        Ok(profile)
    }

    pub fn suggested_path(&self, format: Format, preset: bool) -> PathBuf {
        let input = crate::compressed::uncompressed_name(&self.path);
        let name = input.file_stem().unwrap_or_else(|| OsStr::new("rows"));
        let mut name = name.to_owned();
        name.push(if preset {
            ".quarry-json.json"
        } else if format == Format::Json {
            ".json"
        } else {
            ".ndjson"
        });
        self.path.with_file_name(name)
    }

    fn scoped_command(&self, scope: usize) -> Option<String> {
        let projection = self.scopes.get(scope)?;
        let mut cmd = self.cli.as_ref()?.clone();
        if self.filtered && projection.scope != Scope::All {
            cmd.push_str(self.filter_args.as_ref()?);
        }
        if projection.scope == Scope::Selection {
            cmd.push_str(&format!(
                " --offset {} --limit {}",
                projection.offset,
                projection.source.row_count()
            ));
        }
        Some(cmd)
    }

    /// Build only for scopes the CLI can reproduce from disk. Single-quote
    /// every user string and use stable physical positions for duplicate names.
    pub fn command(
        &self,
        scope: usize,
        mapping: &Mapping,
        preset: Option<&PresetSource>,
    ) -> Result<String, String> {
        let unavailable = if self.section {
            "This command would read the whole file. Export the open section here instead."
        } else if self.edited {
            "Save your edits before copying a command. You can still export them here."
        } else {
            "The CLI cannot reproduce this view or file format. Export from this window instead."
        };
        let mut cmd = self.scoped_command(scope).ok_or(unavailable)?;
        self.validate_scope(scope, mapping)?;
        mapping.validate(self.headers.len())?;
        if let Some(preset) = preset {
            write!(
                cmd,
                " --profile {}",
                shell_arg(
                    preset
                        .path
                        .to_str()
                        .ok_or("The preset path must be valid UTF-8.")?
                )
            )
            .unwrap();
            if preset.match_headers {
                cmd.push_str(" --match-headers");
            }
        } else {
            write!(
                cmd,
                " --to {} --shape {}",
                mapping.format.as_str(),
                mapping.shape.as_str()
            )
            .unwrap();
            if mapping.indent != 0 {
                write!(cmd, " --indent {}", mapping.indent).unwrap();
            }
            if mapping.shape == Shape::Map {
                write!(
                    cmd,
                    " --key '#{}'",
                    mapping.key_column.expect("validated map") + 1
                )
                .unwrap();
            }
            let included = || mapping.fields.iter().filter(|field| field.included);
            if included().map(|f| f.column).ne(0..self.headers.len()) {
                let columns = included()
                    .map(|f| format!("#{}", f.column + 1))
                    .collect::<Vec<_>>()
                    .join(",");
                write!(cmd, " --columns {}", shell_arg(&columns)).unwrap();
            }
            if mapping.shape != Shape::Arrays {
                if mapping.key_style != KeyStyle::Original {
                    write!(cmd, " --keys {}", mapping.key_style.as_str()).unwrap();
                }
                if let Some(sep) = &mapping.nest {
                    write!(cmd, " --nest {}", shell_arg(sep)).unwrap();
                }
            }
            if mapping.safe_integers {
                cmd.push_str(" --safe-integers");
            }
            if mapping.empty != Empty::String {
                write!(cmd, " --empty {}", mapping.empty.as_str()).unwrap();
            }
            if mapping.missing != Missing::Null {
                write!(cmd, " --missing {}", mapping.missing.as_str()).unwrap();
            }
            for marker in &mapping.null_values {
                write!(cmd, " --null-value {}", shell_arg(marker)).unwrap();
            }
            let auto = included().filter(|f| f.kind == Kind::Auto).count()
                > included().filter(|f| f.kind == Kind::Text).count();
            let default = if auto {
                cmd.push_str(" --auto-types");
                Kind::Auto
            } else {
                Kind::Text
            };
            for field in included() {
                let pair = |s: &str| shell_arg(&format!("#{}={s}", field.column + 1));
                if mapping.shape != Shape::Arrays
                    && self.headers[field.column].as_deref().unwrap_or("") != field.key
                {
                    write!(cmd, " --rename {}", pair(&field.key)).unwrap();
                }
                if field.kind == Kind::List {
                    write!(cmd, " --split {}", pair(&field.separator)).unwrap();
                } else if field.kind != default {
                    write!(cmd, " --type {}", pair(field.kind.as_str())).unwrap();
                }
                if cmd.len() > 64 * 1024 {
                    return Err("This command is long. Save a preset to shorten it.".into());
                }
            }
        }
        cmd.push_str(" --output -");
        if cmd.chars().any(char::is_control) {
            return Err("A command argument contains control characters. Use a preset and simple file paths.".into());
        }
        if cmd.len() > 64 * 1024 {
            return Err("This command is long. Save a preset to shorten it.".into());
        }
        Ok(cmd)
    }

    pub fn preview(
        &self,
        scope: usize,
        mapping: &Mapping,
        rows: u64,
        control: &Control,
    ) -> Result<Sample, String> {
        self.validate_scope(scope, mapping)?;
        let _fds = self
            .budget
            .try_reserve(FdCategory::BackgroundJob, 4)
            .map_err(|e| e.to_string())?;
        self.scopes[scope].source.sample(mapping, rows, control)
    }
}

pub enum ExampleSource {
    Clipboard(String),
    File(PathBuf),
}

pub enum Action {
    Check,
    Suggest,
    Match(ExampleSource),
    Write(PathBuf, Option<u64>),
    Copy,
    LoadPreset(PathBuf),
    SavePreset(PathBuf),
}

impl Action {
    pub fn output(&self) -> Option<&Path> {
        match self {
            Self::Write(path, _) | Self::SavePreset(path) => Some(path),
            _ => None,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Check => "Checking rows",
            Self::Suggest => "Sampling field types",
            Self::Match(_) => "Matching JSON fields",
            Self::Write(_, _) => "Writing JSON",
            Self::Copy => "Preparing clipboard",
            Self::LoadPreset(_) => "Reading preset",
            Self::SavePreset(_) => "Saving preset",
        }
    }
}

pub struct Request {
    pub input: Arc<Input>,
    pub scope: usize,
    pub mapping: Mapping,
    pub action: Action,
}

pub enum Done {
    Checked(Report),
    Suggested(Suggestions),
    Matched(Example),
    Invalid(Problems),
    Written(PathBuf, Report),
    Copied(String),
    Loaded(PathBuf, ProfileMatch),
    Saved(PathBuf),
}

enum Output {
    Staged(Box<Staged>),
    Done(Done),
}

struct Job {
    input: Arc<Input>,
    control: Control,
    _fds: FdLease,
    destination: Option<PathBuf>,
    label: &'static str,
    total: u64,
    cancellable: bool,
    worker: JoinHandle<Result<Output, String>>,
}

#[derive(Default)]
pub struct Workflow {
    job: Option<Job>,
    result: Option<Result<Done, String>>,
}

impl Workflow {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn document(&self) -> Option<DocumentId> {
        self.job.as_ref().map(|j| j.input.id)
    }
    pub fn reserved_output(&self) -> Option<&Path> {
        self.job.as_ref()?.destination.as_deref()
    }
    pub fn cancellable(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|j| j.cancellable && !j.control.is_cancelled())
    }
    pub fn progress(&self) -> Option<(&'static str, Report, u64)> {
        let job = self.job.as_ref()?;
        Some((
            if job.control.is_cancelled() {
                "Cancelling…"
            } else {
                job.label
            },
            job.control.progress(),
            job.total,
        ))
    }
    pub fn cancel(&self) {
        if let Some(job) = &self.job
            && job.cancellable
        {
            job.control.cancel();
        }
    }
    pub fn reset(&mut self) {
        self.cancel();
        self.result = None;
    }
    pub fn take_result(&mut self) -> Option<Result<Done, String>> {
        self.result.take()
    }

    pub fn start(
        &mut self,
        doc: &Document,
        id: DocumentId,
        request: Request,
    ) -> Result<(), String> {
        let Request {
            input,
            scope,
            mapping,
            action,
        } = request;
        if self.busy() {
            return Err("A JSON operation is already running.".into());
        }
        if input.id != id || !input.current(doc) {
            return Err("The document changed. Reopen Export to JSON.".into());
        }
        input.validate_scope(scope, &mapping)?;
        let control = Control::default();
        let worker_control = control.clone();
        let snapshot = input.clone();
        let label = action.label();
        let destination = action.output().map(Path::to_owned);
        let cancellable = !matches!(action, Action::LoadPreset(_) | Action::SavePreset(_));
        let fds = input
            .budget
            .try_reserve(
                FdCategory::BackgroundJob,
                if mapping.shape == Shape::Map && cancellable {
                    36
                } else {
                    10
                },
            )
            .map_err(|e| e.to_string())?;
        let total = input.scopes[scope].source.row_count();
        let worker = thread::Builder::new()
            .name("quarry-json".into())
            .spawn(move || {
                let control = &worker_control;
                let source = &snapshot.scopes[scope].source;
                if mapping.shape == Shape::Map
                    && matches!(action, Action::Check | Action::Copy | Action::Write(..))
                    && let Some(dir) = snapshot.custom_scratch.as_deref()
                {
                    quarry_core::validate_scratch_directory(dir).map_err(|e| e.to_string())?;
                }
                let done = match action {
                    Action::Match(example) => {
                        let text = match example {
                            ExampleSource::Clipboard(text) => text,
                            ExampleSource::File(path) => Example::read(&path)?,
                        };
                        Done::Matched(source.match_example(
                            &mapping,
                            &snapshot.headers,
                            &text,
                            control,
                        )?)
                    }
                    Action::Suggest => Done::Suggested(source.suggest_types(
                        &mapping,
                        &snapshot.headers,
                        control,
                    )?),
                    Action::Check => match source.review(&mapping, control)? {
                        Review::Ready(report) => Done::Checked(report),
                        Review::Invalid(problems) => Done::Invalid(problems),
                    },
                    Action::Write(path, bytes) => {
                        return Ok(Output::Staged(Box::new(
                            source.stage(&mapping, &path, bytes, control)?,
                        )));
                    }
                    Action::Copy => {
                        Done::Copied(source.clipboard(&mapping, MAX_COPY_BYTES, control)?)
                    }
                    Action::LoadPreset(path) => {
                        let proposal = snapshot.load_preset(scope, &path)?;
                        Done::Loaded(path, proposal)
                    }
                    Action::SavePreset(path) => {
                        mapping.save_profile(&path, &snapshot.headers)?;
                        Done::Saved(path)
                    }
                };
                Ok(Output::Done(done))
            })
            .map_err(|e| e.to_string())?;
        self.result = None;
        self.job = Some(Job {
            input,
            control,
            _fds: fds,
            destination,
            label,
            total,
            cancellable,
            worker,
        });
        Ok(())
    }

    /// Recheck the active document before approving a private staging file for
    /// publication. After approval the file worker fsyncs and rechecks guards.
    pub fn poll(&mut self, doc: Option<&Document>) {
        let Some(job) = self.job.as_ref() else { return };
        let current = doc.is_some_and(|doc| job.input.current(doc));
        if !current {
            self.cancel();
        }
        if !job.worker.is_finished() {
            return;
        }
        let mut job = self.job.take().expect("finished job");
        let result = job
            .worker
            .join()
            .unwrap_or_else(|_| Err("JSON operation stopped unexpectedly.".into()));
        if !current && job.cancellable {
            self.result = Some(Err("Document changed. Reopen Export to JSON.".into()));
            return;
        }
        if job.control.is_cancelled() && job.cancellable {
            self.result = Some(Err("JSON operation cancelled.".into()));
            return;
        }
        self.result = Some(match result {
            Ok(Output::Done(done)) => Ok(done),
            Err(message) => Err(message),
            Ok(Output::Staged(staged)) => {
                let path = job.destination.clone().expect("output path");
                match thread::Builder::new()
                    .name("quarry-json-publish".into())
                    .spawn(move || {
                        let report = staged.publish()?;
                        Ok(Output::Done(Done::Written(path, report)))
                    }) {
                    Ok(worker) => {
                        job.label = "Finishing export";
                        job.cancellable = false;
                        job.worker = worker;
                        self.job = Some(job);
                        return;
                    }
                    Err(error) => Err(error.to_string()),
                }
            }
        });
    }
}

impl Drop for Workflow {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.control.cancel();
            let _ = job.worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DisplayCellCoord;
    use quarry_core::{FilterOperator, FilterQuery, HeaderMode, OpenOptions, Session};
    use std::fs;
    use std::time::{Duration, Instant};

    fn document() -> (tempfile::TempDir, Document) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("it's orders.csv");
        fs::write(
            &path,
            b"ID,name,paid\n007,Al,true\n008,Bee,false\n009,Cee,true\n",
        )
        .unwrap();
        let session = Session::open(
            &path,
            OpenOptions {
                header_mode: HeaderMode::FirstRow,
                ..Default::default()
            },
        )
        .unwrap();
        let mut d = Document::from_session(session, &path);
        assert!(d.json_export_disabled_reason().is_some());
        d.index_cache_enabled = false;
        d.start_indexing().unwrap();
        let start = Instant::now();
        while d.job.is_some() {
            d.poll().unwrap();
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
        (dir, d)
    }

    fn capture(d: &Document) -> Arc<Input> {
        d.json_input(DocumentId::new(7), FdBudgetLedger::default(), None)
            .unwrap()
    }

    fn start(w: &mut Workflow, doc: &Document, input: &Arc<Input>, action: Action) {
        w.start(
            doc,
            input.id,
            Request {
                input: input.clone(),
                scope: 0,
                mapping: input.default_mapping(0),
                action,
            },
        )
        .unwrap();
    }

    fn finish(w: &mut Workflow, doc: &Document) -> Result<Done, String> {
        let start = Instant::now();
        while w.busy() {
            w.poll(Some(doc));
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
        assert!(w.reserved_output().is_none());
        w.take_result().unwrap()
    }

    #[test]
    fn suggested_filenames_replace_csv_and_compression_suffixes() {
        let (_dir, doc) = document();
        let mut input = Arc::try_unwrap(capture(&doc)).ok().unwrap();
        for name in [
            "orders.csv.gz",
            "orders.tsv.zst",
            "orders.csv",
            "orders.csv.zstd.gz",
        ] {
            input.path = name.into();
            assert_eq!(
                input.suggested_path(Format::Json, false),
                Path::new("orders.json")
            );
            assert_eq!(
                input.suggested_path(Format::Ndjson, true),
                Path::new("orders.quarry-json.json")
            );
        }
    }

    #[test]
    fn filtered_projection_preserves_selection_and_edits_and_excludes_hidden_fields() {
        let (_dir, mut doc) = document();
        doc.begin_cell_edit(3, 1, b"Cee".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "Unsaved".into();
        doc.commit_cell_edit();
        doc.start_filter(FilterQuery::single(
            2,
            FilterOperator::Equals,
            b"true".to_vec(),
        ))
        .unwrap();
        let start = Instant::now();
        while doc.filter_job.is_some() || doc.filter_rows_loading() {
            doc.poll_filter().unwrap();
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
        doc.columns.visible = vec![1, 0];
        doc.bump_view_revision();
        doc.set_cell_range(DisplayCellCoord::new(1, 0), DisplayCellCoord::new(1, 1))
            .unwrap();
        let input = capture(&doc);
        assert!(doc.join_reserved());
        assert_eq!(
            input
                .scopes
                .iter()
                .map(|s| s.source.row_count())
                .collect::<Vec<_>>(),
            vec![2, 3, 1]
        );
        assert!(input.validate_scope(0, &input.default_mapping(1)).is_err());
        let mut mapping = input.default_mapping(2);
        mapping.indent = 0;
        assert_eq!(
            input
                .preview(2, &mapping, 5, &Control::default())
                .unwrap()
                .text
                .trim(),
            r#"[{"name":"Unsaved","ID":"009"}]"#
        );
        assert!(
            input
                .command(
                    2,
                    &mapping,
                    Some(&PresetSource {
                        path: "test.json".into(),
                        match_headers: false
                    })
                )
                .is_err()
        );
        drop(input);
        assert!(!doc.join_reserved());
    }

    #[test]
    fn command_explains_why_a_section_or_view_cannot_be_replayed() {
        let (_dir, doc) = document();
        let mut snapshot = capture(&doc);
        let input = Arc::get_mut(&mut snapshot).unwrap();
        let m = input.default_mapping(0);
        input.cli = None;
        input.section = true;
        let problem = input.command(0, &m, None).unwrap_err();
        assert!(
            problem.contains("section") && !problem.contains("Save"),
            "{problem}"
        );
        input.section = false;
        input.edited = true;
        assert!(input.command(0, &m, None).unwrap_err().contains("Save"));
        input.edited = false;
        assert!(!input.command(0, &m, None).unwrap_err().contains("Save"));
    }

    #[test]
    fn command_disambiguates_relative_file_names_from_options_and_stdin() {
        let (_dir, mut doc) = document();
        for name in ["-orders.csv", "-", "--help", "it's orders.csv"] {
            doc.logical_path = name.into();
            let absolute = std::env::current_dir().unwrap().join(name);
            let prefix = command_prefix(&doc).unwrap();
            assert!(
                prefix.starts_with(&format!(
                    "quarry convert {} ",
                    shell_arg(absolute.to_str().unwrap())
                )),
                "{prefix}"
            );
        }
    }

    #[test]
    fn command_encodes_current_mapping_and_refuses_terminal_control_characters() {
        use quarry_core::json_export::Kind;
        let (_dir, doc) = document();
        let input = capture(&doc);
        let mut m = input.default_mapping(0);
        m.fields.swap(0, 2);
        m.fields[0].kind = Kind::Boolean;
        m.fields[1].included = false;
        m.fields[2].key = "buyer.id's $(echo value)".into();
        m.nest = Some(".".into());
        m.null_values = vec!["NULL".into()];
        let cmd = input.command(0, &m, None).unwrap();
        assert!(cmd.ends_with(" --to json --shape objects --indent 2 --columns '#3,#1' --nest '.' --null-value 'NULL' --type '#3=boolean' --rename '#1=buyer.id'\\''s $(echo value)' --output -"),"{cmd}");
        m.fields[2].key = "name\nexit".into();
        assert!(input.command(0, &m, None).is_err());
    }

    #[test]
    fn stale_revision_and_cancel_remove_staging_without_publishing() {
        let (dir, mut doc) = document();
        let input = capture(&doc);
        let mut w = Workflow::default();
        let dest = dir.path().join("out.json");
        start(&mut w, &doc, &input, Action::Write(dest.clone(), None));
        assert_eq!(w.reserved_output(), Some(dest.as_path()));
        w.cancel();
        assert!(finish(&mut w, &doc).is_err());
        assert!(!dest.exists());
        start(&mut w, &doc, &input, Action::Write(dest.clone(), None));
        doc.bump_view_revision();
        assert!(finish(&mut w, &doc).is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn loaded_field_list_contains_only_in_scope_columns_and_retains_unmapped_choices() {
        let (dir, mut doc) = document();
        doc.columns.visible = vec![0, 1];
        doc.bump_view_revision();
        let input = capture(&doc);
        let mut mapping = Mapping::new(&input.headers, [1, 2]);
        mapping.fields[0].key = "buyer".into();
        mapping.fields[1].included = false;
        let path = dir.path().join("one-field.json");
        mapping.save_profile(&path, &input.headers).unwrap();
        let mut w = Workflow::default();
        start(&mut w, &doc, &input, Action::LoadPreset(path));
        let Done::Loaded(_, mut profile) = finish(&mut w, &doc).unwrap() else {
            panic!()
        };
        let m = &mut profile.mapping;
        assert_eq!(
            m.fields
                .iter()
                .map(|f| (f.column, f.key.as_str(), f.included))
                .collect::<Vec<_>>(),
            [(1, "buyer", true), (0, "ID", false)]
        );
        for field in &mut m.fields {
            field.included = true;
        }
        let text = input.preview(0, m, 1, &Control::default()).unwrap().text;
        assert_eq!(text, "[{\"buyer\":\"Al\",\"ID\":\"007\"}]\n");
    }

    #[test]
    fn reordered_presets_cannot_reveal_hidden_fields_or_an_excluded_key() {
        let (dir, mut doc) = document();
        doc.columns.visible = vec![0, 1];
        doc.bump_view_revision();
        let input = capture(&doc);
        let previous = ["paid", "ID", "name"].map(|s| Some(s.to_owned()));
        for as_key in [false, true] {
            let mut mapping = Mapping::new(&previous, 0..3);
            if as_key {
                mapping.shape = Shape::Map;
                mapping.key_column = Some(0);
                mapping.fields[0].included = false;
            }
            let path = dir.path().join(format!("preset-{as_key}.json"));
            mapping.save_profile(&path, &previous).unwrap();
            let mut w = Workflow::default();
            start(&mut w, &doc, &input, Action::LoadPreset(path));
            assert!(
                matches!(finish(&mut w,&doc), Err(message) if message.contains("outside this scope"))
            );
        }
    }

    #[test]
    fn checked_bytes_match_copy_and_file_and_cli_uses_quoted_preset_path() {
        let (dir, doc) = document();
        let input = capture(&doc);
        let command = input
            .command(
                0,
                &input.default_mapping(0),
                Some(&PresetSource {
                    path: "/tmp/my 'preset'.json".into(),
                    match_headers: false,
                }),
            )
            .unwrap();
        assert!(command.contains("it'\\''s orders.csv'"));
        assert!(command.ends_with("--profile '/tmp/my '\\''preset'\\''.json' --output -"));
        let mut w = Workflow::default();
        start(&mut w, &doc, &input, Action::Check);
        let Done::Checked(report) = finish(&mut w, &doc).unwrap() else {
            panic!()
        };
        start(&mut w, &doc, &input, Action::Copy);
        let Done::Copied(text) = finish(&mut w, &doc).unwrap() else {
            panic!()
        };
        assert_eq!(text.len() as u64, report.bytes);
        let path = input.suggested_path(Format::Json, false);
        assert_eq!(path, dir.path().join("it's orders.json"));
        start(
            &mut w,
            &doc,
            &input,
            Action::Write(path.clone(), Some(report.bytes)),
        );
        let Done::Written(saved, actual) = finish(&mut w, &doc).unwrap() else {
            panic!()
        };
        assert_eq!(actual, report);
        assert_eq!(saved, path);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        let preset = input.suggested_path(Format::Json, true);
        start(&mut w, &doc, &input, Action::SavePreset(preset.clone()));
        assert!(matches!(finish(&mut w, &doc), Ok(Done::Saved(_))));
        start(&mut w, &doc, &input, Action::LoadPreset(preset));
        let Done::Loaded(_, m) = finish(&mut w, &doc).unwrap() else {
            panic!()
        };
        assert!(m.changes.is_empty());
        assert_eq!(m.mapping, input.default_mapping(0));
    }
}
