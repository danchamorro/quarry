//! CSV, TSV and compressed delimited text to JSON, using the desktop serializer.
mod stdio;

use super::{
    CliResult, CompressedArgs, Diagnostics, FormatArgs, interrupt, open_input,
    open_input_for_filter, parse_threads, value, wait_for_filter,
};
use quarry_core::format_profile::FormatProfile;
use quarry_core::json_export::{
    Control, Empty, Example, Format, KeyStyle, Kind, Mapping, Missing, Shape, Source,
    headers_for_session, resolve_column,
};
use quarry_core::{CaseSensitivity, IndexConfig};
use std::collections::HashSet;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const HELP: &str = r#"Convert a delimited file to UTF-8 JSON

  quarry convert FILE|- [--to json|ndjson] (--output FILE|- | --check | --preview N | --typescript | --schema)
  quarry convert FILE --profile PRESET.json --output FILE|-

  cat sales.csv | quarry convert - --infer-types --to ndjson --output -
  quarry convert sales.csv --to ndjson --type price=number --output -
  quarry convert sales.tsv --to json --pretty --rename City=user.city --nest . --output sales.json
  quarry convert orders.csv --example order.json --bind customer.name=Name --preview 3
  quarry convert orders.csv.gz --key id --split tags='|' --type details=json-raw --check --save-profile orders.json

Output
  --to json|ndjson|jsonl    Override the preset or destination format. Without a preset,
                            .jsonl and .ndjson select JSON Lines, otherwise JSON
  --output FILE|-           Create a new file atomically or stream to stdout
                            Use ./-name for a file starting with a dash (also with --save-profile)
  --check                   Validate all rows and report exact output bytes without writing
  --preview N               Print a complete sample of 1 to 100 rows, up to 256 KiB
  --typescript              Print TypeScript types for the mapping without checking rows
  --schema                  Print JSON Schema for the document, or each JSON Lines record
  --pretty | --indent N     Indent JSON by 2 or 0 to 8 spaces. JSON Lines is compact
  --shape objects|arrays|map  Default objects with headers, arrays without
  --key COL                 Index a single JSON object by unique, nonblank text IDs

Mapping
  --columns COL,COL,...     Select columns in output order. Use headers or one-based #N
                            # and #id are names. # followed by digits is always a position
                            With headers, a bare number is a name, never a position
  --example FILE            Match one JSON object to headers. Use keys and types only
  --bind PATH=COL           Bind a field from --example, e.g. customer.city=City
  --bind-path PATH COL      Same binding with separate arguments for paths containing =
                            Both forms require --example and can be repeated
                            Exact paths take priority over dotted shorthand
                            A parent binding embeds the entire JSON cell, including
                            extra keys. Child matches take priority over inferred JSON
  --rename COL=KEY          Set an output name. Repeat for more columns
  --keys original|camel|snake  Change key style after renaming
  --skip-unnamed            Exclude columns with missing or blank source headers
  --repair-keys             Give blank and duplicate headers deterministic names
  --nest SEPARATOR          Turn paths such as user.city into objects using .
  --type COL=TYPE           string (default), auto, integer, number, boolean, null,
                            json-raw (validated embedded JSON), or list
  --split COL=SEPARATOR     Emit an array of strings split on a literal separator
  --infer-types             Suggest fixed column types from up to 1,000 rows, then enforce them
  --auto-types              Detect booleans and numbers per value. Preserve leading zeros
  --safe-integers           Keep unsafe integers as strings in auto mode, reject in numeric modes
  --empty string|null|omit  Empty cells, default string
  --missing null|omit       Missing fields in short rows, default null
  --null-value TEXT         Repeat for exact null markers such as NULL or N/A
  --profile FILE            Use a local desktop or CLI preset with matching source headers
                            For a JSON preset and .jsonl or .ndjson output, specify --to
  --match-headers           Match a preset by unique names. New columns stay excluded
  --save-profile FILE       Save settings to a new file with --check or --preview

Input
  --format-profile NAME     Read with saved format settings. The options below take priority.
                            Unrelated to --profile, which holds JSON mapping rules
  --header auto|first-row|none  --header-offset N  --delimiter auto|tab|CHAR
  --encoding auto|utf8|utf16le|utf16be|windows1252|latin1
  --where EXPR [--ignore-case]   --offset N (rows to skip)  --limit N (after filtering)
  -- FILE                   End options before a filename starting with a dash
  -                         Read stdin through a private temporary file before conversion
  --max-input-bytes SIZE    Cap stdin before decompression, e.g. 1GiB
  --threads N   --temp-dir DIR   --max-decompressed-bytes SIZE   --require-checksum
  --progress                Write progress only to stderr. Ctrl-C cancels

Strings retain their original spelling. Null markers are case-sensitive.
--infer-types leaves ID-like names, mixed columns and unsafe integers as text.
Use --type COL=string to protect a specific column. --check verifies late rows.
Pipes can contain a partial stream after an error. Use --check first or a new output file."#;

#[derive(Default)]
struct Options {
    path: PathBuf,
    output: Option<PathBuf>,
    preview: Option<u64>,
    check: bool,
    typescript: bool,
    schema: bool,
    format: FormatArgs,
    compressed: CompressedArgs,
    where_expr: Option<String>,
    ignore_case: bool,
    offset: u64,
    limit: Option<u64>,
    threads: Option<usize>,
    progress: bool,
    max_input: Option<u64>,
    profile: Option<PathBuf>,
    match_headers: bool,
    save_profile: Option<PathBuf>,
    mapping: Rules,
}

#[derive(Default)]
struct Rules {
    format: Option<Format>,
    shape: Option<Shape>,
    indent: Option<u8>,
    key: Option<String>,
    columns: Option<Vec<String>>,
    example: Option<PathBuf>,
    bindings: Vec<(String, String)>,
    rename: Vec<(String, String)>,
    keys: Option<KeyStyle>,
    repair: bool,
    skip_unnamed: bool,
    nest: Option<String>,
    kinds: Vec<(String, Kind, Option<String>)>,
    auto: bool,
    infer: bool,
    safe: bool,
    empty: Option<Empty>,
    missing: Option<Missing>,
    nulls: Vec<String>,
}

fn pair(arg: &str, raw: &str) -> CliResult<(String, String)> {
    let (key, value) = raw
        .split_once('=')
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .ok_or_else(|| match arg {
            "--bind" => "use --bind PATH=COL or --bind-path PATH COL".to_owned(),
            _ => format!("{arg} expects COLUMN=VALUE"),
        })?;
    Ok((key.into(), value.into()))
}

fn destination(arg: &str, path: &str) -> CliResult<PathBuf> {
    if path.is_empty() {
        return Err(format!("{arg} requires a destination").into());
    }
    if path.starts_with('-') && !(arg == "--output" && path == "-") {
        return Err(
            format!("{arg} requires a destination. Use ./{path} for a file named {path}.").into(),
        );
    }
    Ok(path.into())
}

impl Options {
    fn parse(args: &[String]) -> CliResult<Option<Self>> {
        if args.is_empty() || args[0] == "help" {
            return Ok(None);
        }
        let mut options = Self::default();
        let mut seen = HashSet::new();
        let mut custom = false;
        let mut cursor = 0;
        let mut positional = false;
        while cursor < args.len() {
            let arg = args[cursor].as_str();
            if positional || !arg.starts_with('-') || arg == "-" {
                if !options.path.as_os_str().is_empty() {
                    return Err(format!("unexpected argument {arg:?}").into());
                }
                options.path = arg.into();
                cursor += 1;
                continue;
            }
            if !matches!(
                arg,
                "--type" | "--rename" | "--split" | "--null-value" | "--bind" | "--bind-path"
            ) && !seen.insert(arg)
            {
                return Err(format!("{arg} may only be specified once").into());
            }
            let mut next = || value(args, &mut cursor, arg);
            match arg {
                "--help" | "-h" => return Ok(None),
                "--" => positional = true,
                "--output" => options.output = Some(destination(arg, next()?)?),
                "--preview" => options.preview = Some(next()?.parse()?),
                "--check" => options.check = true,
                "--typescript" => options.typescript = true,
                "--schema" => options.schema = true,
                "--match-headers" => options.match_headers = true,
                "--profile" => options.profile = Some(next()?.into()),
                "--save-profile" => options.save_profile = Some(destination(arg, next()?)?),
                option if FormatArgs::accepts(option) => options.format.parse(args, &mut cursor)?,
                "--where" => options.where_expr = Some(next()?.into()),
                "--ignore-case" => options.ignore_case = true,
                "--offset" => options.offset = next()?.parse()?,
                "--limit" => options.limit = Some(next()?.parse()?),
                "--threads" => options.threads = Some(parse_threads(next()?)?),
                "--progress" => options.progress = true,
                "--max-input-bytes" => options.max_input = Some(super::parse_size(next()?)?),
                "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" => {
                    options.compressed.parse(args, &mut cursor)?
                }
                "--to" => {
                    let raw = next()?;
                    options.mapping.format = Some(if raw == "jsonl" {
                        Format::Ndjson
                    } else {
                        raw.parse()?
                    });
                }
                _ => {
                    custom = true;
                    let rules = &mut options.mapping;
                    match arg {
                        "--pretty" => rules.indent = Some(2),
                        "--indent" => rules.indent = Some(next()?.parse()?),
                        "--shape" => rules.shape = Some(next()?.parse()?),
                        "--key" => rules.key = Some(next()?.into()),
                        "--columns" => {
                            rules.columns = Some(next()?.split(',').map(str::to_owned).collect())
                        }
                        "--example" => rules.example = Some(next()?.into()),
                        "--bind" => rules.bindings.push(pair(arg, next()?)?),
                        "--bind-path" => {
                            let (path, column) = (next()?, next()?);
                            if path.is_empty() || column.is_empty() {
                                return Err("--bind-path expects PATH COL".into());
                            }
                            rules.bindings.push((path.into(), column.into()));
                        }
                        "--rename" => rules.rename.push(pair(arg, next()?)?),
                        "--keys" => rules.keys = Some(next()?.parse()?),
                        "--repair-keys" => rules.repair = true,
                        "--skip-unnamed" => rules.skip_unnamed = true,
                        "--nest" => rules.nest = Some(next()?.into()),
                        "--type" => {
                            let (col, kind) = pair(arg, next()?)?;
                            rules.kinds.push((col, kind.parse()?, None));
                        }
                        "--split" => {
                            let (col, separator) = pair(arg, next()?)?;
                            rules.kinds.push((col, Kind::List, Some(separator)));
                        }
                        "--infer-types" => rules.infer = true,
                        "--auto-types" => rules.auto = true,
                        "--safe-integers" => rules.safe = true,
                        "--empty" => rules.empty = Some(next()?.parse()?),
                        "--missing" => rules.missing = Some(next()?.parse()?),
                        "--null-value" => rules.nulls.push(next()?.into()),
                        _ => {
                            return Err(format!(
                                "unknown convert option {arg:?}. Run quarry convert --help"
                            )
                            .into());
                        }
                    }
                }
            }
            cursor += 1;
        }
        if options.max_input.is_some() && options.path != Path::new("-") {
            return Err("--max-input-bytes requires - as the input".into());
        }
        if options.path.as_os_str().is_empty() {
            return Err("convert requires an input file".into());
        }
        if usize::from(options.check)
            + usize::from(options.typescript)
            + usize::from(options.schema)
            + usize::from(options.preview.is_some())
            + usize::from(options.output.is_some())
            != 1
        {
            return Err(
                "choose exactly one of --output FILE, --output -, --check, --typescript, --schema or --preview N".into(),
            );
        }
        if matches!(options.preview, Some(0 | 101..)) {
            return Err("--preview needs 1 to 100 rows".into());
        }
        if options.match_headers && options.profile.is_none() {
            return Err("--match-headers requires --profile".into());
        }
        if options.profile.is_some() && custom {
            return Err(
                "a preset supplies all mapping rules. Only --to can override the output format"
                    .into(),
            );
        }
        if options.save_profile.is_some()
            && (options.output.is_some() || options.typescript || options.schema)
        {
            return Err("use --save-profile with --preview or --check".into());
        }
        if options.ignore_case && options.where_expr.is_none() {
            return Err("--ignore-case requires --where".into());
        }
        let rules = &options.mapping;
        if rules.example.is_some() {
            if rules.auto
                || rules.infer
                || rules.shape.is_some_and(|s| s != Shape::Objects)
                || rules.key.is_some()
                || rules.keys.is_some()
                || rules.nest.is_some()
                || rules.repair
                || !rules.rename.is_empty()
            {
                return Err("--example supplies object keys, nesting and types. Use --bind to match a column and --type or --split to adjust a type.".into());
            }
        } else if !rules.bindings.is_empty() {
            return Err("each --bind or --bind-path requires --example".into());
        }
        if options.mapping.auto && options.mapping.infer {
            return Err(
                "choose --infer-types for fixed columns or --auto-types for individual values"
                    .into(),
            );
        }
        if seen.contains("--pretty") && seen.contains("--indent") {
            return Err("choose --pretty or --indent".into());
        }
        if options.mapping.key.is_some() && options.mapping.shape.is_some_and(|s| s != Shape::Map) {
            return Err("--key requires --shape map".into());
        }
        Ok(Some(options))
    }

    fn mapping(
        &self,
        headers: &[Option<String>],
        source: &Source,
        control: &Control,
    ) -> CliResult<Mapping> {
        let rules = &self.mapping;
        let resolve = |col: &str| resolve_column(headers, col);
        let mut mapping = if let Some(path) = &self.profile {
            if self.match_headers {
                Mapping::load_profile_by_name(path, headers)?
            } else {
                Mapping::load_profile(path, headers)?
            }
        } else {
            let columns: Vec<usize> = if let Some(names) = &rules.columns {
                names
                    .iter()
                    .map(|col| resolve(col))
                    .collect::<Result<_, _>>()?
            } else {
                (0..headers.len()).collect()
            };
            let mut m = Mapping::new(headers, columns);
            if let Some(shape) = rules.shape {
                m.shape = shape;
            }
            if let Some(key) = &rules.key {
                m.shape = Shape::Map;
                m.key_column = Some(resolve(key)?);
            }
            if m.shape == Shape::Map && m.key_column.is_none() {
                return Err("provide --key COL for a keyed map".into());
            }
            if rules.example.is_none()
                && m.shape == Shape::Arrays
                && (rules.keys.is_some()
                    || rules.nest.is_some()
                    || rules.repair
                    || !rules.rename.is_empty())
            {
                return Err(
                    "array rows have no keys. Choose --shape objects for key mapping".into(),
                );
            }
            if rules.skip_unnamed {
                m.skip_unnamed(headers)?;
            }
            m.nest = rules.nest.clone();
            m.safe_integers = rules.safe;
            if let Some(style) = rules.keys {
                m.key_style = style;
            }
            if let Some(empty) = rules.empty {
                m.empty = empty;
            }
            if let Some(missing) = rules.missing {
                m.missing = missing;
            }
            m.null_values = rules.nulls.clone();
            if rules.auto {
                for field in &mut m.fields {
                    field.kind = Kind::Auto;
                }
            }
            if let Some(path) = &rules.example {
                let text = Example::read(path)?;
                let bindings = rules
                    .bindings
                    .iter()
                    .map(|(key, selector)| resolve(selector).map(|col| (key.as_str(), col)))
                    .collect::<Result<Vec<_>, _>>()?;
                let example =
                    source.match_example_with_bindings(&m, headers, &text, &bindings, control)?;
                m = example
                    .apply(&m, headers.len())
                    .map_err(|e| format!("{e} Check --bind PATH=COLUMN and --columns."))?;
            }
            let mut positions = vec![None; headers.len()];
            for (i, field) in m.fields.iter().enumerate() {
                if field.included {
                    positions[field.column] = Some(i);
                }
            }
            let index = |col: &str| -> Result<usize, String> {
                positions[resolve(col)?].ok_or_else(|| {
                    format!("Column {col:?} is absent from --columns or the example mapping")
                })
            };
            let mut used = HashSet::new();
            for (col, key) in &rules.rename {
                let i = index(col)?;
                if !used.insert(i) {
                    return Err(format!("duplicate rename for column {col:?}").into());
                }
                m.fields[i].key = key.clone();
            }
            if rules.repair {
                m.repair_keys();
            }
            used.clear();
            for (col, kind, separator) in &rules.kinds {
                let i = index(col)?;
                if !used.insert(i) {
                    return Err(format!("multiple types for column {col:?}").into());
                }
                m.fields[i].kind = *kind;
                if let Some(sep) = separator {
                    m.fields[i].separator = sep.clone();
                }
            }
            if let Some(indent) = rules.indent {
                m.indent = indent;
            }
            m
        };
        if let Some(format) = rules.format {
            mapping.format = format;
            if format == Format::Ndjson && self.profile.is_some() {
                mapping.indent = 0;
            }
        } else if self
            .output
            .as_deref()
            .and_then(Path::extension)
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("jsonl") || ext.eq_ignore_ascii_case("ndjson")
            })
        {
            if self.profile.is_some() && mapping.format != Format::Ndjson {
                return Err("The preset writes JSON but the destination names a JSON Lines file. Use --to ndjson for JSON Lines or --to json to keep the preset format.".into());
            }
            mapping.format = Format::Ndjson;
        }
        mapping.validate(headers.len())?;
        Ok(mapping)
    }
}

fn open(
    options: &Options,
    format: FormatProfile,
) -> CliResult<(Source, Vec<Option<String>>, super::CleanupReport)> {
    let (input, query) = if let Some(expr) = options.where_expr.as_deref() {
        let case = if options.ignore_case {
            CaseSensitivity::Insensitive
        } else {
            CaseSensitivity::Sensitive
        };
        let (input, query) = open_input_for_filter(
            &options.path,
            format.open_options(),
            format.encoding,
            &options.compressed,
            None,
            Some(expr),
            case,
        )?;
        (input, Some(query))
    } else {
        (
            open_input(
                &options.path,
                format.open_options(),
                format.encoding,
                &options.compressed,
            )?,
            None,
        )
    };
    let session = Arc::new(input.session);
    let index = if let Some(index) = input.index {
        index
    } else {
        let job = session.start_indexing_with_threads(IndexConfig::default(), options.threads)?;
        let mut last = Instant::now();
        loop {
            let progress = job.progress();
            if progress.done {
                break;
            }
            if interrupt::requested() {
                job.cancel();
            }
            if options.progress && last.elapsed() >= Duration::from_secs(1) {
                options.compressed.diagnostics.line(format!(
                    "Indexing {} of {} bytes",
                    progress.bytes_scanned, progress.file_size
                ));
                last = Instant::now();
            }
            thread::sleep(Duration::from_millis(2));
        }
        let index = job.wait()?;
        if interrupt::requested() {
            return Err("JSON conversion interrupted during indexing".into());
        }
        index
    };
    let width = index.maximum_width();
    let headers = headers_for_session(&session, width)?;
    let mut source = Source::new(session.clone(), Arc::new(index), width)?
        .with_scratch(options.compressed.temp_dir.clone())
        .with_threads(options.threads);
    if let Some(query) = query {
        let job =
            session.start_filter_with_edits_and_threads(query, Arc::default(), options.threads)?;
        let (filter, _, _) = wait_for_filter(job, None, Duration::from_millis(2))?;
        source = source.filtered(Arc::new(filter))?;
    }
    let start = options.offset.min(source.row_count());
    let available = source.row_count() - start;
    let count = options.limit.unwrap_or(available).min(available);
    Ok((source.range(start, count)?, headers, input._cleanup))
}

/// Bridge the CLI's async-signal-safe flag to the core's cancellable reader and
/// worker queue. The scoped receiver wakes immediately when the operation ends.
fn monitored<T>(
    total: u64,
    progress: Option<&Diagnostics>,
    f: impl FnOnce(&Control) -> CliResult<T>,
) -> CliResult<T> {
    let control = Control::default();
    let (send, recv) = mpsc::channel::<()>();
    thread::scope(|scope| {
        let monitor = control.clone();
        scope.spawn(move || {
            let mut last = Instant::now();
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                recv.recv_timeout(Duration::from_millis(20))
            {
                if interrupt::requested() {
                    monitor.cancel();
                    break;
                }
                if let Some(log) = progress
                    && last.elapsed() >= Duration::from_secs(1)
                {
                    let p = monitor.progress();
                    log.line(format!(
                        "Converting {} of {total} rows, {} bytes",
                        p.rows, p.bytes
                    ));
                    last = Instant::now();
                }
            }
        });
        // Own the sender inside the closure, including during unwinding.
        let _done = send;
        if interrupt::requested() {
            control.cancel();
        }
        f(&control)
    })
}

pub(super) fn run(args: Vec<String>, log: Diagnostics) -> CliResult<()> {
    let Some(mut options) = Options::parse(&args)? else {
        println!("{HELP}");
        return Ok(());
    };
    interrupt::install();
    options.compressed.diagnostics = log.clone();
    // A missing profile must fail before standard input is read.
    let format = options.format.resolve()?;
    if options.path != Path::new("-") {
        return from_path(options, format);
    }
    if options.progress {
        log.line("Reading standard input into private temporary storage…".into());
    }
    let dir = options
        .compressed
        .temp_dir
        .clone()
        .unwrap_or_else(quarry_core::default_temp_dir);
    let stream =
        quarry_core::json_export::StreamInput::capture(stdio::input()?, &dir, options.max_input)?;
    options.path = stream.path().to_owned();
    let result = from_path(options, format);
    if let Err(error) = stream.cleanup() {
        if result.is_ok() {
            return Err(error.into());
        }
        log.warning(format!("Temporary input cleanup failed: {error}"));
    }
    result
}

fn from_path(options: Options, format: FormatProfile) -> CliResult<()> {
    // Keep the tuple intact so its source drops before the cleanup reporter.
    // Separate local bindings would drop in reverse order and lose warnings.
    let input = open(&options, format)?;
    let (source, headers, _) = &input;
    let log = &options.compressed.diagnostics;
    let progress = options.progress.then_some(log);
    monitored(source.row_count(), progress, |control| {
        let mut mapping = options.mapping(headers, source, control)?;
        if options.mapping.infer {
            let explicit = options
                .mapping
                .kinds
                .iter()
                .map(|(name, _, _)| resolve_column(headers, name))
                .collect::<Result<HashSet<_>, _>>()?;
            let suggestions = source.suggest_types(&mapping, headers, control)?;
            suggestions.apply(&mut mapping, |column| !explicit.contains(&column));
            if options.progress {
                log.line(format!(
                    "Inferred types from {} rows. Explicit types take priority.",
                    suggestions.rows
                ));
            }
        }
        let report = if options.schema {
            stdio::emit(&mapping.json_schema(headers.len())?)?;
            None
        } else if options.typescript {
            stdio::emit(&mapping.typescript(headers.len())?)?;
            None
        } else if let Some(rows) = options.preview {
            let text = source.preview(&mapping, rows, control)?;
            stdio::emit(&text)?;
            None
        } else if let Some(path) = options.output.as_deref() {
            if path == Path::new("-") {
                let mut writer = BufWriter::with_capacity(stdio::BUFFER_BYTES, stdio::output()?);
                // write_to flushes on success. On failure, dropping a BufWriter
                // would retry a partial buffer and could block on a stalled reader
                // before reporting the error and removing the private input.
                let result = source.write_to(&mapping, &mut writer, control);
                drop(writer.into_parts());
                let report = result?;
                if options.progress {
                    log.line(format!(
                        "Wrote {} rows, {} bytes",
                        report.rows, report.bytes
                    ));
                }
                None
            } else {
                Some(source.export(&mapping, path, None, control)?)
            }
        } else {
            match source.review(&mapping, control)? {
                quarry_core::json_export::Review::Ready(report) => Some(report),
                quarry_core::json_export::Review::Invalid(problems) => {
                    return Err(problems.to_string().into());
                }
            }
        };
        if let Some(path) = options.save_profile.as_deref() {
            if interrupt::requested() {
                control.cancel();
            }
            mapping.save_profile_with_control(path, headers, control)?;
        }
        if let Some(report) = report {
            if options.check {
                stdio::emit(&format!(
                    "Valid {} · {} rows · {} bytes\n",
                    mapping.format.as_str(),
                    report.rows,
                    report.bytes
                ))?;
            } else {
                log.line(format!(
                    "Wrote {} rows, {} bytes",
                    report.rows, report.bytes
                ));
            }
        }
        Ok(())
    })
}
