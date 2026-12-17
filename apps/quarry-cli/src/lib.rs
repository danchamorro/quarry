use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use quarry_core::{
    CaseSensitivity, ChecksumCoverage, ColumnTransformation, CompletedIndex, CompressedBootstrap,
    CompressedDecompressJob, CompressedOpenConfig, CompressedOpenOutcome, CompressedProgress,
    CompressedRawDecompressJob, CompressionFormat, DateFormatSuggestionConfig, DateTimeFormat,
    DecompressedCopy, Dialect, DuplicateJob, DuplicateOutcome, DuplicateSpec, DuplicateTarget,
    Encoding, FilterExportJob, FilterExportOutcome, FilterExportProgress, FilterIndex, FilterJob,
    FilterMatch, FilterOperator, FilterPredicate, FilterProgress, FilterQuery, HeaderMode,
    IndexCacheConfig, IndexConfig, IndexJob, IndexProgress, LiteralReplacement,
    MAX_TRANSFORMATION_COLUMNS, OpenOptions, ReplaceAllJob, ReplaceAllOutcome, SaveAsJob,
    SaveAsOutcome, SaveAsProgress, SearchJob, SearchMode, SearchOutcome, SearchPosition,
    SearchProgress, SearchTelemetry, Session, SortDirection, SortJob, SortMode, SortOutcome,
    SortPlan, SortProgress, SortSpec, SplitAnalysisJob, SplitAnalysisOutcome,
    SplitAnalysisProgress, StructuralIndex, WorkingCopyCleanup, check_storage, clear_index_cache,
    detect_compression, estimate_edited_output_bytes, estimate_sort_plan_temporary_bytes,
    inspect_storage, is_compressed_destination, parse_filter_expr, print_filter_expr,
    validate_regex,
};

mod convert;
mod diagnostics;

use diagnostics::Diagnostics;
pub use diagnostics::report_error;

type CliResult<T> = Result<T, Box<dyn Error>>;
type SearchRun = (
    SearchOutcome,
    SearchProgress,
    SearchTelemetry,
    Option<(u64, Duration)>,
);
type FilterRun = (FilterIndex, FilterProgress, Option<(u64, Duration)>);
type FilterExportRun = (
    FilterExportOutcome,
    FilterExportProgress,
    Option<(u64, Duration)>,
);
type SaveAsRun = (SaveAsOutcome, SaveAsProgress, Option<(u64, Duration)>);
type ReplaceAllRun = (ReplaceAllOutcome, SaveAsProgress, Option<(u64, Duration)>);
type SortRun = (SortOutcome, SortProgress, Option<u64>);

const MAX_LIVE_BENCHMARK_MILLIS: u128 = 60_000;
const FILTER_SAMPLE_ROWS: usize = 100;
const RAW_HEADER_COMPARE_BUFFER_BYTES: usize = 64 * 1024;

/// Dispatches a CLI command while preserving typed core failures for diagnostics.
pub fn run(args: impl IntoIterator<Item = String>) -> CliResult<()> {
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("open") => open_command(args.collect()),
        Some("inspect") => inspect_command(args.collect()),
        Some("viewport") => viewport_command(args.collect()),
        Some("search") => search_command(args.collect()),
        Some("filter") => filter_command(args.collect()),
        Some("export") => export_command(args.collect()),
        Some("edit-save-as") => edit_save_as_command(args.collect()),
        Some("convert") => Diagnostics::buffered(|log| convert::run(args.collect(), log)),
        Some("convert-utf8") => save_copy_command(args.collect(), true),
        Some("replace-all-save-as") => replace_all_save_as_command(args.collect()),
        Some("transform-save-as") => transform_save_as_command(args.collect()),
        Some("sort-save-as") => sort_save_as_command(args.collect()),
        Some("suggest-date-format") => suggest_date_format_command(args.collect()),
        Some("duplicates") => duplicates_command(args.collect()),
        Some("combine") => combine_command(args.collect()),
        Some("clear-index-cache") => clear_index_cache_command(args.collect()),
        Some("generate") => generate_command(args.collect()),
        Some("version" | "--version" | "-V") => {
            println!("quarry {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("help" | "--help" | "-h") | None => {
            print_help();
            Ok(())
        }
        Some(command) => Err(format!("unknown command {command:?}; run quarry help").into()),
    }
}

/// Inspects one file and optionally publishes a validated, explicitly selected recovery copy.
fn inspect_command(args: Vec<String>) -> CliResult<()> {
    use quarry_core::{
        InspectionEdits, InspectionJob, InspectionOptions, InspectionStatus, RecoveryJob,
    };
    let mut options = InspectionOptions::default();
    let mut path = None;
    let mut details = false;
    let mut omitted = BTreeSet::new();
    let mut output = None;
    let mut cancel_after = None;
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;
    while cursor < args.len() {
        let arg = &args[cursor];
        match arg.as_str() {
            "--details" => details = true,
            "--require-checksum" => compressed.require_checksum = true,
            "--delimiter"
            | "--header"
            | "--encoding"
            | "--omit-findings"
            | "--output"
            | "--temp-dir"
            | "--max-decompressed-bytes"
            | "--cancel-after-bytes" => {
                cursor += 1;
                let value = args.get(cursor).ok_or("missing option value")?;
                match arg.as_str() {
                    "--delimiter" => options.delimiter = Some(parse_delimiter(value)?),
                    "--header" => options.header_mode = parse_header_mode(value)?,
                    "--encoding" => options.encoding = parse_encoding(value)?,
                    "--output" => output = Some(PathBuf::from(value)),
                    "--omit-findings" => {
                        for item in value.split(',') {
                            let n: usize = item.parse()?;
                            if n == 0 {
                                return Err("finding numbers start at 1".into());
                            }
                            omitted.insert(n - 1);
                        }
                    }
                    "--cancel-after-bytes" => cancel_after = Some(value.parse::<u64>()?),
                    "--temp-dir" => compressed.temp_dir = Some(PathBuf::from(value)),
                    "--max-decompressed-bytes" => {
                        compressed.max_decompressed_bytes = Some(parse_size(value)?)
                    }
                    _ => unreachable!(),
                }
            }
            value if !value.starts_with('-') && path.is_none() => path = Some(PathBuf::from(value)),
            _ => return Err(format!("unexpected inspection argument {arg:?}").into()),
        }
        cursor += 1;
    }
    if output.is_some() == omitted.is_empty() {
        return Err("recovery needs both --omit-findings and --output".into());
    }
    let path = path.ok_or("inspect requires a file")?;
    if let Some(output) = &output {
        reject_compressed_output(output)?;
    }
    // A compressed source is inspected through a verified private copy that is not
    // parsed while it is made, so malformed text inside valid gzip is still diagnosed.
    let compressed_input = match detect_compression(&path)? {
        Some(_) => Some(decompress_for_inspection(&path, &compressed)?),
        None => None,
    };
    let scan_path = compressed_input
        .as_ref()
        .map_or(path.as_path(), |input| input.copy.path());
    let job = InspectionJob::start(scan_path, options, InspectionEdits::default())?;
    loop {
        let p = job.progress();
        if cancel_after.is_some_and(|n| p.bytes_scanned >= n) || interrupt::requested() {
            job.cancel();
        }
        if p.done {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let report = job.wait()?;
    interrupt::check()?;
    println!(
        "File: {}\nEncoding: {}\nDelimiter: {:?}\nHeader: {}\nInspection: {:?}\nCoverage: {} of {} source bytes\nRecords: {}\nFindings: {} ({} shown)",
        path.display(),
        report.encoding,
        report.delimiter as char,
        if report.header_certain {
            report.has_header.to_string()
        } else {
            "not determined".into()
        },
        report.status,
        report.bytes_scanned,
        report.total_bytes,
        report.records,
        report.total_findings,
        report.findings.len()
    );
    if let Some(input) = &compressed_input {
        input.print_summary();
    }
    for (i, d) in report.findings.iter().enumerate() {
        println!("\nFinding {}\n{}", i + 1, d.details());
        if details {
            let p = report.preview(i)?;
            println!("Source preview [{}..{}):\n{}", p.start, p.end, p.text);
        }
    }
    if let Some(output) = output {
        // A copy recovered from a compressed input is published only while that
        // input is unchanged.
        let job = match &compressed_input {
            Some(input) => RecoveryJob::start_with_source_guard(
                &report,
                &omitted,
                &output,
                input.copy.source_guard(),
            )?,
            None => RecoveryJob::start(&report, &omitted, &output)?,
        };
        while !job.progress().done {
            if interrupt::requested() {
                job.cancel();
            }
            thread::sleep(Duration::from_millis(1));
        }
        match job.wait()? {
            Some(s) => println!(
                "Recovery copy: {}\nRemoved records: {}\nRetained records: {}",
                s.destination.display(),
                s.removed_records,
                s.retained_records
            ),
            None => {
                interrupt::check()?;
                return Err("recovery cancelled; no output published".into());
            }
        }
        return Ok(());
    }
    if report.status != InspectionStatus::Complete {
        return Err("inspection did not complete; coverage is partial".into());
    }
    if report.blocking_findings > 0 {
        return Err("inspection found blocking data problems; source unchanged".into());
    }
    Ok(())
}

/// Prints supported commands and their options on separate usage lines.
fn print_help() {
    println!(
        "Quarry\n\n\
         Usage:\n  \
           quarry inspect <FILE> [--delimiter ,] [--header auto|first-row|none] [--details] \
         [--omit-findings 1,2 --output FILE] [--cancel-after-bytes N] \
         [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry open <FILE> [--rows 100] [--delimiter ,] [--jump ROW] \
         [--jump-count 5] [--cache-state unknown|cold|warm] [--metrics-only] [--no-wait] \
         [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry viewport <FILE> [--iterations 500] [--rows 100] \
         [--seed 1] [--cache-state unknown|cold|warm] [--live] \
         [--interval-ms 16] [--chunk-bytes 1048576] \
         [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry search <FILE> --query PATTERN [--regex] [--ignore-case] [--start-row 1] \
         [--start-column 1] [--cancel-after-bytes N] \
         [--cache-state unknown|warm] [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry filter <FILE> (--where EXPR | --column N --operator contains|equals|not-equals|regex|gt|gte|lt|lte|between \
         --value VALUE [--upper-bound VALUE] [--and N OPERATOR VALUE [UPPER]]...) \
         [--ignore-case] [--delimiter ,] [--header auto|first-row|none] [--cancel-after-bytes N] \
         [--cache-state unknown|cold|warm] [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry export <FILE> --output FILE (--where EXPR | --column N \
         --operator contains|equals|not-equals|regex|gt|gte|lt|lte|between --value VALUE \
         [--upper-bound VALUE] [--and N OPERATOR VALUE [UPPER]]...) \
         [--ignore-case] [--delimiter ,] [--header auto|first-row|none] [--cancel-after-bytes N] \
         [--cache-state unknown|cold|warm] [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry edit-save-as <FILE> --output FILE \
         --edit DATA_ROW COLUMN VALUE [--edit DATA_ROW COLUMN VALUE]... \
         [--cancel-after-bytes N] [--cache-state unknown|cold|warm]\n  \
           quarry replace-all-save-as <FILE> --output FILE --query LITERAL \
         --replacement LITERAL [--cancel-after-bytes N] \
         [--cache-state unknown|cold|warm]\n  \
           quarry transform-save-as <FILE> --output FILE \
         (--split COLUMN SEPARATOR OUTPUT_COUNT | --split-auto COLUMN SEPARATOR | \
         --join COLUMNS SEPARATOR) \
         [--output-header NAME]... [--cancel-after-bytes N] \
         [--cache-state unknown|cold|warm]\n  \
           quarry sort-save-as <SOURCE> <DESTINATION> (--column N --order asc|desc | --mode shuffle|reverse) \
         [--mode text|natural|number|date|characters|words|shuffle|reverse] \
         [--ignore-case] [--date-format ymd|mdy|dmy|datetime|rfc3339] \
         [--seed N] [--delimiter ,] [--header auto|first-row|none] \
         [--temp-dir DIRECTORY] [--threads N] [--memory-budget SIZE] \
         [--cancel-after-bytes N] [--cache-state unknown|cold|warm]\n  \
           quarry suggest-date-format <FILE> --column N [--max-rows N] [--max-bytes N] \
         [--delimiter ,] [--header auto|first-row|none] \
         [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry duplicates <FILE> (--columns 1,2 | --all-fields) [--match-case] [--output FILE] \
         [--temp-dir DIRECTORY] [--threads N] [--memory-budget SIZE] \
         [--delimiter ,] [--header auto|first-row|none] \
         [--cancel-after-bytes N] [--cache-state unknown|cold|warm]\n  \
           quarry combine (<FILE>... | --folder DIRECTORY [--glob '*.csv'] [--max-depth 0]) \
         [--output FILE] [--mode strict|align-by-header] [--header-match exact|normalized] \
         [--header first-row|none] [--source-file-column] [--source-file-column-name NAME] \
         [--sort-natural] [--delimiter ,] \
         [--encoding auto|utf8|utf16le|utf16be|windows1252|latin1]\n  \
           quarry convert <FILE>|- [--to json|ndjson] [--profile PRESET | --example FILE] \
         (--output FILE|- | --check | --preview N | --typescript | --schema) [--help]\n  \
           quarry convert-utf8 <FILE> --output FILE [--edit DATA_ROW COLUMN VALUE]... \
         [--temp-dir DIRECTORY] [--max-decompressed-bytes N] [--require-checksum]\n  \
           quarry clear-index-cache [--index-cache-dir DIRECTORY]\n  \
           quarry generate --size 10GB --columns 40 --delimiter , \
         --output FILE [--seed 1]\n  \
           quarry --version\n\n\
         Commands that read an input file accept --encoding auto|utf8|utf16le|utf16be|windows1252|latin1; generate does not.\n\
         Parallel engine commands accept --threads N (default: available_parallelism - 1).\n\
         --memory-budget accepts byte counts or size suffixes (for example 512MB, 512MiB, 1GB).\n\
         Indexing commands (open, viewport, search) accept --no-index-cache and --index-cache-dir DIRECTORY.\n\
         Auto detects Unicode BOMs and otherwise uses UTF-8; no legacy guessing.\n\n\
         Compressed input: inspect, open, viewport, search, filter, export, suggest-date-format, convert, and convert-utf8 read gzip (.gz) and Zstandard (.zst) files.\n\
         Quarry decompresses the file once into a private temporary copy and indexes it in the same pass.\n\
         The copy goes in --temp-dir (default: the system temporary folder, or $XDG_CACHE_HOME/quarry/tmp on Linux when /tmp is tmpfs) and is removed when the command ends.\n\
         --max-decompressed-bytes caps the copy (for example 512MB, 1GB, or a byte count).\n\
         --require-checksum rejects Zstandard (.zst) frames that omit an RFC 8878 content checksum.\n\
         open --no-wait reads only the first rows and writes no temporary file.\n\
         Compressed files are read-only: edit-save-as, replace-all-save-as, transform-save-as, sort-save-as,\n\
         and duplicates reject them; convert-utf8 writes an uncompressed copy to use instead.\n\
         Outputs are always uncompressed and must not end in .gz, .tgz, .zst, .zstd, or .tzst. bzip2, XZ, ZIP, and tar are not supported.\n\n\
         Duplicates: count only by default; --output explicitly removes extra occurrences.\n\
         Use --columns 1,2 for selected columns or --all-fields for whole-row matching.\n\
         The first row is kept. Matching ignores ASCII case unless --match-case is set.\n\
         Blank and missing selected fields match; whitespace is significant.\n\
         Temporary runs use --temp-dir when set; final output staging stays beside its destination.\n\
         Filters: between includes both bounds and requires --upper-bound (or UPPER after --and).\n\
         Numeric values accept signed decimals and scientific notation; blank or invalid cells do not match.\n\
         Filter expressions (--where): AND combines columns/exclusions, OR combines inclusion rules on one column (for example 'state == \"TX\" OR state == \"FL\" AND amount BETWEEN 10 AND 100').\n\
         Use #N for 1-based column indices, [column name] for spaced/special headers, == / != / CONTAINS / =~ for quoted text or /regex/, and >, >=, <, <=, BETWEEN for unquoted numbers.\n\
         Cross-column OR, parentheses, NOT, duplicate/ambiguous header names, and exclusive same-column AND (a > 1 AND a < 5) are rejected explicitly.\n\
         Regex: opt-in via search --regex or filter/export --operator regex (literal remains the default).\n\
         Regex uses bounded Unicode matching with per-field ^/$ anchors and Unicode simple case folding under --ignore-case (literal --ignore-case uses ASCII case folding).\n\
         Sort: --column and --order are required for text, natural, number, date, characters, and words.\n\
         Date sorting requires --date-format; suggest-date-format samples bounded rows/bytes without auto-selecting.\n\
         Shuffle and reverse reorder all data rows; --seed repeats a shuffle within the same build.\n\
         Combine: strict mode is the byte-preserving default and the only mode that allows --header none.\n\
         Use --mode align-by-header to align drifted columns or mixed delimiters into first-seen union order (re-serializes output).\n\
         Use --folder DIR [--glob PATTERN] [--max-depth 0..16] to expand a directory once in natural Unicode NFC order (excluding dotfiles, AppleDouble, symlink dirs, and compressed files).\n\
         Without --output, combine validates all inputs and prints the exclusion/schema-drift summary without writing."
    );
}

/// Validates and optionally combines multiple delimited files (Strict default or AlignByHeader v2).
fn combine_command(args: Vec<String>) -> CliResult<()> {
    use quarry_core::{
        CombineExpansionGuard, CombineFolderOptions, CombineOptions, CombineSchemaMode,
        HeaderMatchMode, SourceFileColumnOptions, check_combine_destination_against_expansion,
        check_combine_files_with_encoding, expand_combine_folder, sort_combine_paths_naturally,
    };

    let require_value = |flag: &str, args: &[String], cursor: usize| -> CliResult<String> {
        let value = args
            .get(cursor + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if value.starts_with("--") {
            return Err(format!(
                "{flag} requires a value before {value:?} (use {flag}=VALUE for a dash-prefixed value)"
            )
            .into());
        }
        Ok(value.clone())
    };

    let mut files: Vec<PathBuf> = Vec::new();
    let mut folder: Option<PathBuf> = None;
    let mut glob = "*.csv".to_owned();
    let mut max_depth: usize = 0;
    let mut output: Option<PathBuf> = None;
    let mut schema_mode = CombineSchemaMode::Strict;
    let mut header_match = HeaderMatchMode::Exact;
    let mut has_header = true;
    let mut header_explicit = false;
    let mut include_source_col = false;
    let mut source_col_name = SourceFileColumnOptions::default().column_name;
    let mut sort_natural = false;
    let mut delimiter: Option<u8> = None;
    let mut encoding: Option<Encoding> = None;

    let mut cursor = 0;
    while cursor < args.len() {
        let arg = &args[cursor];
        match arg.as_str() {
            "--folder" => {
                let value = require_value("--folder", &args, cursor)?;
                folder = Some(PathBuf::from(value));
                cursor += 2;
            }
            "--glob" => {
                glob = require_value("--glob", &args, cursor)?;
                cursor += 2;
            }
            "--max-depth" => {
                let value = require_value("--max-depth", &args, cursor)?;
                max_depth = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-depth value {value:?}"))?;
                cursor += 2;
            }
            "--output" => {
                let value = require_value("--output", &args, cursor)?;
                output = Some(PathBuf::from(value));
                cursor += 2;
            }
            "--mode" => {
                let value = require_value("--mode", &args, cursor)?;
                schema_mode = match value.as_str() {
                    "strict" => CombineSchemaMode::Strict,
                    "align-by-header" => CombineSchemaMode::AlignByHeader,
                    other => {
                        return Err(format!(
                            "invalid --mode {other:?}; expected strict or align-by-header"
                        )
                        .into());
                    }
                };
                cursor += 2;
            }
            "--header-match" => {
                let value = require_value("--header-match", &args, cursor)?;
                header_match = match value.as_str() {
                    "exact" => HeaderMatchMode::Exact,
                    "normalized" => HeaderMatchMode::Normalized,
                    other => {
                        return Err(format!(
                            "invalid --header-match {other:?}; expected exact or normalized"
                        )
                        .into());
                    }
                };
                cursor += 2;
            }
            "--header" => {
                let value = require_value("--header", &args, cursor)?;
                has_header = match value.as_str() {
                    "first-row" => true,
                    "none" => false,
                    other => {
                        return Err(format!(
                            "invalid --header {other:?}; combine requires first-row or none"
                        )
                        .into());
                    }
                };
                header_explicit = true;
                cursor += 2;
            }
            "--source-file-column" => {
                include_source_col = true;
                cursor += 1;
            }
            "--source-file-column-name" => {
                include_source_col = true;
                source_col_name = require_value("--source-file-column-name", &args, cursor)?;
                cursor += 2;
            }
            "--sort-natural" => {
                sort_natural = true;
                cursor += 1;
            }
            "--delimiter" => {
                let value = require_value("--delimiter", &args, cursor)?;
                delimiter = Some(parse_delimiter(&value)?);
                cursor += 2;
            }
            "--encoding" => {
                let value = require_value("--encoding", &args, cursor)?;
                encoding = parse_encoding(&value)?;
                cursor += 2;
            }
            flag if flag.starts_with("--folder=") => {
                folder = Some(PathBuf::from(flag.trim_start_matches("--folder=")));
                cursor += 1;
            }
            flag if flag.starts_with("--glob=") => {
                glob = flag.trim_start_matches("--glob=").to_owned();
                cursor += 1;
            }
            flag if flag.starts_with("--output=") => {
                output = Some(PathBuf::from(flag.trim_start_matches("--output=")));
                cursor += 1;
            }
            flag if flag.starts_with("--source-file-column=") => {
                include_source_col = true;
                source_col_name = flag.trim_start_matches("--source-file-column=").to_owned();
                cursor += 1;
            }
            flag if flag.starts_with("--source-file-column-name=") => {
                include_source_col = true;
                source_col_name = flag
                    .trim_start_matches("--source-file-column-name=")
                    .to_owned();
                cursor += 1;
            }
            "--" => {
                files.extend(args[cursor + 1..].iter().map(PathBuf::from));
                break;
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown combine option {flag:?}").into());
            }
            path => {
                files.push(PathBuf::from(path));
                cursor += 1;
            }
        }
    }

    if folder.is_some() && !files.is_empty() {
        return Err("pass either explicit input files or --folder, not both".into());
    }
    if header_explicit && !has_header && schema_mode == CombineSchemaMode::AlignByHeader {
        return Err(
            "Align-by-header mode requires a header row in every input file (use --mode strict for headerless files)"
                .into(),
        );
    }

    let mut relative_root: Option<PathBuf> = None;
    let mut expansion_guard: Option<CombineExpansionGuard> = None;
    let expansion_report = if let Some(root) = folder {
        let report = expand_combine_folder(CombineFolderOptions {
            root,
            glob: glob.clone(),
            max_depth,
            destination: output.clone(),
        })?;
        relative_root = Some(report.root.clone());
        expansion_guard = Some(CombineExpansionGuard {
            root: report.root.clone(),
            glob: report.glob.clone(),
            max_depth: report.max_depth,
        });
        files = report.selected.clone();
        Some(report)
    } else {
        if sort_natural {
            sort_combine_paths_naturally(&mut files, None);
        }
        None
    };

    if let (Some(out), Some(guard)) = (output.as_deref(), expansion_guard.as_ref()) {
        check_combine_destination_against_expansion(
            out,
            &guard.root,
            &guard.glob,
            guard.max_depth,
        )?;
    }

    let options = CombineOptions {
        delimiter,
        has_header,
        schema_mode,
        header_match,
        source_file_column: include_source_col.then_some(SourceFileColumnOptions {
            column_name: source_col_name,
        }),
        relative_root,
        expansion_guard,
    };

    let plan = check_combine_files_with_encoding(files, options, encoding)?
        .wait()?
        .ok_or("combine check was cancelled")?;

    println!(
        "combine_mode={}",
        match plan.schema_mode {
            CombineSchemaMode::Strict => "strict",
            CombineSchemaMode::AlignByHeader => "align-by-header",
        }
    );
    println!("files={}", plan.inputs.len());
    println!("columns={}", plan.columns);
    println!("data_rows={}", plan.data_rows);
    println!("output_bytes={}", plan.output_bytes);
    println!("output_delimiter=0x{:02x}", plan.delimiter);
    println!("reserialized={}", plan.drift.reserialized);
    if let Some(ref exp) = expansion_report {
        println!("entries_examined={}", exp.entries_examined);
        println!("exclusions={}", exp.total_exclusions);
        for item in &exp.exclusions {
            println!("excluded={}\t{}", item.relative_path, item.detail);
        }
    }
    if !plan.drift.union_headers.is_empty() {
        println!("union_headers={}", plan.drift.union_headers.join(","));
    }
    if let Some(ref sc) = plan.drift.source_file_column {
        println!("source_file_column={sc}");
        println!(
            "source_file_uses_relative_paths={}",
            plan.drift.source_file_uses_relative_paths
        );
    }
    println!("files_with_drift={}", plan.drift.files_with_drift);
    for entry in &plan.drift.entries {
        let mut mapped: Vec<String> = entry
            .normalized_mappings
            .iter()
            .map(|m| format!("{}->{}", m.input_header, m.mapped_to))
            .collect();
        if entry.truncated_normalized_mappings > 0 {
            mapped.push(format!(
                "...(+{} more)",
                entry.truncated_normalized_mappings
            ));
        }
        println!(
            "drift={}\tadded={}\tmissing={}\treordered={}\tmapped={}\tdelimiter=0x{:02x}",
            entry.display_name,
            entry.added_columns.join(","),
            entry.missing_columns.join(","),
            entry.reordered,
            mapped.join(","),
            entry.delimiter
        );
    }
    if plan.drift.truncated_entries > 0 {
        println!("drift_truncated={}", plan.drift.truncated_entries);
    }

    if let Some(destination) = output {
        let summary = plan
            .start_write(destination)?
            .wait()?
            .ok_or("combine write was cancelled")?;
        println!("destination={}", summary.destination.display());
        println!("bytes_written={}", summary.bytes_written);
    }
    Ok(())
}

fn parse_threads(raw: &str) -> CliResult<usize> {
    let threads = raw.parse::<usize>()?;
    if threads == 0 {
        return Err("--threads must be at least 1".into());
    }
    Ok(threads)
}

fn parse_memory_budget(raw: &str) -> CliResult<usize> {
    let bytes = parse_size(raw).map_err(|err| format!("invalid --memory-budget {raw:?}: {err}"))?;
    let budget = usize::try_from(bytes)
        .map_err(|_| format!("--memory-budget {raw:?} exceeds addressable memory"))?;
    if budget == 0 {
        return Err("--memory-budget must be non-zero".into());
    }
    Ok(budget)
}

fn parse_index_cache_dir(args: &[String], cursor: &mut usize) -> CliResult<PathBuf> {
    let raw = value(args, cursor, "--index-cache-dir")?;
    if raw.starts_with('-') {
        return Err(
            "--index-cache-dir requires a directory path (prefix with ./ if the name starts with '-')"
                .into(),
        );
    }
    Ok(PathBuf::from(raw))
}

fn clear_index_cache_command(args: Vec<String>) -> CliResult<()> {
    let mut cache_dir = None;
    let mut cursor = 0;
    while cursor < args.len() {
        match args[cursor].as_str() {
            "--index-cache-dir" => {
                cache_dir = Some(parse_index_cache_dir(&args, &mut cursor)?);
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }
    let summary = clear_index_cache(cache_dir.as_deref())?;
    println!("Index cache cleared");
    println!("Files removed: {}", summary.files_removed);
    println!("Bytes reclaimed: {}", human_bytes(summary.bytes_reclaimed));
    Ok(())
}

fn parse_filter_operator(value: &str, option: &str) -> CliResult<FilterOperator> {
    match value {
        "contains" => Ok(FilterOperator::Contains),
        "equals" => Ok(FilterOperator::Equals),
        "not-equals" => Ok(FilterOperator::NotEquals),
        "regex" => Ok(FilterOperator::Regex),
        "gt" => Ok(FilterOperator::GreaterThan),
        "gte" => Ok(FilterOperator::GreaterThanOrEqual),
        "lt" => Ok(FilterOperator::LessThan),
        "lte" => Ok(FilterOperator::LessThanOrEqual),
        "between" => Ok(FilterOperator::Between),
        _ => Err(format!(
            "{option} must be contains, equals, not-equals, regex, gt, gte, lt, lte, or between"
        )
        .into()),
    }
}

fn filter_operator_label(operator: FilterOperator) -> &'static str {
    match operator {
        FilterOperator::Contains => "contains",
        FilterOperator::Equals => "equals",
        FilterOperator::NotEquals => "not-equals",
        FilterOperator::Regex => "regex",
        FilterOperator::GreaterThan => "gt",
        FilterOperator::GreaterThanOrEqual => "gte",
        FilterOperator::LessThan => "lt",
        FilterOperator::LessThanOrEqual => "lte",
        FilterOperator::Between => "between",
    }
}

fn parse_and_filter(args: &[String], cursor: &mut usize) -> CliResult<FilterPredicate> {
    let operands = args
        .get(*cursor + 1..*cursor + 4)
        .ok_or("--and requires COLUMN OPERATOR VALUE [UPPER]")?;
    let column = operands[0].parse::<usize>()?;
    let operator = parse_filter_operator(&operands[1], "--and operator")?;
    let value = operands[2].as_bytes().to_vec();
    if column == 0 {
        return Err("AND filter column must be at least 1".into());
    }
    if operator == FilterOperator::Contains && value.is_empty() {
        return Err("AND contains filter value must not be empty".into());
    }
    *cursor += 3;
    let upper_bound = if operator == FilterOperator::Between {
        Some(
            args.get(*cursor + 1)
                .filter(|candidate| !candidate.starts_with("--"))
                .ok_or("--and between requires an upper bound")?
                .as_bytes()
                .to_vec(),
        )
    } else {
        None
    };
    if upper_bound.is_some() {
        *cursor += 1;
    }
    Ok(FilterPredicate {
        column: column - 1,
        operator,
        value,
        upper_bound,
    })
}

fn filter_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut delimiter = None;
    let mut header_mode = HeaderMode::Auto;
    let mut path = None;
    let mut where_expr = None;
    let mut column = None;
    let mut operator = None;
    let mut filter_value = None;
    let mut upper_bound = None;
    let mut and_predicates = Vec::new();
    let mut case_sensitivity = CaseSensitivity::Sensitive;
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--delimiter" => {
                delimiter = Some(parse_delimiter(value(&args, &mut cursor, "--delimiter")?)?)
            }
            "--header" => header_mode = parse_header_mode(value(&args, &mut cursor, "--header")?)?,
            "--where" => {
                if where_expr.is_some() {
                    return Err("--where may only be specified once".into());
                }
                where_expr = Some(value(&args, &mut cursor, "--where")?.to_owned());
            }
            "--column" => column = Some(value(&args, &mut cursor, "--column")?.parse::<usize>()?),
            "--operator" => {
                operator = Some(parse_filter_operator(
                    value(&args, &mut cursor, "--operator")?,
                    "--operator",
                )?)
            }
            "--value" => {
                filter_value = Some(value(&args, &mut cursor, "--value")?.as_bytes().to_vec())
            }
            "--upper-bound" => {
                upper_bound = Some(
                    value(&args, &mut cursor, "--upper-bound")?
                        .as_bytes()
                        .to_vec(),
                )
            }
            "--and" => and_predicates.push(parse_and_filter(&args, &mut cursor)?),
            "--ignore-case" => case_sensitivity = CaseSensitivity::Insensitive,
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" => {
                compressed.parse(&args, &mut cursor)?
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            value if path.is_none() => path = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument {value:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("filter requires a file path")?;
    let prebuilt_query = if where_expr.is_some() {
        if column.is_some()
            || operator.is_some()
            || filter_value.is_some()
            || upper_bound.is_some()
            || !and_predicates.is_empty()
        {
            return Err(
                "--where cannot be combined with --column, --operator, --value, --upper-bound, or --and"
                    .into(),
            );
        }
        if cancel_after_bytes == Some(0) {
            return Err("cancel-after-bytes must be non-zero".into());
        }
        None
    } else {
        let column = column.ok_or("filter requires --column")?;
        let operator = operator.ok_or("filter requires --operator")?;
        let filter_value = filter_value.ok_or("filter requires --value")?;
        if column == 0 {
            return Err("filter column must be at least 1".into());
        }
        if operator == FilterOperator::Contains && filter_value.is_empty() {
            return Err("contains filter value must not be empty".into());
        }
        if cancel_after_bytes == Some(0) {
            return Err("cancel-after-bytes must be non-zero".into());
        }

        let mut query =
            FilterQuery::single_with_case(column - 1, operator, filter_value, case_sensitivity);
        query.predicates[0].upper_bound = upper_bound;
        query.predicates.extend(and_predicates);
        query.validate()?;
        Some(query)
    };

    let open_options = OpenOptions {
        delimiter,
        header_mode,
        ..OpenOptions::default()
    };
    let (input, query) = open_input_for_filter(
        &path,
        open_options,
        encoding,
        &compressed,
        prebuilt_query,
        where_expr.as_deref(),
        case_sensitivity,
    )?;
    let session = &input.session;
    if cancel_after_bytes.is_some_and(|bytes| bytes >= session.file_size) {
        return Err("cancel-after-bytes must be less than file size".into());
    }
    let job =
        session.start_filter_with_edits_and_threads(query, Arc::new(BTreeMap::new()), threads)?;
    let (index, progress, cancellation) =
        wait_for_filter(job, cancel_after_bytes, Duration::from_millis(1))?;
    let samples = sample_filtered_rows(session, &index)?;

    println!("Quarry filter benchmark\n");
    input.print_source("File");
    println!("Encoding: {}", session.encoding());
    println!(
        "File size: {} ({} bytes)",
        human_bytes(session.file_size),
        session.file_size
    );
    println!(
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("Filter cache state: {cache_state}");
    match print_filter_expr(index.query(), &session.filter_column_schema()) {
        Ok(expr) => println!("Filter expression: {expr}"),
        Err(err) => println!("Filter expression: <omitted: {}>", err.message),
    }
    println!("Predicate count: {}", index.query().predicates.len());
    for (position, predicate) in index.query().predicates.iter().enumerate() {
        println!(
            "Predicate {}: column {}, operator {}, value {}",
            position + 1,
            predicate.column + 1,
            filter_operator_label(predicate.operator),
            render_field(&predicate.value)
        );
        if let Some(upper) = &predicate.upper_bound {
            println!("  Upper bound: {}", render_field(upper));
        }
    }
    println!(
        "Outcome: {}",
        if progress.cancelled {
            "cancelled"
        } else {
            "complete"
        }
    );
    println!("Matches found: {}", index.matches_found());
    println!(
        "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
        human_bytes(progress.bytes_scanned),
        progress.bytes_scanned,
        human_bytes(progress.file_size),
        progress.file_size
    );
    println!("Physical records scanned: {}", progress.rows_scanned);
    println!("Filter time: {:.3} s", progress.elapsed.as_secs_f64());
    println!(
        "Filter throughput: {}/s",
        human_bytes(rate(progress.bytes_scanned, progress.elapsed))
    );
    println!(
        "Filter index memory: {}",
        human_bytes(index.memory_bytes() as u64)
    );
    match samples.first {
        Some(first) => println!(
            "First match: ordinal {}, data row {}, record offset {}",
            first.match_ordinal + 1,
            physical_to_data_row(first.row, session.dialect.has_header),
            first.record_offset
        ),
        None => println!("First match: none"),
    }
    match samples.last {
        Some(last) => println!(
            "Last sampled match: ordinal {}, data row {}, record offset {}",
            last.match_ordinal + 1,
            physical_to_data_row(last.row, session.dialect.has_header),
            last.record_offset
        ),
        None => println!("Last sampled match: none"),
    }
    println!("Bounded sample rows read: {}", samples.rows_read);
    println!(
        "Bounded sample read time: {:.3} ms",
        samples.elapsed.as_secs_f64() * 1000.0
    );
    println!("Sample checksum: {}", samples.checksum);
    if let Some((requested_at, latency)) = cancellation {
        println!(
            "Cancellation requested after: {} ({} bytes)",
            human_bytes(requested_at),
            requested_at
        );
        println!(
            "Poll-inclusive cancellation latency: {:.3} ms",
            latency.as_secs_f64() * 1000.0
        );
    }
    println!(
        "Current process memory: {}",
        optional_bytes(current_rss_bytes())
    );
    println!(
        "Peak process memory (filter): {}",
        optional_bytes(peak_rss_bytes())
    );
    Ok(())
}

fn wait_for_filter(
    job: FilterJob,
    cancel_after_bytes: Option<u64>,
    poll_interval: Duration,
) -> CliResult<FilterRun> {
    let mut cancellation = None;
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if cancellation.is_none()
            && cancel_after_bytes.is_some_and(|threshold| progress.bytes_scanned >= threshold)
        {
            let started = Instant::now();
            job.cancel();
            cancellation = Some((progress.bytes_scanned, started));
        }
        if interrupt::requested() {
            job.cancel();
        }
        thread::sleep(poll_interval);
    }

    let progress = job.progress();
    let index = job.wait()?;
    interrupt::check()?;
    let cancellation = cancellation.map(|(bytes, started)| (bytes, started.elapsed()));
    if cancel_after_bytes.is_some() && cancellation.is_none() {
        return Err("filter finished before cancellation threshold".into());
    }
    if cancel_after_bytes.is_some() && !progress.cancelled {
        return Err("filter completed before cancellation took effect".into());
    }
    if cancel_after_bytes.is_some() && progress.bytes_scanned >= progress.file_size {
        return Err("filter reached end of file before cancellation took effect".into());
    }
    Ok((index, progress, cancellation))
}

fn export_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut delimiter = None;
    let mut header_mode = HeaderMode::Auto;
    let mut path = None;
    let mut destination = None;
    let mut where_expr = None;
    let mut column = None;
    let mut operator = None;
    let mut filter_value = None;
    let mut upper_bound = None;
    let mut and_predicates = Vec::new();
    let mut case_sensitivity = CaseSensitivity::Sensitive;
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--delimiter" => {
                delimiter = Some(parse_delimiter(value(&args, &mut cursor, "--delimiter")?)?)
            }
            "--header" => header_mode = parse_header_mode(value(&args, &mut cursor, "--header")?)?,
            "--output" => destination = Some(PathBuf::from(value(&args, &mut cursor, "--output")?)),
            "--where" => {
                if where_expr.is_some() {
                    return Err("--where may only be specified once".into());
                }
                where_expr = Some(value(&args, &mut cursor, "--where")?.to_owned());
            }
            "--column" => column = Some(value(&args, &mut cursor, "--column")?.parse::<usize>()?),
            "--operator" => {
                operator = Some(parse_filter_operator(
                    value(&args, &mut cursor, "--operator")?,
                    "--operator",
                )?)
            }
            "--value" => {
                filter_value = Some(value(&args, &mut cursor, "--value")?.as_bytes().to_vec())
            }
            "--upper-bound" => {
                upper_bound = Some(
                    value(&args, &mut cursor, "--upper-bound")?
                        .as_bytes()
                        .to_vec(),
                )
            }
            "--and" => and_predicates.push(parse_and_filter(&args, &mut cursor)?),
            "--ignore-case" => case_sensitivity = CaseSensitivity::Insensitive,
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" => {
                compressed.parse(&args, &mut cursor)?
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            value if path.is_none() => path = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument {value:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("export requires a file path")?;
    let destination = destination.ok_or("export requires --output")?;
    reject_compressed_output(&destination)?;
    let prebuilt_query = if where_expr.is_some() {
        if column.is_some()
            || operator.is_some()
            || filter_value.is_some()
            || upper_bound.is_some()
            || !and_predicates.is_empty()
        {
            return Err(
                "--where cannot be combined with --column, --operator, --value, --upper-bound, or --and"
                    .into(),
            );
        }
        if cancel_after_bytes == Some(0) {
            return Err("cancel-after-bytes must be non-zero".into());
        }
        None
    } else {
        let column = column.ok_or("export requires --column")?;
        let operator = operator.ok_or("export requires --operator")?;
        let filter_value = filter_value.ok_or("export requires --value")?;
        if column == 0 {
            return Err("export column must be at least 1".into());
        }
        if operator == FilterOperator::Contains && filter_value.is_empty() {
            return Err("contains filter value must not be empty".into());
        }
        if cancel_after_bytes == Some(0) {
            return Err("cancel-after-bytes must be non-zero".into());
        }

        let mut query =
            FilterQuery::single_with_case(column - 1, operator, filter_value, case_sensitivity);
        query.predicates[0].upper_bound = upper_bound;
        query.predicates.extend(and_predicates);
        query.validate()?;
        Some(query)
    };

    let open_options = OpenOptions {
        delimiter,
        header_mode,
        ..OpenOptions::default()
    };
    let (input, query) = open_input_for_filter(
        &path,
        open_options,
        encoding,
        &compressed,
        prebuilt_query,
        where_expr.as_deref(),
        case_sensitivity,
    )?;
    let session = &input.session;
    if cancel_after_bytes.is_some_and(|bytes| bytes >= session.file_size) {
        return Err("cancel-after-bytes must be less than file size".into());
    }
    let source_size_before = session.file_size;
    let job = session.start_filtered_export_with_edits_and_threads(
        query.clone(),
        Arc::new(BTreeMap::new()),
        BTreeMap::new(),
        &destination,
        threads,
    )?;
    let (outcome, progress, cancellation) =
        wait_for_export(job, cancel_after_bytes, Duration::from_millis(1))?;
    let source_size_after = std::fs::metadata(session.path())?.len();
    if source_size_after != source_size_before {
        return Err("source file size changed during export".into());
    }

    let (outcome_label, published_rows, published_bytes) = match &outcome {
        FilterExportOutcome::Complete(summary) => {
            let output_size = std::fs::metadata(&summary.destination)?.len();
            if summary.rows_written != progress.rows_written
                || summary.bytes_written != progress.bytes_written
                || output_size != summary.bytes_written
            {
                return Err("published output does not match export progress".into());
            }
            ("complete", Some(summary.rows_written), Some(output_size))
        }
        FilterExportOutcome::Cancelled => {
            if destination.exists() {
                return Err("cancelled export published a destination file".into());
            }
            ("cancelled", None, None)
        }
    };

    println!("Quarry filtered export benchmark\n");
    input.print_source("Source");
    println!(
        "Source size: {} ({} bytes)",
        human_bytes(source_size_before),
        source_size_before
    );
    println!("Destination: {}", destination.display());
    println!(
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("Export cache state: {cache_state}");
    match print_filter_expr(&query, &session.filter_column_schema()) {
        Ok(expr) => println!("Filter expression: {expr}"),
        Err(err) => println!("Filter expression: <omitted: {}>", err.message),
    }
    println!("Predicate count: {}", query.predicates.len());
    for (position, predicate) in query.predicates.iter().enumerate() {
        println!(
            "Predicate {}: column {}, operator {}, value {}",
            position + 1,
            predicate.column + 1,
            filter_operator_label(predicate.operator),
            render_field(&predicate.value)
        );
        if let Some(upper) = &predicate.upper_bound {
            println!("  Upper bound: {}", render_field(upper));
        }
    }
    println!("Outcome: {outcome_label}");
    println!(
        "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
        human_bytes(progress.bytes_scanned),
        progress.bytes_scanned,
        human_bytes(progress.total_bytes),
        progress.total_bytes
    );
    println!("Physical records scanned: {}", progress.rows_scanned);
    println!("Matching rows written: {}", progress.rows_written);
    println!(
        "Output bytes written: {} ({} bytes)",
        human_bytes(progress.bytes_written),
        progress.bytes_written
    );
    println!("Export time: {:.3} s", progress.elapsed.as_secs_f64());
    println!(
        "Scan throughput: {}/s",
        human_bytes(rate(progress.bytes_scanned, progress.elapsed))
    );
    println!(
        "Output throughput: {}/s",
        human_bytes(rate(progress.bytes_written, progress.elapsed))
    );
    println!("Source size unchanged: yes ({source_size_after} bytes)");
    println!(
        "Destination published: {}",
        if published_bytes.is_some() {
            "yes"
        } else {
            "no"
        }
    );
    if let (Some(rows), Some(bytes)) = (published_rows, published_bytes) {
        println!("Published rows: {rows}");
        println!("Published size: {} ({bytes} bytes)", human_bytes(bytes));
    }
    if let Some((requested_at, latency)) = cancellation {
        println!(
            "Cancellation requested after: {} ({} bytes)",
            human_bytes(requested_at),
            requested_at
        );
        println!(
            "Poll-inclusive cancellation latency: {:.3} ms",
            latency.as_secs_f64() * 1000.0
        );
    }
    println!(
        "Current process memory: {}",
        optional_bytes(current_rss_bytes())
    );
    println!(
        "Peak process memory (export): {}",
        optional_bytes(peak_rss_bytes())
    );
    Ok(())
}

fn wait_for_export(
    job: FilterExportJob,
    cancel_after_bytes: Option<u64>,
    poll_interval: Duration,
) -> CliResult<FilterExportRun> {
    let mut cancellation = None;
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if cancellation.is_none()
            && cancel_after_bytes.is_some_and(|threshold| progress.bytes_scanned >= threshold)
        {
            let started = Instant::now();
            job.cancel();
            cancellation = Some((progress.bytes_scanned, started));
        }
        if interrupt::requested() {
            job.cancel();
        }
        thread::sleep(poll_interval);
    }

    let progress = job.progress();
    let outcome = job.wait()?;
    interrupt::check()?;
    let cancellation = cancellation.map(|(bytes, started)| (bytes, started.elapsed()));
    if cancel_after_bytes.is_some() && cancellation.is_none() {
        return Err("export finished before cancellation threshold".into());
    }
    if cancel_after_bytes.is_some() && !matches!(&outcome, FilterExportOutcome::Cancelled) {
        return Err("export completed before cancellation took effect".into());
    }
    if cancel_after_bytes.is_some() && progress.bytes_scanned >= progress.total_bytes {
        return Err("export reached end of file before cancellation took effect".into());
    }
    Ok((outcome, progress, cancellation))
}

#[derive(Debug, Clone)]
struct RequestedCellEdit {
    data_row: u64,
    column: usize,
    value: Vec<u8>,
}

fn edit_save_as_command(args: Vec<String>) -> CliResult<()> {
    save_copy_command(args, false)
}

fn save_copy_command(args: Vec<String>, utf8: bool) -> CliResult<()> {
    let mut encoding = None;
    let mut path = None;
    let mut destination = None;
    let mut requested_edits = Vec::new();
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--output" => destination = Some(PathBuf::from(value(&args, &mut cursor, "--output")?)),
            "--edit" => {
                let operands = args
                    .get(cursor + 1..cursor + 4)
                    .ok_or("--edit requires DATA_ROW COLUMN VALUE")?;
                let data_row = operands[0].parse::<u64>()?;
                let column = operands[1].parse::<usize>()?;
                if data_row == 0 || column == 0 {
                    return Err("edit data row and column must be at least 1".into());
                }
                requested_edits.push(RequestedCellEdit {
                    data_row,
                    column,
                    value: operands[2].as_bytes().to_vec(),
                });
                cursor += 3;
            }
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" if utf8 => {
                compressed.parse(&args, &mut cursor)?
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument if path.is_none() => path = Some(PathBuf::from(argument)),
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("edit-save-as requires a file path")?;
    let destination = destination.ok_or("edit-save-as requires --output")?;
    if requested_edits.is_empty() && !utf8 {
        return Err("edit-save-as requires at least one --edit".into());
    }
    if cancel_after_bytes == Some(0) {
        return Err("cancel-after-bytes must be non-zero".into());
    }

    reject_compressed_output(&destination)?;
    if !utf8 {
        reject_compressed_input(&path, "edit-save-as")?;
    } else if !requested_edits.is_empty() && detect_compression(&path)?.is_some() {
        return Err(
            "convert-utf8 cannot apply --edit to a compressed file because compressed files open read-only; convert it without --edit, then edit the uncompressed copy"
                .into(),
        );
    }
    let input = open_input(&path, OpenOptions::default(), encoding, &compressed)?;
    let session = &input.session;
    if cancel_after_bytes.is_some_and(|bytes| bytes >= session.file_size) {
        return Err("cancel-after-bytes must be less than file size".into());
    }
    let source_size_before = session.file_size;
    let mut cell_edits = BTreeMap::new();
    for requested in &requested_edits {
        let row = requested
            .data_row
            .checked_sub(1)
            .and_then(|row| row.checked_add(u64::from(session.dialect.has_header)))
            .ok_or("edit position is out of range")?;
        let column = requested.column - 1;
        if cell_edits
            .insert((row, column), requested.value.clone())
            .is_some()
        {
            return Err(format!(
                "duplicate edit for data row {}, column {}",
                requested.data_row, requested.column
            )
            .into());
        }
    }

    let job = if utf8 {
        session.start_save_as_utf8(BTreeMap::new(), cell_edits.clone(), None, &destination)?
    } else {
        session.start_save_as_with_edits(BTreeMap::new(), cell_edits.clone(), &destination)?
    };
    let (outcome, progress, cancellation) =
        wait_for_save_as(job, cancel_after_bytes, Duration::from_millis(1))?;
    let source_size_after = std::fs::metadata(session.path())?.len();
    if source_size_after != source_size_before {
        return Err("source file size changed during Save As".into());
    }
    let save_peak_rss = peak_rss_bytes();
    let save_current_rss = current_rss_bytes();

    let (outcome_label, published_bytes, validated_edits, validation_elapsed) = match &outcome {
        SaveAsOutcome::Complete(summary) => {
            let output_size = std::fs::metadata(&summary.destination)?.len();
            if summary.bytes_written != progress.bytes_written
                || output_size != summary.bytes_written
            {
                return Err("published output does not match Save As progress".into());
            }
            let validation_elapsed = validate_saved_edits_with_threads(
                &summary.destination,
                &cell_edits,
                session.dialect,
                if utf8 {
                    Encoding::Utf8
                } else {
                    session.encoding()
                },
                threads,
            )?;
            (
                "complete",
                Some(output_size),
                Some(cell_edits.len()),
                Some(validation_elapsed),
            )
        }
        SaveAsOutcome::Cancelled => {
            if destination.exists() {
                return Err("cancelled Save As published a destination file".into());
            }
            ("cancelled", None, None, None)
        }
    };

    println!("Quarry direct cell Save As benchmark\n");
    println!(
        "Encoding: {} -> {}",
        session.encoding(),
        if utf8 {
            Encoding::Utf8
        } else {
            session.encoding()
        }
    );
    input.print_source("Source");
    println!(
        "Source size: {} ({} bytes)",
        human_bytes(source_size_before),
        source_size_before
    );
    println!("Destination: {}", destination.display());
    println!(
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("Save As cache state: {cache_state}");
    println!("Sparse cell edits: {}", requested_edits.len());
    for (position, edit) in requested_edits.iter().enumerate() {
        println!(
            "Edit {}: data row {}, column {}, value {}",
            position + 1,
            edit.data_row,
            edit.column,
            render_field(&edit.value)
        );
    }
    println!("Outcome: {outcome_label}");
    println!(
        "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
        human_bytes(progress.bytes_scanned),
        progress.bytes_scanned,
        human_bytes(progress.total_bytes),
        progress.total_bytes
    );
    println!(
        "Output bytes written: {} ({} bytes)",
        human_bytes(progress.bytes_written),
        progress.bytes_written
    );
    println!("Save As time: {:.3} s", progress.elapsed.as_secs_f64());
    println!(
        "Scan throughput: {}/s",
        human_bytes(rate(progress.bytes_scanned, progress.elapsed))
    );
    println!(
        "Output throughput: {}/s",
        human_bytes(rate(progress.bytes_written, progress.elapsed))
    );
    println!("Source size unchanged: yes ({source_size_after} bytes)");
    println!(
        "Destination published: {}",
        if published_bytes.is_some() {
            "yes"
        } else {
            "no"
        }
    );
    if let Some(bytes) = published_bytes {
        println!("Published size: {} ({bytes} bytes)", human_bytes(bytes));
    }
    if let (Some(edits), Some(elapsed)) = (validated_edits, validation_elapsed) {
        println!("Validated edited cells: {edits}");
        println!("Validation index and reads: {:.3} s", elapsed.as_secs_f64());
    }
    if let Some((requested_at, latency)) = cancellation {
        println!(
            "Cancellation requested after: {} ({} bytes)",
            human_bytes(requested_at),
            requested_at
        );
        println!(
            "Poll-inclusive cancellation latency: {:.3} ms",
            latency.as_secs_f64() * 1000.0
        );
    }
    println!(
        "Current process memory after Save As: {}",
        optional_bytes(save_current_rss)
    );
    println!(
        "Peak process memory through Save As: {}",
        optional_bytes(save_peak_rss)
    );
    Ok(())
}

fn replace_all_save_as_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut path = None;
    let mut destination = None;
    let mut query = None;
    let mut replacement = None;
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--output" => destination = Some(PathBuf::from(value(&args, &mut cursor, "--output")?)),
            "--query" => query = Some(value(&args, &mut cursor, "--query")?.as_bytes().to_vec()),
            "--replacement" => {
                replacement = Some(
                    value(&args, &mut cursor, "--replacement")?
                        .as_bytes()
                        .to_vec(),
                )
            }
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument if path.is_none() => path = Some(PathBuf::from(argument)),
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("replace-all-save-as requires a file path")?;
    let destination = destination.ok_or("replace-all-save-as requires --output")?;
    let query = query.ok_or("replace-all-save-as requires --query")?;
    let replacement = replacement.ok_or("replace-all-save-as requires --replacement")?;
    if query.is_empty() {
        return Err("replace-all query must not be empty".into());
    }
    if query == replacement {
        return Err("replace-all query and replacement must differ".into());
    }
    if cancel_after_bytes == Some(0) {
        return Err("cancel-after-bytes must be non-zero".into());
    }

    reject_compressed_output(&destination)?;
    reject_compressed_input(&path, "replace-all-save-as")?;
    let session = Session::open_with_encoding(&path, OpenOptions::default(), encoding)?;
    if cancel_after_bytes.is_some_and(|bytes| bytes >= session.file_size) {
        return Err("cancel-after-bytes must be less than file size".into());
    }
    let source_index_started = Instant::now();
    let source_index = session
        .start_indexing_with_options(
            IndexConfig::default(),
            threads,
            IndexCacheConfig::disabled(),
        )?
        .wait()?;
    let source_index_elapsed = source_index_started.elapsed();
    let source_size_before = session.file_size;
    let job = session.start_create_replaced_working_copy_with_options(
        BTreeMap::new(),
        BTreeMap::new(),
        LiteralReplacement {
            needle: query.clone(),
            replacement: replacement.clone(),
            case_sensitivity: CaseSensitivity::Sensitive,
        },
        &destination,
        quarry_core::ReplaceAllOptions {
            source_index: Some(&source_index),
            threads,
        },
    )?;
    let (outcome, progress, cancellation) =
        wait_for_replace_all(job, cancel_after_bytes, Duration::from_millis(1))?;
    let source_size_after = std::fs::metadata(session.path())?.len();
    if source_size_after != source_size_before {
        return Err("source file size changed during Replace All".into());
    }
    let replace_peak_rss = peak_rss_bytes();
    let replace_current_rss = current_rss_bytes();

    let (outcome_label, published_bytes, replacements, effective_workers) = match &outcome {
        ReplaceAllOutcome::Complete(summary) => {
            let output_size = std::fs::metadata(&summary.destination)?.len();
            if summary.bytes_written != progress.bytes_written
                || output_size != summary.bytes_written
                || summary.replacements == 0
            {
                return Err("published output does not match Replace All progress".into());
            }
            (
                "complete",
                Some(output_size),
                summary.replacements,
                summary.effective_workers,
            )
        }
        ReplaceAllOutcome::NoMatch => {
            if destination.exists() {
                return Err("no-match Replace All published a destination file".into());
            }
            ("no match", None, 0, 1)
        }
        ReplaceAllOutcome::Cancelled => {
            if destination.exists() {
                return Err("cancelled Replace All published a destination file".into());
            }
            ("cancelled", None, 0, 1)
        }
    };

    println!("Quarry Replace All Save As benchmark\n");
    println!(
        "Source indexing time: {:.3} s (before Replace All)",
        source_index_elapsed.as_secs_f64()
    );
    println!("Source: {}", session.path().display());
    println!(
        "Source size: {} ({} bytes)",
        human_bytes(source_size_before),
        source_size_before
    );
    println!("Destination: {}", destination.display());
    println!(
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("Replace All cache state: {cache_state}");
    println!("Effective workers: {effective_workers}");
    println!("Query: {}", render_field(&query));
    println!("Replacement: {}", render_field(&replacement));
    println!("Outcome: {outcome_label}");
    println!("Replacements: {replacements}");
    println!(
        "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
        human_bytes(progress.bytes_scanned),
        progress.bytes_scanned,
        human_bytes(progress.total_bytes),
        progress.total_bytes
    );
    println!(
        "Output bytes written: {} ({} bytes)",
        human_bytes(progress.bytes_written),
        progress.bytes_written
    );
    println!("Replace All time: {:.3} s", progress.elapsed.as_secs_f64());
    println!(
        "Scan throughput: {}/s",
        human_bytes(rate(progress.bytes_scanned, progress.elapsed))
    );
    println!(
        "Output throughput: {}/s",
        human_bytes(rate(progress.bytes_written, progress.elapsed))
    );
    println!("Source size unchanged: yes ({source_size_after} bytes)");
    println!(
        "Destination published: {}",
        if published_bytes.is_some() {
            "yes"
        } else {
            "no"
        }
    );
    if let Some(bytes) = published_bytes {
        println!("Published size: {} ({bytes} bytes)", human_bytes(bytes));
    }
    if let Some((requested_at, latency)) = cancellation {
        println!(
            "Cancellation requested after: {} ({} bytes)",
            human_bytes(requested_at),
            requested_at
        );
        println!(
            "Poll-inclusive cancellation latency: {:.3} ms",
            latency.as_secs_f64() * 1000.0
        );
    }
    println!(
        "Current process memory after Replace All: {}",
        optional_bytes(replace_current_rss)
    );
    println!(
        "Peak process memory through Replace All: {}",
        optional_bytes(replace_peak_rss)
    );
    Ok(())
}

#[derive(Debug, Clone)]
enum RequestedColumnTransformation {
    Split {
        source_column: usize,
        separator: Vec<u8>,
        output_count: usize,
    },
    SplitAuto {
        source_column: usize,
        separator: Vec<u8>,
    },
    Join {
        source_columns: Vec<usize>,
        separator: Vec<u8>,
    },
}

fn duplicates_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut source = None;
    let mut destination = None;
    let mut temporary_directory = None;
    let mut columns = None;
    let mut case_sensitivity = CaseSensitivity::Insensitive;
    let mut delimiter = None;
    let mut header_mode = HeaderMode::Auto;
    let mut all_fields = false;
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut memory_budget_bytes = None;
    let mut cursor = 0;
    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--columns" => {
                let selected = value(&args, &mut cursor, "--columns")?
                    .split(',')
                    .map(str::parse::<usize>)
                    .collect::<Result<Vec<_>, _>>()?;
                if selected.contains(&0) {
                    return Err("duplicate columns must be at least 1".into());
                }
                if selected.iter().collect::<BTreeSet<_>>().len() != selected.len() {
                    return Err("duplicate columns must be unique".into());
                }
                columns = Some(selected.into_iter().map(|column| column - 1).collect());
            }
            "--all-fields" => all_fields = true,
            "--match-case" => case_sensitivity = CaseSensitivity::Sensitive,
            "--output" => destination = Some(PathBuf::from(value(&args, &mut cursor, "--output")?)),
            "--temp-dir" => {
                temporary_directory = Some(PathBuf::from(value(&args, &mut cursor, "--temp-dir")?))
            }
            "--delimiter" => {
                delimiter = Some(parse_delimiter(value(&args, &mut cursor, "--delimiter")?)?)
            }
            "--header" => header_mode = parse_header_mode(value(&args, &mut cursor, "--header")?)?,
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--memory-budget" => {
                memory_budget_bytes = Some(parse_memory_budget(value(
                    &args,
                    &mut cursor,
                    "--memory-budget",
                )?)?);
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument if source.is_none() => source = Some(PathBuf::from(argument)),
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }
    let source = source.ok_or("duplicates requires a file path")?;
    let target = match (all_fields, columns) {
        (true, Some(_)) => {
            return Err("duplicates accepts either --columns or --all-fields, not both".into());
        }
        (true, None) => DuplicateTarget::AllFields,
        (false, Some(columns)) => DuplicateTarget::Columns(columns),
        (false, None) => return Err("duplicates requires --columns or --all-fields".into()),
    };
    if cancel_after_bytes == Some(0) {
        return Err("cancel-after-bytes must be non-zero".into());
    }
    if let Some(destination) = &destination {
        reject_compressed_output(destination)?;
    }
    reject_compressed_input(&source, "duplicates")?;
    let session = Session::open_with_encoding(
        &source,
        OpenOptions {
            delimiter,
            header_mode,
            ..OpenOptions::default()
        },
        encoding,
    )?;
    if cancel_after_bytes.is_some_and(|bytes| bytes >= session.file_size) {
        return Err("cancel-after-bytes must be less than file size".into());
    }
    let source_index_started = Instant::now();
    let source_index = session
        .start_indexing_with_options(
            IndexConfig::default(),
            threads,
            IndexCacheConfig::disabled(),
        )?
        .wait()?;
    println!(
        "Source indexing time: {:.3} s (before duplicates)",
        source_index_started.elapsed().as_secs_f64()
    );

    // Analysis needs a private candidate, which is removed on both success and error.
    let analysis_directory = if destination.is_none() {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let root = temporary_directory
            .clone()
            .unwrap_or_else(quarry_core::default_temp_dir);
        check_storage(&root, 0)?;
        let directory = root.join(format!("quarry-duplicates-{}-{suffix}", std::process::id()));
        let builder = &mut std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&directory)?;
        Some(directory)
    } else {
        None
    };
    let output = destination
        .clone()
        .unwrap_or_else(|| analysis_directory.as_ref().unwrap().join("candidate.csv"));
    let temporary_directory = temporary_directory
        .unwrap_or_else(|| quarry_core::default_temp_dir_for_destination(&output));
    let result = (|| -> CliResult<()> {
        let spec = DuplicateSpec {
            target,
            case_sensitivity,
        };
        println!(
            "Temporary working location: {}",
            temporary_directory.display()
        );
        let space = inspect_storage(&temporary_directory)?;
        println!(
            "Available space before operation: {} ({} bytes)",
            human_bytes(space.available_bytes),
            space.available_bytes
        );
        let job = session.start_find_duplicates_with_options(
            BTreeMap::new(),
            BTreeMap::new(),
            spec.clone(),
            &output,
            quarry_core::DuplicateOptions {
                temporary_directory: Some(&temporary_directory),
                source_index: Some(&source_index),
                threads,
                memory_budget_bytes,
            },
        )?;
        let (outcome, progress, cancellation) = wait_for_duplicates(job, cancel_after_bytes)?;
        let source_size_after = std::fs::metadata(session.path())?.len();
        if source_size_after != session.file_size {
            return Err("source file size changed during duplicate analysis".into());
        }
        let output_bytes = match &outcome {
            DuplicateOutcome::Complete(summary) => {
                let bytes = std::fs::metadata(&summary.destination)?.len();
                if summary.destination != output
                    || summary.rows_scanned != summary.retained_rows + summary.duplicate_rows
                    || summary.rows_scanned != progress.rows_scanned
                    || summary.duplicate_rows != progress.duplicate_rows
                    || summary.retained_rows != progress.retained_rows
                    || summary.bytes_written != progress.bytes_written
                    || bytes != summary.bytes_written
                    || summary.header_rows != u64::from(session.dialect.has_header)
                {
                    return Err("duplicate output does not match completed progress".into());
                }
                Some(bytes)
            }
            DuplicateOutcome::Cancelled => {
                if output.exists() {
                    return Err("cancelled duplicate analysis published a candidate file".into());
                }
                None
            }
        };
        println!("Quarry duplicate analysis\n");
        println!("Source: {}", session.path().display());
        println!(
            "Source size: {} ({} bytes)",
            human_bytes(session.file_size),
            session.file_size
        );
        match &spec.target {
            DuplicateTarget::Columns(columns) => {
                println!(
                    "Columns: {}",
                    columns
                        .iter()
                        .map(|column| (column + 1).to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
            DuplicateTarget::AllFields => {
                println!("Target: all fields (whole row)");
            }
        }
        println!(
            "Match case: {}",
            if case_sensitivity == CaseSensitivity::Sensitive {
                "yes"
            } else {
                "no (ASCII)"
            }
        );
        match &spec.target {
            DuplicateTarget::Columns(_) => {
                println!("Blank and missing selected fields match; whitespace is significant.");
            }
            DuplicateTarget::AllFields => {
                println!(
                    "Every decoded field and exact field count match; quoted and unquoted forms match; whitespace is significant."
                );
            }
        }
        println!("First occurrence in source row order is kept.");
        println!("Cache state: {cache_state}");
        println!(
            "Outcome: {}",
            if output_bytes.is_some() {
                "complete"
            } else {
                "cancelled"
            }
        );
        println!("Rows scanned: {}", progress.rows_scanned);
        println!("Duplicate rows: {}", progress.duplicate_rows);
        println!("Retained rows: {}", progress.retained_rows);
        println!("Header rows: {}", progress.header_rows);
        println!(
            "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
            human_bytes(progress.bytes_scanned),
            progress.bytes_scanned,
            human_bytes(progress.total_bytes),
            progress.total_bytes
        );
        println!(
            "Output bytes written: {} ({} bytes)",
            human_bytes(progress.bytes_written),
            progress.bytes_written
        );
        println!(
            "Peak temporary disk: {} ({} bytes)",
            human_bytes(progress.peak_temporary_bytes),
            progress.peak_temporary_bytes
        );
        println!("Sorted runs created: {}", progress.runs_created);
        println!("Merge passes: {}", progress.merge_passes);
        println!("Effective workers: {}", progress.effective_workers);
        if let DuplicateOutcome::Complete(summary) = &outcome {
            println!(
                "In-memory fast path: {}",
                if summary.in_memory_fast_path {
                    "yes"
                } else {
                    "no"
                }
            );
        }
        let elapsed = match &outcome {
            DuplicateOutcome::Complete(summary) => summary.elapsed,
            DuplicateOutcome::Cancelled => progress.elapsed,
        };
        println!("Duplicate wall time: {:.3} s", elapsed.as_secs_f64());
        println!("Source size unchanged: yes ({source_size_after} bytes)");
        println!(
            "Destination published: {}",
            if destination.is_some() && output_bytes.is_some() {
                "yes"
            } else {
                "no"
            }
        );
        if let (Some(destination), Some(bytes)) = (&destination, output_bytes) {
            println!("Destination: {}", destination.display());
            println!("Published size: {} ({bytes} bytes)", human_bytes(bytes));
        }
        if let Some(bytes) = cancellation {
            println!(
                "Cancellation requested after: {} ({bytes} bytes)",
                human_bytes(bytes)
            );
        }
        if let Some(latency) = progress.cancellation_latency {
            println!(
                "Cancellation latency: {:.3} ms",
                latency.as_secs_f64() * 1000.0
            );
        }
        println!(
            "Current process memory after duplicates: {}",
            optional_bytes(current_rss_bytes())
        );
        println!(
            "Peak process RSS through duplicates: {}",
            optional_bytes(peak_rss_bytes())
        );
        Ok(())
    })();
    if let Some(directory) = analysis_directory {
        std::fs::remove_dir_all(&directory)?;
        println!("Analysis candidate cleaned: yes ({})", directory.display());
    }
    result
}

fn wait_for_duplicates(
    job: DuplicateJob,
    cancel_after_bytes: Option<u64>,
) -> CliResult<(
    DuplicateOutcome,
    quarry_core::DuplicateProgress,
    Option<u64>,
)> {
    let mut cancellation = None;
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if cancellation.is_none()
            && cancel_after_bytes.is_some_and(|bytes| progress.bytes_scanned >= bytes)
        {
            job.cancel();
            cancellation = Some(progress.bytes_scanned);
        }
        thread::sleep(Duration::from_millis(1));
    }
    let progress = job.progress();
    if cancel_after_bytes.is_some() && cancellation.is_none() {
        job.cancel();
        let _ = job.wait()?;
        return Err("duplicate analysis finished before cancellation threshold".into());
    }
    let outcome = job.wait()?;
    if cancel_after_bytes.is_some()
        && (!matches!(outcome, DuplicateOutcome::Cancelled)
            || !progress.cancelled
            || progress.cancellation_latency.is_none())
    {
        return Err("duplicate analysis completed before cancellation took effect".into());
    }
    Ok((outcome, progress, cancellation))
}

fn suggest_date_format_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut path = None;
    let mut column = None;
    let mut delimiter = None;
    let mut header_mode = HeaderMode::Auto;
    let mut config = DateFormatSuggestionConfig::default();
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--column" => column = Some(value(&args, &mut cursor, "--column")?.parse::<usize>()?),
            "--max-rows" => {
                config.max_rows = value(&args, &mut cursor, "--max-rows")?.parse::<usize>()?;
            }
            "--max-bytes" => {
                config.max_bytes = value(&args, &mut cursor, "--max-bytes")?.parse::<usize>()?;
            }
            "--delimiter" => {
                delimiter = Some(parse_delimiter(value(&args, &mut cursor, "--delimiter")?)?)
            }
            "--header" => header_mode = parse_header_mode(value(&args, &mut cursor, "--header")?)?,
            "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" => {
                compressed.parse(&args, &mut cursor)?
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument if path.is_none() => path = Some(PathBuf::from(argument)),
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("suggest-date-format requires a file path")?;
    let column = column.ok_or("suggest-date-format requires --column")?;
    if column == 0 {
        return Err("column must be at least 1".into());
    }
    let input = open_input(
        &path,
        OpenOptions {
            delimiter,
            header_mode,
            ..OpenOptions::default()
        },
        encoding,
        &compressed,
    )?;
    let suggestion =
        input
            .session
            .suggest_date_time_formats(column - 1, &BTreeMap::new(), config)?;
    println!("Quarry bounded date/time format suggestion\n");
    input.print_source("Source");
    println!("Column: {column}");
    println!("Sampled rows: {}", suggestion.sampled_rows);
    println!(
        "Sampled nonblank values: {}",
        suggestion.sampled_nonblank_values
    );
    println!("Sampled bytes: {}", suggestion.sampled_bytes);
    println!(
        "Sample truncated: {}",
        if suggestion.truncated { "yes" } else { "no" }
    );
    println!(
        "Ambiguous: {}",
        if suggestion.is_ambiguous() {
            "yes"
        } else {
            "no"
        }
    );
    if suggestion.matching_formats.is_empty() {
        println!("Matching formats: none");
    } else {
        let names = suggestion
            .matching_formats
            .iter()
            .map(|format| format!("{} ({})", format.cli_name(), format.label()))
            .collect::<Vec<_>>()
            .join(", ");
        println!("Matching formats: {names}");
    }
    println!(
        "Advisory only: Quarry never auto-selects a date/time format; choose explicitly and full validation runs when sorting."
    );
    Ok(())
}

fn sort_save_as_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut source = None;
    let mut destination = None;
    let mut temporary_directory = None;
    let mut column = None;
    let mut direction = None;
    let mut mode = SortMode::Text;
    let mut case_sensitivity = CaseSensitivity::Sensitive;
    let mut ignore_case_requested = false;
    let mut date_format = None;
    let mut shuffle_seed = None;
    let mut delimiter = None;
    let mut header_mode = HeaderMode::Auto;
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut memory_budget_bytes = None;
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--column" => column = Some(value(&args, &mut cursor, "--column")?.parse::<usize>()?),
            "--order" => {
                direction = Some(parse_sort_direction(value(&args, &mut cursor, "--order")?)?)
            }
            "--mode" => {
                mode = match value(&args, &mut cursor, "--mode")? {
                    "text" => SortMode::Text,
                    "natural" => SortMode::Natural,
                    "number" => SortMode::Number,
                    "date" => SortMode::DateTime {
                        format: DateTimeFormat::YearMonthDay,
                    },
                    "characters" => SortMode::CharacterCount,
                    "words" => SortMode::WordCount,
                    "shuffle" => SortMode::Shuffle { seed: 0 },
                    "reverse" => SortMode::Reverse,
                    _ => return Err(
                        "--mode must be text, natural, number, date, characters, words, shuffle, or reverse"
                            .into(),
                    ),
                };
            }
            "--ignore-case" => {
                case_sensitivity = CaseSensitivity::Insensitive;
                ignore_case_requested = true;
            }
            "--date-format" => {
                date_format = Some(match value(&args, &mut cursor, "--date-format")? {
                    "ymd" => DateTimeFormat::YearMonthDay,
                    "mdy" => DateTimeFormat::MonthDayYear,
                    "dmy" => DateTimeFormat::DayMonthYear,
                    "datetime" => DateTimeFormat::DateTime,
                    "rfc3339" => DateTimeFormat::Rfc3339,
                    _ => {
                        return Err(
                            "--date-format must be ymd, mdy, dmy, datetime, or rfc3339".into()
                        );
                    }
                });
            }
            "--seed" => shuffle_seed = Some(value(&args, &mut cursor, "--seed")?.parse::<u64>()?),
            "--delimiter" => {
                delimiter = Some(parse_delimiter(value(&args, &mut cursor, "--delimiter")?)?)
            }
            "--header" => header_mode = parse_header_mode(value(&args, &mut cursor, "--header")?)?,
            "--temp-dir" => {
                temporary_directory = Some(PathBuf::from(value(&args, &mut cursor, "--temp-dir")?))
            }
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--memory-budget" => {
                memory_budget_bytes = Some(parse_memory_budget(value(
                    &args,
                    &mut cursor,
                    "--memory-budget",
                )?)?);
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument if source.is_none() => source = Some(PathBuf::from(argument)),
            argument if destination.is_none() => destination = Some(PathBuf::from(argument)),
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }

    let source = source.ok_or("sort-save-as requires a source file path")?;
    let destination = destination.ok_or("sort-save-as requires a destination file path")?;
    if let SortMode::DateTime { format } = &mut mode {
        *format = date_format.ok_or("--mode date requires --date-format")?;
    } else if date_format.is_some() {
        return Err("--date-format is only supported with --mode date".into());
    }
    let column = if mode.uses_column() {
        column.ok_or(
            "sort-save-as requires --column for this sort mode (omit only with --mode shuffle|reverse)",
        )?
    } else {
        column.unwrap_or(1)
    };
    if column == 0 {
        return Err("sort column must be at least 1".into());
    }
    let direction = if mode.uses_column() {
        direction.ok_or(
            "sort-save-as requires --order asc|desc for this sort mode (omit only with --mode shuffle|reverse)",
        )?
    } else {
        if direction == Some(SortDirection::Descending) {
            return Err("shuffle and reverse do not accept descending order".into());
        }
        SortDirection::Ascending
    };
    if matches!(mode, SortMode::Shuffle { .. }) {
        mode = shuffle_seed.map_or_else(SortMode::shuffle, |seed| SortMode::Shuffle { seed });
    } else if shuffle_seed.is_some() {
        return Err("--seed is only supported with --mode shuffle".into());
    }
    if ignore_case_requested && !matches!(mode, SortMode::Text | SortMode::Natural) {
        return Err("--ignore-case is only supported with --mode text or --mode natural".into());
    }
    if cancel_after_bytes == Some(0) {
        return Err("cancel-after-bytes must be non-zero".into());
    }

    reject_compressed_output(&destination)?;
    reject_compressed_input(&source, "sort-save-as")?;
    let session = Session::open_with_encoding(
        &source,
        OpenOptions {
            delimiter,
            header_mode,
            ..OpenOptions::default()
        },
        encoding,
    )?;
    if cancel_after_bytes.is_some_and(|bytes| bytes >= session.file_size) {
        return Err("cancel-after-bytes must be less than file size".into());
    }
    let source_index_started = Instant::now();
    let source_index = session
        .start_indexing_with_options(
            IndexConfig::default(),
            threads,
            IndexCacheConfig::disabled(),
        )?
        .wait()?;
    println!(
        "Source indexing time: {:.3} s (before sort)",
        source_index_started.elapsed().as_secs_f64()
    );
    let spec = SortSpec {
        column: column - 1,
        direction,
        mode,
        case_sensitivity,
    };
    let source_size_before = session.file_size;
    let data_rows = source_index
        .indexed_rows()
        .saturating_sub(u64::from(session.dialect.has_header));
    let estimated_temporary_bytes = estimate_sort_plan_temporary_bytes(
        estimate_edited_output_bytes(
            source_size_before,
            source_index.indexed_rows(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            None,
            None,
        ),
        data_rows,
        &SortPlan::from(spec),
    );
    let temporary_directory = temporary_directory
        .unwrap_or_else(|| quarry_core::default_temp_dir_for_destination(&destination));
    println!(
        "Temporary working location: {}",
        temporary_directory.display()
    );
    let space = inspect_storage(&temporary_directory)?;
    println!(
        "Estimated temporary disk: {} ({} bytes); available before operation: {} ({} bytes)",
        human_bytes(estimated_temporary_bytes),
        estimated_temporary_bytes,
        human_bytes(space.available_bytes),
        space.available_bytes
    );
    let job = session.start_create_sorted_working_copy_with_options(
        BTreeMap::new(),
        BTreeMap::new(),
        spec,
        &destination,
        quarry_core::SortOptions {
            temporary_directory: Some(&temporary_directory),
            source_index: Some(&source_index),
            threads,
            memory_budget_bytes,
        },
    )?;
    let (outcome, progress, cancellation_requested_at) =
        wait_for_sort(job, cancel_after_bytes, Duration::from_millis(1))?;
    let sort_peak_rss = peak_rss_bytes();
    let sort_current_rss = current_rss_bytes();
    let source_size_after = std::fs::metadata(session.path())?.len();
    if source_size_after != source_size_before {
        return Err("source file size changed during sort".into());
    }
    let (outcome_label, published_bytes, validation, output_hash) = match &outcome {
        SortOutcome::Complete(summary) => {
            let output_size = std::fs::metadata(&summary.destination)?.len();
            if summary.destination != destination
                || summary.rows_sorted != progress.rows_sorted
                || summary.runs_created != progress.runs_created
                || summary.bytes_written != progress.bytes_written
                || summary.peak_temporary_bytes != progress.peak_temporary_bytes
                || summary.merge_passes != progress.merge_passes
                || summary.header_rows != progress.header_rows
                // Final time also includes publication after the ready-progress sample.
                || summary.elapsed < progress.elapsed
                || output_size != summary.bytes_written
            {
                return Err("published output does not match sort progress".into());
            }
            let validation = validate_sorted_output_with_threads(
                &session,
                &source_index,
                &summary.destination,
                spec,
                summary.output_index.clone(),
                threads,
            )?;
            if validation.data_rows != summary.rows_sorted
                || summary.header_rows != u64::from(session.dialect.has_header)
            {
                return Err("sort summary does not preserve exact row/header counts".into());
            }
            validate_sort_completion_evidence(
                summary.record_multiset_verified,
                summary.stable_ties_verified,
            )?;
            (
                "complete",
                Some(output_size),
                Some(validation),
                Some(fnv1a64_file(&summary.destination)?),
            )
        }
        SortOutcome::Cancelled => {
            if destination.exists() {
                return Err("cancelled sort published a destination file".into());
            }
            ("cancelled", None, None, None)
        }
    };
    let source_hash = fnv1a64_file(session.path())?;
    let completion_evidence = matches!(&outcome, SortOutcome::Complete(_));
    let artifact_permissions =
        sort_artifact_permissions(published_bytes.map(|_| destination.as_path()))?;

    println!("Quarry guarded sort validation artifact\n");
    println!("Source: {}", session.path().display());
    println!(
        "Source size: {} ({} bytes)",
        human_bytes(source_size_before),
        source_size_before
    );
    println!("Destination: {}", destination.display());
    println!("Artifact permissions: {artifact_permissions}");
    println!(
        "Delimiter: {}",
        display_delimiter(session.dialect.delimiter)
    );
    println!(
        "Header: {}",
        if session.dialect.has_header {
            "first row"
        } else {
            "none"
        }
    );
    println!("Cache state: {cache_state}");
    if mode.uses_column() {
        println!("Sort column: {column}");
    }
    println!(
        "Sort mode: {}",
        match mode {
            SortMode::Text => "text",
            SortMode::Natural => "natural",
            SortMode::Number => "number",
            SortMode::DateTime { .. } => "date",
            SortMode::CharacterCount => "characters",
            SortMode::WordCount => "words",
            SortMode::Shuffle { .. } => "shuffle",
            SortMode::Reverse => "reverse",
        }
    );
    if mode.uses_column() {
        println!(
            "Sort order: {}",
            match direction {
                SortDirection::Ascending => "ascending",
                SortDirection::Descending => "descending",
            }
        );
    }
    if let SortMode::Shuffle { seed } = mode {
        println!("Shuffle seed: {seed}");
    }
    if let SortMode::DateTime { format } = mode {
        println!("Date/time format: {}", format.cli_name());
    }
    println!(
        "Estimated temporary disk: {} ({} bytes)",
        human_bytes(estimated_temporary_bytes),
        estimated_temporary_bytes
    );
    println!(
        "Peak temporary disk: {} ({} bytes)",
        human_bytes(progress.peak_temporary_bytes),
        progress.peak_temporary_bytes
    );
    println!("Outcome: {outcome_label}");
    println!(
        "Sort preparation bytes scanned: {}",
        progress.preparation_bytes_scanned
    );
    println!("Rows sorted: {}", progress.rows_sorted);
    println!("Header rows: {}", progress.header_rows);
    println!("Sorted runs created: {}", progress.runs_created);
    println!("Merge passes: {}", progress.merge_passes);
    println!("Sort workers: {}", progress.effective_workers);
    if let SortOutcome::Complete(summary) = &outcome {
        println!(
            "In-memory fast path: {}",
            if summary.in_memory_fast_path {
                "yes"
            } else {
                "no"
            }
        );
    }
    println!(
        "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
        human_bytes(progress.bytes_scanned),
        progress.bytes_scanned,
        human_bytes(progress.total_bytes),
        progress.total_bytes
    );
    println!(
        "Output bytes written: {} ({} bytes)",
        human_bytes(progress.bytes_written),
        progress.bytes_written
    );
    let elapsed = match &outcome {
        SortOutcome::Complete(summary) => summary.elapsed,
        SortOutcome::Cancelled => progress.elapsed,
    };
    println!("Sort wall time: {:.3} s", elapsed.as_secs_f64());
    println!("Source size unchanged: yes ({source_size_after} bytes)");
    println!("Source FNV-1a 64: {source_hash:016x}");
    println!(
        "Destination published: {}",
        if published_bytes.is_some() {
            "yes"
        } else {
            "no"
        }
    );
    if let Some(bytes) = published_bytes {
        println!("Published size: {} ({bytes} bytes)", human_bytes(bytes));
    }
    if let Some(hash) = output_hash {
        println!("Output FNV-1a 64: {hash:016x}");
    }
    if let Some(validation) = validation {
        if let Some(elapsed) = validation.index_handoff_elapsed {
            println!("Completed output index available: yes");
            println!(
                "Output open and index adoption: {:.3} ms",
                elapsed.as_secs_f64() * 1000.0
            );
            println!(
                "Adopted index rows: {} (including header)",
                source_index.indexed_rows()
            );
            println!(
                "Adopted index first/middle/last samples: {} verified against independent index",
                validation.index_handoff_sample_rows
            );
        } else {
            println!("Completed output index available: no (independent indexing fallback)");
        }
        println!(
            "Exact data row count preserved: yes ({})",
            validation.data_rows
        );
        if let Some(header_bytes) = validation.header_bytes {
            println!("Exact raw header preserved: yes ({header_bytes} bytes)");
        } else {
            println!("Exact raw header preserved: n/a (headerless source)");
        }
        println!(
            "Validation index and reads: {:.3} s",
            validation.elapsed.as_secs_f64()
        );
    }
    if completion_evidence {
        println!("Bounded record multiset evidence: verified (dual fingerprint)");
        println!("Stable equal-key order evidence: verified (source ordinals)");
    }
    if let Some(requested_at) = cancellation_requested_at {
        println!(
            "Cancellation requested after: {} ({} bytes)",
            human_bytes(requested_at),
            requested_at
        );
    }
    if let Some(latency) = progress.cancellation_latency {
        println!(
            "Cancellation latency: {:.3} ms",
            latency.as_secs_f64() * 1000.0
        );
    }
    println!(
        "Current process memory after sort: {}",
        optional_bytes(sort_current_rss)
    );
    println!(
        "Peak process RSS through sort: {}",
        optional_bytes(sort_peak_rss)
    );
    Ok(())
}

fn parse_sort_direction(value: &str) -> CliResult<SortDirection> {
    match value {
        "asc" => Ok(SortDirection::Ascending),
        "desc" => Ok(SortDirection::Descending),
        _ => Err("--order must be asc or desc".into()),
    }
}

fn parse_header_mode(value: &str) -> CliResult<HeaderMode> {
    match value {
        "auto" => Ok(HeaderMode::Auto),
        "first-row" => Ok(HeaderMode::FirstRow),
        "none" => Ok(HeaderMode::NoHeader),
        _ => Err("--header must be auto, first-row, or none".into()),
    }
}

fn validate_sort_completion_evidence(
    record_multiset_verified: bool,
    stable_ties_verified: bool,
) -> CliResult<()> {
    if !record_multiset_verified {
        return Err("sort did not verify record multiset preservation".into());
    }
    if !stable_ties_verified {
        return Err("sort did not verify stable equal-key ordering".into());
    }
    Ok(())
}

fn wait_for_sort(
    job: SortJob,
    cancel_after_bytes: Option<u64>,
    poll_interval: Duration,
) -> CliResult<SortRun> {
    let mut cancellation = None;
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if cancellation.is_none()
            && cancel_after_bytes.is_some_and(|threshold| progress.bytes_scanned >= threshold)
        {
            job.cancel();
            cancellation = Some(progress.bytes_scanned);
        }
        thread::sleep(poll_interval);
    }

    let progress = job.progress();
    let outcome = job.wait()?;
    if cancel_after_bytes.is_some() && cancellation.is_none() {
        return Err("sort finished before cancellation threshold".into());
    }
    if cancel_after_bytes.is_some() && !matches!(&outcome, SortOutcome::Cancelled) {
        return Err("sort completed before cancellation took effect".into());
    }
    if cancel_after_bytes.is_some()
        && (!progress.cancelled || progress.cancellation_latency.is_none())
    {
        return Err("sort did not report completed cancellation metrics".into());
    }
    if cancel_after_bytes.is_some() && progress.bytes_scanned >= progress.total_bytes {
        return Err("sort reached end of file before cancellation took effect".into());
    }
    Ok((outcome, progress, cancellation))
}

struct SortValidation {
    data_rows: u64,
    header_bytes: Option<u64>,
    elapsed: Duration,
    index_handoff_elapsed: Option<Duration>,
    index_handoff_sample_rows: usize,
}

fn sort_artifact_permissions(path: Option<&Path>) -> CliResult<String> {
    let Some(path) = path else {
        return Ok("n/a (not published)".to_owned());
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
        Ok(format!("{mode:04o} (observed Unix mode)"))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok("n/a (Unix mode unavailable)".to_owned())
    }
}

#[cfg(test)]
fn validate_sorted_output(
    source: &Session,
    source_index: &StructuralIndex,
    destination: &Path,
    spec: SortSpec,
    completed_index: Option<CompletedIndex>,
) -> CliResult<SortValidation> {
    validate_sorted_output_with_threads(
        source,
        source_index,
        destination,
        spec,
        completed_index,
        None,
    )
}

fn validate_sorted_output_with_threads(
    source: &Session,
    source_index: &StructuralIndex,
    destination: &Path,
    spec: SortSpec,
    completed_index: Option<CompletedIndex>,
    threads: Option<usize>,
) -> CliResult<SortValidation> {
    const VALIDATION_ROWS: usize = 1_000;

    let handoff_started = Instant::now();
    let output = Session::open_with_encoding(
        destination,
        OpenOptions {
            rows: 1,
            delimiter: Some(source.dialect.delimiter),
            header_mode: if source.dialect.has_header {
                HeaderMode::FirstRow
            } else {
                HeaderMode::NoHeader
            },
            ..OpenOptions::default()
        },
        Some(source.encoding()),
    )?;
    let adopted_index = completed_index
        .map(|index| output.adopt_completed_index(index))
        .transpose()?;
    let index_handoff_elapsed = adopted_index.as_ref().map(|_| handoff_started.elapsed());
    let started = Instant::now();
    let output_index = output
        .start_indexing_with_options(
            IndexConfig::default(),
            threads,
            IndexCacheConfig::disabled(),
        )?
        .wait()?;
    if output_index.indexed_rows() != source_index.indexed_rows() {
        return Err("sorted output record count changed".into());
    }
    let header_bytes = compare_raw_headers(
        source.path(),
        source,
        source_index,
        destination,
        &output,
        &output_index,
    )?;

    let data_start = u64::from(source.dialect.has_header);
    let mut index_handoff_sample_rows = 0;
    if let Some(index) = adopted_index {
        if index.indexed_rows() != output_index.indexed_rows()
            || index.indexed_bytes() != output_index.indexed_bytes()
        {
            return Err("adopted output index counts differ from independent index".into());
        }
        let data_rows = index.indexed_rows().saturating_sub(data_start);
        if data_rows > 0 {
            let positions = BTreeSet::from([
                data_start,
                data_start + (data_rows - 1) / 2,
                data_start + data_rows - 1,
            ]);
            for position in positions {
                let adopted = output.read_rows(&index, position, 1)?;
                let independent = output.read_rows(&output_index, position, 1)?;
                if adopted.len() != 1 || adopted != independent {
                    return Err("adopted output index sample differs from independent index".into());
                }
                index_handoff_sample_rows += 1;
            }
        }
    }
    let mut next_row = data_start;
    let mut previous_key: Option<Vec<u8>> = None;
    while next_row < output_index.indexed_rows() {
        let remaining = output_index.indexed_rows() - next_row;
        let rows = output.read_rows(
            &output_index,
            next_row,
            remaining.min(VALIDATION_ROWS as u64) as usize,
        )?;
        if rows.is_empty() {
            return Err("sorted output validation row is missing".into());
        }
        if spec.mode == SortMode::Reverse {
            let source_start =
                source_index.indexed_rows() - (next_row - data_start) - rows.len() as u64;
            let original = source.read_rows(source_index, source_start, rows.len())?;
            if original.len() != rows.len()
                || rows
                    .iter()
                    .zip(original.iter().rev())
                    .any(|(left, right)| left.fields != right.fields)
            {
                return Err("reversed output does not match source row order".into());
            }
        }
        for row in &rows {
            if !spec.mode.uses_column() {
                continue;
            }
            let key = spec.key(
                row.fields
                    .get(spec.column)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                0,
            )?;
            if previous_key
                .as_ref()
                .is_some_and(|previous| match spec.direction {
                    SortDirection::Ascending => previous > &key,
                    SortDirection::Descending => previous < &key,
                })
            {
                return Err("sorted output is out of order".into());
            }
            previous_key = Some(key);
        }
        next_row += rows.len() as u64;
    }
    Ok(SortValidation {
        data_rows: next_row - data_start,
        header_bytes,
        elapsed: started.elapsed(),
        index_handoff_elapsed,
        index_handoff_sample_rows,
    })
}

fn compare_raw_headers(
    source_path: &Path,
    source: &Session,
    source_index: &StructuralIndex,
    destination_path: &Path,
    destination: &Session,
    destination_index: &StructuralIndex,
) -> CliResult<Option<u64>> {
    let source_end = raw_header_end(source, source_index)?;
    let destination_end = raw_header_end(destination, destination_index)?;
    let (Some(source_end), Some(destination_end)) = (source_end, destination_end) else {
        return if source_end.is_none() && destination_end.is_none() {
            Ok(None)
        } else {
            Err("sorted output raw header changed".into())
        };
    };
    if source_end != destination_end {
        return Err("sorted output raw header changed".into());
    }

    let mut source_file = File::open(source_path)?;
    let mut destination_file = File::open(destination_path)?;
    let mut source_buffer = [0_u8; RAW_HEADER_COMPARE_BUFFER_BYTES];
    let mut destination_buffer = [0_u8; RAW_HEADER_COMPARE_BUFFER_BYTES];
    let mut remaining = source_end;
    while remaining > 0 {
        let length = usize::try_from(remaining.min(RAW_HEADER_COMPARE_BUFFER_BYTES as u64))?;
        source_file.read_exact(&mut source_buffer[..length])?;
        destination_file.read_exact(&mut destination_buffer[..length])?;
        if source_buffer[..length] != destination_buffer[..length] {
            return Err("sorted output raw header changed".into());
        }
        remaining -= length as u64;
    }
    Ok(Some(source_end))
}

fn raw_header_end(session: &Session, index: &StructuralIndex) -> CliResult<Option<u64>> {
    if !session.dialect.has_header {
        return Ok(None);
    }
    let rows = session.read_rows(index, 0, 2)?;
    if rows.is_empty() {
        return Err("headered source does not contain a header row".into());
    }
    let end = rows.get(1).map_or(session.file_size, |row| row.offset);
    Ok(Some(end))
}

fn fnv1a64_file(path: &Path) -> CliResult<u64> {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut file = File::open(path)?;
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut hash = OFFSET;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hash);
        }
        for byte in &buffer[..read] {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
}

fn transform_save_as_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut path = None;
    let mut destination = None;
    let mut requested = None;
    let mut output_headers = Vec::new();
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--output" => destination = Some(PathBuf::from(value(&args, &mut cursor, "--output")?)),
            "--split" => {
                if requested.is_some() {
                    return Err(
                        "transform-save-as requires exactly one --split, --split-auto, or --join"
                            .into(),
                    );
                }
                let operands = args
                    .get(cursor + 1..cursor + 4)
                    .ok_or("--split requires COLUMN SEPARATOR OUTPUT_COUNT")?;
                let source_column = operands[0].parse::<usize>()?;
                let output_count = operands[2].parse::<usize>()?;
                if source_column == 0 {
                    return Err("split column must be at least 1".into());
                }
                if operands[1].is_empty() {
                    return Err("split separator must not be empty".into());
                }
                if output_count < 2 {
                    return Err("split output count must be at least 2".into());
                }
                if source_column > MAX_TRANSFORMATION_COLUMNS
                    || output_count > MAX_TRANSFORMATION_COLUMNS
                {
                    return Err("split columns exceed the supported limit".into());
                }
                requested = Some(RequestedColumnTransformation::Split {
                    source_column: source_column - 1,
                    separator: operands[1].as_bytes().to_vec(),
                    output_count,
                });
                cursor += 3;
            }
            "--split-auto" => {
                if requested.is_some() {
                    return Err(
                        "transform-save-as requires exactly one --split, --split-auto, or --join"
                            .into(),
                    );
                }
                let operands = args
                    .get(cursor + 1..cursor + 3)
                    .ok_or("--split-auto requires COLUMN SEPARATOR")?;
                let source_column = operands[0].parse::<usize>()?;
                if source_column == 0 {
                    return Err("split column must be at least 1".into());
                }
                if operands[1].is_empty() {
                    return Err("split separator must not be empty".into());
                }
                if source_column > MAX_TRANSFORMATION_COLUMNS {
                    return Err("split columns exceed the supported limit".into());
                }
                requested = Some(RequestedColumnTransformation::SplitAuto {
                    source_column: source_column - 1,
                    separator: operands[1].as_bytes().to_vec(),
                });
                cursor += 2;
            }
            "--join" => {
                if requested.is_some() {
                    return Err(
                        "transform-save-as requires exactly one --split, --split-auto, or --join"
                            .into(),
                    );
                }
                let operands = args
                    .get(cursor + 1..cursor + 3)
                    .ok_or("--join requires COLUMNS SEPARATOR")?;
                requested = Some(RequestedColumnTransformation::Join {
                    source_columns: parse_join_columns(&operands[0])?,
                    separator: operands[1].as_bytes().to_vec(),
                });
                cursor += 2;
            }
            "--output-header" => output_headers.push(
                value(&args, &mut cursor, "--output-header")?
                    .as_bytes()
                    .to_vec(),
            ),
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument if path.is_none() => path = Some(PathBuf::from(argument)),
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("transform-save-as requires a file path")?;
    let destination = destination.ok_or("transform-save-as requires --output")?;
    let mut requested = requested
        .ok_or("transform-save-as requires exactly one --split, --split-auto, or --join")?;
    if cancel_after_bytes == Some(0) {
        return Err("cancel-after-bytes must be non-zero".into());
    }

    reject_compressed_output(&destination)?;
    reject_compressed_input(&path, "transform-save-as")?;
    let session = Session::open_with_encoding(&path, OpenOptions::default(), encoding)?;
    if cancel_after_bytes.is_some_and(|bytes| bytes >= session.file_size) {
        return Err("cancel-after-bytes must be less than file size".into());
    }
    let mut split_analysis = None;
    let mut auto_split = false;
    let mut auto_source_header = None;
    if let RequestedColumnTransformation::SplitAuto {
        source_column,
        separator,
    } = &requested
    {
        let source_column = *source_column;
        let separator = separator.clone();
        let source_width = session
            .first_rows
            .iter()
            .map(|row| row.fields.len())
            .max()
            .unwrap_or_default()
            .max(source_column + 1);
        let max_pieces = MAX_TRANSFORMATION_COLUMNS
            .saturating_sub(source_width)
            .saturating_add(1);
        if max_pieces < 2 {
            return Err("splitting would exceed the supported column limit".into());
        }
        let job = session.start_analyze_split(
            BTreeMap::new(),
            source_column,
            separator.clone(),
            max_pieces,
        )?;
        let (outcome, progress) = wait_for_split_analysis(job)?;
        let summary = match outcome {
            SplitAnalysisOutcome::Complete(summary) if summary.max_pieces >= 2 => summary,
            SplitAnalysisOutcome::Complete(_) => {
                return Err("split separator was not found in the selected column".into());
            }
            SplitAnalysisOutcome::Cancelled => {
                return Err("split analysis was cancelled".into());
            }
        };
        auto_source_header = session.dialect.has_header.then(|| {
            session
                .first_rows
                .first()
                .and_then(|row| row.fields.get(source_column))
                .cloned()
                .unwrap_or_default()
        });
        requested = RequestedColumnTransformation::Split {
            source_column,
            separator,
            output_count: summary.max_pieces,
        };
        split_analysis = Some((progress, summary.rows_scanned, summary.max_pieces));
        auto_split = true;
    }
    let transformation = if auto_split && output_headers.is_empty() {
        let RequestedColumnTransformation::Split {
            source_column,
            separator,
            output_count,
        } = &requested
        else {
            unreachable!("auto split resolves to an explicit split")
        };
        ColumnTransformation::split_with_blank_headers(
            *source_column,
            separator.clone(),
            *output_count,
            auto_source_header,
        )?
    } else {
        resolve_column_transformation(&requested, output_headers, session.dialect.has_header)?
    };
    let source_size_before = session.file_size;
    let job = session.start_save_as_with_transformation(
        BTreeMap::new(),
        BTreeMap::new(),
        transformation.clone(),
        &destination,
    )?;
    let (outcome, progress, cancellation) =
        wait_for_save_as(job, cancel_after_bytes, Duration::from_millis(1))?;
    let source_size_after = std::fs::metadata(session.path())?.len();
    if source_size_after != source_size_before {
        return Err("source file size changed during Save As".into());
    }
    let save_peak_rss = peak_rss_bytes();
    let save_current_rss = current_rss_bytes();

    let (outcome_label, published_bytes, validated_rows, validation_elapsed) = match &outcome {
        SaveAsOutcome::Complete(summary) => {
            let output_size = std::fs::metadata(&summary.destination)?.len();
            if summary.bytes_written != progress.bytes_written
                || output_size != summary.bytes_written
            {
                return Err("published output does not match Save As progress".into());
            }
            let (sample_rows, total_data_rows, validation_elapsed) =
                validate_saved_transformation_with_threads(
                    &session,
                    &summary.destination,
                    &transformation,
                    threads,
                )?;
            (
                "complete",
                Some(output_size),
                Some((sample_rows, total_data_rows)),
                Some(validation_elapsed),
            )
        }
        SaveAsOutcome::Cancelled => {
            if destination.exists() {
                return Err("cancelled Save As published a destination file".into());
            }
            ("cancelled", None, None, None)
        }
    };

    println!("Quarry structural transformation Save As benchmark\n");
    println!("Source: {}", session.path().display());
    println!(
        "Source size: {} ({} bytes)",
        human_bytes(source_size_before),
        source_size_before
    );
    println!("Destination: {}", destination.display());
    println!(
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("Save As cache state: {cache_state}");
    if let Some((analysis, rows_scanned, output_count)) = split_analysis {
        println!("Split width: full-file analysis");
        println!(
            "Split analysis bytes scanned: {} ({} bytes)",
            human_bytes(analysis.bytes_scanned),
            analysis.bytes_scanned
        );
        println!("Split analysis rows scanned: {rows_scanned}");
        println!("Discovered output columns: {output_count}");
        println!(
            "Split analysis time: {:.3} s",
            analysis.elapsed.as_secs_f64()
        );
        println!(
            "Split analysis throughput: {}/s",
            human_bytes(rate(analysis.bytes_scanned, analysis.elapsed))
        );
    }
    match &requested {
        RequestedColumnTransformation::Split {
            source_column,
            separator,
            output_count,
        } => {
            println!("Transformation: split");
            println!("Source column: {}", source_column + 1);
            println!("Separator: {}", render_field(separator));
            println!("Output columns: {output_count}");
        }
        RequestedColumnTransformation::Join {
            source_columns,
            separator,
        } => {
            println!("Transformation: join");
            println!(
                "Source columns: {}",
                source_columns
                    .iter()
                    .map(|column| (column + 1).to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            );
            println!("Separator: {}", render_field(separator));
        }
        RequestedColumnTransformation::SplitAuto { .. } => {
            unreachable!("auto split resolves before reporting")
        }
    }
    println!("Outcome: {outcome_label}");
    println!(
        "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
        human_bytes(progress.bytes_scanned),
        progress.bytes_scanned,
        human_bytes(progress.total_bytes),
        progress.total_bytes
    );
    println!(
        "Output bytes written: {} ({} bytes)",
        human_bytes(progress.bytes_written),
        progress.bytes_written
    );
    println!("Save As time: {:.3} s", progress.elapsed.as_secs_f64());
    println!(
        "Scan throughput: {}/s",
        human_bytes(rate(progress.bytes_scanned, progress.elapsed))
    );
    println!(
        "Output throughput: {}/s",
        human_bytes(rate(progress.bytes_written, progress.elapsed))
    );
    println!("Source size unchanged: yes ({source_size_after} bytes)");
    println!(
        "Destination published: {}",
        if published_bytes.is_some() {
            "yes"
        } else {
            "no"
        }
    );
    if let Some(bytes) = published_bytes {
        println!("Published size: {} ({bytes} bytes)", human_bytes(bytes));
    }
    if let (Some((samples, total_rows)), Some(elapsed)) = (validated_rows, validation_elapsed) {
        println!(
            "Validated transformed sample rows: {samples} (first, middle, and final of {total_rows} data rows)"
        );
        if session.dialect.has_header {
            println!("Validated transformed header and output column count: yes");
        } else if total_rows > 0 {
            println!("Validated sampled output column counts: yes");
        }
        println!(
            "Validation indexes and reads: {:.3} s",
            elapsed.as_secs_f64()
        );
    }
    if let Some((requested_at, latency)) = cancellation {
        println!(
            "Cancellation requested after: {} ({} bytes)",
            human_bytes(requested_at),
            requested_at
        );
        println!(
            "Poll-inclusive cancellation latency: {:.3} ms",
            latency.as_secs_f64() * 1000.0
        );
    }
    println!(
        "Current process memory after Save As: {}",
        optional_bytes(save_current_rss)
    );
    println!(
        "Peak process memory through Save As: {}",
        optional_bytes(save_peak_rss)
    );
    Ok(())
}

fn parse_join_columns(value: &str) -> CliResult<Vec<usize>> {
    let mut columns = Vec::new();
    let mut seen = BTreeSet::new();
    for value in value.split(',') {
        let column = value.parse::<usize>()?;
        if column == 0 {
            return Err("join columns must be at least 1".into());
        }
        if column > MAX_TRANSFORMATION_COLUMNS || columns.len() == MAX_TRANSFORMATION_COLUMNS {
            return Err("join columns exceed the supported limit".into());
        }
        let column = column - 1;
        if !seen.insert(column) {
            return Err("join columns must be unique".into());
        }
        columns.push(column);
    }
    if columns.len() < 2 {
        return Err("join requires at least two columns".into());
    }
    Ok(columns)
}

fn resolve_column_transformation(
    requested: &RequestedColumnTransformation,
    output_headers: Vec<Vec<u8>>,
    has_header: bool,
) -> CliResult<ColumnTransformation> {
    if !has_header && !output_headers.is_empty() {
        return Err("output headers require a source header row".into());
    }
    match requested {
        RequestedColumnTransformation::Split {
            source_column,
            separator,
            output_count,
        } => {
            if has_header && output_headers.len() != *output_count {
                return Err(format!(
                    "split requires exactly {output_count} --output-header values"
                )
                .into());
            }
            Ok(ColumnTransformation::Split {
                source_column: *source_column,
                separator: separator.clone(),
                output_count: *output_count,
                output_headers: has_header.then_some(output_headers),
            })
        }
        RequestedColumnTransformation::Join {
            source_columns,
            separator,
        } => {
            if has_header && output_headers.len() != 1 {
                return Err("join requires exactly one --output-header value".into());
            }
            Ok(ColumnTransformation::Join {
                source_columns: source_columns.clone(),
                separator: separator.clone(),
                output_header: has_header.then(|| output_headers.into_iter().next().unwrap()),
            })
        }
        RequestedColumnTransformation::SplitAuto { .. } => {
            unreachable!("auto split resolves before transformation")
        }
    }
}

fn wait_for_split_analysis(
    job: SplitAnalysisJob,
) -> CliResult<(SplitAnalysisOutcome, SplitAnalysisProgress)> {
    while !job.progress().done {
        thread::sleep(Duration::from_millis(1));
    }
    let progress = job.progress();
    Ok((job.wait()?, progress))
}

#[cfg(test)]
fn validate_saved_transformation(
    source: &Session,
    destination: &Path,
    transformation: &ColumnTransformation,
) -> CliResult<(usize, u64, Duration)> {
    validate_saved_transformation_with_threads(source, destination, transformation, None)
}

fn validate_saved_transformation_with_threads(
    source: &Session,
    destination: &Path,
    transformation: &ColumnTransformation,
    threads: Option<usize>,
) -> CliResult<(usize, u64, Duration)> {
    let started = Instant::now();
    let output = Session::open_with_encoding(
        destination,
        OpenOptions {
            rows: 1,
            delimiter: Some(source.dialect.delimiter),
            header_mode: if source.dialect.has_header {
                HeaderMode::FirstRow
            } else {
                HeaderMode::NoHeader
            },
            ..OpenOptions::default()
        },
        Some(source.encoding()),
    )?;
    let source_index = source
        .start_indexing_with_options(
            IndexConfig::default(),
            threads,
            IndexCacheConfig::disabled(),
        )?
        .wait()?;
    let output_index = output
        .start_indexing_with_options(
            IndexConfig::default(),
            threads,
            IndexCacheConfig::disabled(),
        )?
        .wait()?;
    if output_index.indexed_rows() != source_index.indexed_rows() {
        return Err("transformed output record count changed".into());
    }

    if source.dialect.has_header {
        let source_header = source
            .first_rows
            .first()
            .ok_or("source sample is missing its header")?;
        let output_header = output
            .first_rows
            .first()
            .ok_or("transformed output is missing its header")?;
        let expected_header = transformation.transform_header_fields(&source_header.fields)?;
        if output_header.fields != expected_header {
            return Err("transformed output header failed read-back validation".into());
        }
    }

    let data_start = u64::from(source.dialect.has_header);
    let total_data_rows = source_index.indexed_rows().saturating_sub(data_start);
    let mut sample_rows = Vec::new();
    if total_data_rows > 0 {
        sample_rows.extend([
            data_start,
            data_start + (total_data_rows - 1) / 2,
            data_start + total_data_rows - 1,
        ]);
        sample_rows.sort_unstable();
        sample_rows.dedup();
    }
    for &record_row in &sample_rows {
        let source_row = source
            .read_rows(&source_index, record_row, 1)?
            .into_iter()
            .next()
            .ok_or("source validation row is missing")?;
        let output_row = output
            .read_rows(&output_index, record_row, 1)?
            .into_iter()
            .next()
            .ok_or("transformed output validation row is missing")?;
        if output_row.fields != transformation.transform_fields(&source_row.fields)? {
            return Err(format!(
                "transformed output data row {} failed read-back validation",
                physical_to_data_row(record_row, source.dialect.has_header)
            )
            .into());
        }
    }
    Ok((sample_rows.len(), total_data_rows, started.elapsed()))
}

fn wait_for_save_as(
    job: SaveAsJob,
    cancel_after_bytes: Option<u64>,
    poll_interval: Duration,
) -> CliResult<SaveAsRun> {
    let mut cancellation = None;
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if cancellation.is_none()
            && cancel_after_bytes.is_some_and(|threshold| progress.bytes_scanned >= threshold)
        {
            let started = Instant::now();
            job.cancel();
            cancellation = Some((progress.bytes_scanned, started));
        }
        if interrupt::requested() {
            job.cancel();
        }
        thread::sleep(poll_interval);
    }

    let progress = job.progress();
    let outcome = job.wait()?;
    interrupt::check()?;
    let cancellation = cancellation.map(|(bytes, started)| (bytes, started.elapsed()));
    if cancel_after_bytes.is_some() && cancellation.is_none() {
        return Err("Save As finished before cancellation threshold".into());
    }
    if cancel_after_bytes.is_some() && !matches!(&outcome, SaveAsOutcome::Cancelled) {
        return Err("Save As completed before cancellation took effect".into());
    }
    if cancel_after_bytes.is_some() && progress.bytes_scanned >= progress.total_bytes {
        return Err("Save As reached end of file before cancellation took effect".into());
    }
    Ok((outcome, progress, cancellation))
}

fn wait_for_replace_all(
    job: ReplaceAllJob,
    cancel_after_bytes: Option<u64>,
    poll_interval: Duration,
) -> CliResult<ReplaceAllRun> {
    let mut cancellation = None;
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if cancellation.is_none()
            && cancel_after_bytes.is_some_and(|threshold| progress.bytes_scanned >= threshold)
        {
            let started = Instant::now();
            job.cancel();
            cancellation = Some((progress.bytes_scanned, started));
        }
        thread::sleep(poll_interval);
    }

    let progress = job.progress();
    if cancel_after_bytes.is_some() && cancellation.is_none() {
        job.cancel();
        let _ = job.wait()?;
        return Err("Replace All finished before cancellation threshold".into());
    }
    let outcome = job.wait()?;
    let cancellation = cancellation.map(|(bytes, started)| (bytes, started.elapsed()));
    if cancel_after_bytes.is_some() && !matches!(&outcome, ReplaceAllOutcome::Cancelled) {
        return Err("Replace All completed before cancellation took effect".into());
    }
    if cancel_after_bytes.is_some() && progress.bytes_scanned >= progress.total_bytes {
        return Err("Replace All reached end of file before cancellation took effect".into());
    }
    Ok((outcome, progress, cancellation))
}

fn validate_saved_edits_with_threads(
    destination: &Path,
    cell_edits: &BTreeMap<(u64, usize), Vec<u8>>,
    dialect: Dialect,
    encoding: Encoding,
    threads: Option<usize>,
) -> CliResult<Duration> {
    let started = Instant::now();
    let session = Session::open_with_encoding(
        destination,
        OpenOptions {
            delimiter: Some(dialect.delimiter),
            header_mode: if dialect.has_header {
                HeaderMode::FirstRow
            } else {
                HeaderMode::NoHeader
            },
            ..OpenOptions::default()
        },
        Some(encoding),
    )?;
    let index = session
        .start_indexing_with_options(
            IndexConfig::default(),
            threads,
            IndexCacheConfig::disabled(),
        )?
        .wait()?;
    let mut current_row = None;
    let mut row = None;
    for (&(record_row, column), expected) in cell_edits {
        if current_row != Some(record_row) {
            row = session.read_rows(&index, record_row, 1)?.into_iter().next();
            current_row = Some(record_row);
        }
        let actual = row
            .as_ref()
            .and_then(|row| row.fields.get(column))
            .ok_or("saved edit position is out of range")?;
        if actual != expected {
            return Err(format!(
                "saved data row {}, column {} does not contain the requested value",
                physical_to_data_row(record_row, session.dialect.has_header),
                column + 1
            )
            .into());
        }
    }
    Ok(started.elapsed())
}

#[derive(Clone, Copy)]
struct FilterLocation {
    match_ordinal: u64,
    row: u64,
    record_offset: u64,
}

#[derive(Default)]
struct FilterSamples {
    first: Option<FilterLocation>,
    last: Option<FilterLocation>,
    rows_read: usize,
    checksum: u64,
    elapsed: Duration,
}

fn sample_filtered_rows(session: &Session, index: &FilterIndex) -> CliResult<FilterSamples> {
    let matches = index.matches_found();
    if matches == 0 {
        return Ok(FilterSamples::default());
    }

    let mut starts = [
        0,
        matches / 2,
        matches.saturating_sub(FILTER_SAMPLE_ROWS as u64),
    ];
    starts.sort_unstable();
    let started = Instant::now();
    let mut samples = FilterSamples::default();
    let mut sampled_until = 0_u64;
    for start in starts {
        let start = start.max(sampled_until);
        if start >= matches {
            continue;
        }
        let end = start.saturating_add(FILTER_SAMPLE_ROWS as u64).min(matches);
        let count = usize::try_from(end - start)?;
        for found in session.read_filtered_rows(index, start, count)? {
            record_filter_sample(&mut samples, &found);
        }
        sampled_until = end;
    }
    samples.elapsed = started.elapsed();
    Ok(samples)
}

fn record_filter_sample(samples: &mut FilterSamples, found: &FilterMatch) {
    let location = FilterLocation {
        match_ordinal: found.match_ordinal,
        row: found.row,
        record_offset: found.record_offset,
    };
    samples.first.get_or_insert(location);
    samples.last = Some(location);
    samples.rows_read += 1;
    samples.checksum = samples
        .checksum
        .rotate_left(7)
        .wrapping_add(found.match_ordinal)
        ^ found.row.rotate_left(17)
        ^ found.record_offset;
    for field in &found.fields {
        for &byte in field {
            samples.checksum = samples.checksum.wrapping_mul(1_099_511_628_211) ^ u64::from(byte);
        }
    }
}

fn search_command(args: Vec<String>) -> CliResult<()> {
    let mut stdout = std::io::stdout().lock();
    search_command_to_writer(args, &mut stdout)
}

fn search_command_to_writer(args: Vec<String>, out: &mut dyn Write) -> CliResult<()> {
    let mut encoding = None;
    let mut path = None;
    let mut query = None;
    let mut mode = SearchMode::Literal;
    let mut case_sensitivity = CaseSensitivity::Sensitive;
    let mut start_row = 1_u64;
    let mut start_column = 1_usize;
    let mut cancel_after_bytes = None;
    let mut cache_state = "unknown".to_owned();
    let mut threads = None;
    let mut index_cache = IndexCacheConfig::default();
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--query" => query = Some(value(&args, &mut cursor, "--query")?.as_bytes().to_vec()),
            "--regex" => mode = SearchMode::Regex,
            "--ignore-case" => case_sensitivity = CaseSensitivity::Insensitive,
            "--start-row" => start_row = value(&args, &mut cursor, "--start-row")?.parse()?,
            "--start-column" => {
                start_column = value(&args, &mut cursor, "--start-column")?.parse()?
            }
            "--cancel-after-bytes" => {
                cancel_after_bytes =
                    Some(value(&args, &mut cursor, "--cancel-after-bytes")?.parse::<u64>()?)
            }
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--no-index-cache" => index_cache.enabled = false,
            "--index-cache-dir" => {
                index_cache.cache_dir = Some(parse_index_cache_dir(&args, &mut cursor)?);
            }
            "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" => {
                compressed.parse(&args, &mut cursor)?
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            value if path.is_none() => path = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument {value:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("search requires a file path")?;
    let query = query.ok_or("search requires --query")?;
    if query.is_empty() {
        return Err("query must not be empty".into());
    }
    if start_row == 0 || start_column == 0 {
        return Err("start row and column must be at least 1".into());
    }
    if cancel_after_bytes == Some(0) {
        return Err("cancel-after-bytes must be non-zero".into());
    }
    if cache_state == "cold" {
        return Err("search cannot be cold because indexing reads the file first".into());
    }
    if mode == SearchMode::Regex {
        validate_regex(&query, case_sensitivity)?;
    }

    let mut input = open_input(&path, OpenOptions::default(), encoding, &compressed)?;
    let prepared_index = input.index.take();
    let session = &input.session;
    let start = data_search_position(start_row, start_column, session.dialect.has_header)?;
    let index_started = Instant::now();
    let index = match prepared_index {
        Some(index) => index,
        None => session
            .start_indexing_with_options(IndexConfig::default(), threads, index_cache)?
            .wait()?,
    };
    let index_elapsed = index_started.elapsed();
    let search_bytes = session
        .file_size
        .saturating_sub(index.nearest_checkpoint(start.row).offset);
    if cancel_after_bytes.is_some_and(|bytes| bytes >= search_bytes) {
        return Err("cancel-after-bytes must be less than the searchable byte span".into());
    }
    let job = session.start_search_with_mode(
        &index,
        query.clone(),
        start,
        BTreeMap::new(),
        case_sensitivity,
        mode,
        threads,
    )?;
    let (outcome, progress, search_telemetry, cancellation) =
        wait_for_search(job, cancel_after_bytes, Duration::from_millis(1))?;

    writeln!(out, "Quarry search benchmark\n")?;
    input.write_source("File", out)?;
    writeln!(out, "Encoding: {}", session.encoding())?;
    writeln!(
        out,
        "File size: {} ({} bytes)",
        human_bytes(session.file_size),
        session.file_size
    )?;
    writeln!(
        out,
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    )?;
    writeln!(
        out,
        "Search cache state: {cache_state} after indexing prepass"
    )?;
    writeln!(
        out,
        "Mode: {}",
        match mode {
            SearchMode::Literal => "literal",
            SearchMode::Regex => "regex",
        }
    )?;
    writeln!(
        out,
        "Case sensitivity: {}",
        match case_sensitivity {
            CaseSensitivity::Sensitive => "sensitive",
            CaseSensitivity::Insensitive => "insensitive",
        }
    )?;
    writeln!(out, "Query: {}", render_field(&query))?;
    writeln!(out, "Start: data row {start_row}, column {start_column}")?;
    writeln!(out, "Rows indexed: {}", index.indexed_rows())?;
    writeln!(out, "Indexing time: {:.3} s", index_elapsed.as_secs_f64())?;
    let telemetry = index.telemetry();
    writeln!(out, "Engine workers: {}", telemetry.effective_workers)?;
    writeln!(out, "SIMD backend: {}", telemetry.simd_backend)?;
    writeln!(
        out,
        "Search workers: {}",
        search_telemetry.effective_workers
    )?;
    writeln!(
        out,
        "Wasted-work bound: {}",
        human_bytes(search_telemetry.wasted_work_bound_bytes)
    )?;
    let time_label = if matches!(&outcome, SearchOutcome::Match(_)) {
        "Time to first match"
    } else {
        "Search time"
    };
    match outcome {
        SearchOutcome::Match(found) => {
            let data_row = physical_to_data_row(found.row, session.dialect.has_header);
            writeln!(out, "Outcome: match")?;
            writeln!(
                out,
                "Match: data row {data_row}, column {}, record offset {}",
                found.column + 1,
                found.record_offset
            )?;
        }
        SearchOutcome::NotFound => writeln!(out, "Outcome: not found")?,
        SearchOutcome::Cancelled => writeln!(out, "Outcome: cancelled")?,
    }
    writeln!(
        out,
        "Bytes scanned: {} ({} bytes) of {} ({} bytes)",
        human_bytes(progress.bytes_scanned),
        progress.bytes_scanned,
        human_bytes(progress.total_bytes),
        progress.total_bytes
    )?;
    writeln!(out, "Rows scanned: {}", progress.rows_scanned)?;
    writeln!(out, "{time_label}: {:.3} s", progress.elapsed.as_secs_f64())?;
    writeln!(
        out,
        "Search throughput: {}/s",
        human_bytes(rate(progress.bytes_scanned, progress.elapsed))
    )?;
    if let Some((requested_at, latency)) = cancellation {
        writeln!(
            out,
            "Cancellation requested after: {} ({} bytes)",
            human_bytes(requested_at),
            requested_at
        )?;
        writeln!(
            out,
            "Poll-inclusive cancellation latency: {:.3} ms",
            latency.as_secs_f64() * 1000.0
        )?;
    }
    writeln!(
        out,
        "Current process memory: {}",
        optional_bytes(current_rss_bytes())
    )?;
    writeln!(
        out,
        "Peak process memory (index + search): {}",
        optional_bytes(peak_rss_bytes())
    )?;
    Ok(())
}

fn data_search_position(
    data_row: u64,
    column: usize,
    has_header: bool,
) -> CliResult<SearchPosition> {
    let row = data_row
        .checked_sub(1)
        .and_then(|row| row.checked_add(u64::from(has_header)))
        .ok_or("search position is out of range")?;
    let column = column
        .checked_sub(1)
        .ok_or("search position is out of range")?;
    Ok(SearchPosition { row, column })
}

fn physical_to_data_row(row: u64, has_header: bool) -> u64 {
    if has_header {
        row
    } else {
        row.saturating_add(1)
    }
}

fn wait_for_search(
    job: SearchJob,
    cancel_after_bytes: Option<u64>,
    poll_interval: Duration,
) -> CliResult<SearchRun> {
    let mut cancellation = None;
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if cancellation.is_none()
            && cancel_after_bytes.is_some_and(|threshold| progress.bytes_scanned >= threshold)
        {
            let started = Instant::now();
            job.cancel();
            cancellation = Some((progress.bytes_scanned, started));
        }
        if interrupt::requested() {
            job.cancel();
        }
        thread::sleep(poll_interval);
    }

    let progress = job.progress();
    let telemetry = job.telemetry();
    let outcome = job.wait()?;
    interrupt::check()?;
    let cancellation = cancellation.map(|(bytes, started)| (bytes, started.elapsed()));
    if cancel_after_bytes.is_some() && cancellation.is_none() {
        return Err("search finished before cancellation threshold".into());
    }
    if cancel_after_bytes.is_some() && !matches!(outcome, SearchOutcome::Cancelled) {
        return Err("search completed before cancellation took effect".into());
    }
    Ok((outcome, progress, telemetry, cancellation))
}

fn viewport_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut path = None;
    let mut iterations = 500_usize;
    let mut rows = 100_usize;
    let mut seed = 1_u64;
    let mut cache_state = "unknown".to_owned();
    let mut live = false;
    let mut interval_ms = 16_u64;
    let mut chunk_bytes = IndexConfig::default().chunk_bytes;
    let mut threads = None;
    let mut index_cache = IndexCacheConfig::default();
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--iterations" => iterations = value(&args, &mut cursor, "--iterations")?.parse()?,
            "--rows" => rows = value(&args, &mut cursor, "--rows")?.parse()?,
            "--seed" => seed = value(&args, &mut cursor, "--seed")?.parse()?,
            "--live" => live = true,
            "--interval-ms" => interval_ms = value(&args, &mut cursor, "--interval-ms")?.parse()?,
            "--chunk-bytes" => chunk_bytes = value(&args, &mut cursor, "--chunk-bytes")?.parse()?,
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--no-index-cache" => index_cache.enabled = false,
            "--index-cache-dir" => {
                index_cache.cache_dir = Some(parse_index_cache_dir(&args, &mut cursor)?);
            }
            "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" => {
                compressed.parse(&args, &mut cursor)?
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            value if path.is_none() => path = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument {value:?}").into()),
        }
        cursor += 1;
    }

    if iterations == 0 || rows == 0 {
        return Err("iterations and rows must be non-zero".into());
    }
    if interval_ms == 0 || chunk_bytes == 0 {
        return Err("interval and chunk bytes must be non-zero".into());
    }
    if live && interval_ms as u128 * iterations as u128 > MAX_LIVE_BENCHMARK_MILLIS {
        return Err("live viewport schedule must not exceed 60 seconds".into());
    }
    let path = path.ok_or("viewport requires a file path")?;
    if live && detect_compression(&path)?.is_some() {
        return Err(
            "--live measures indexing of an ordinary file; a compressed file is indexed while it is decompressed, so run viewport without --live"
                .into(),
        );
    }
    let mut input = open_input(
        &path,
        OpenOptions {
            rows,
            ..OpenOptions::default()
        },
        encoding,
        &compressed,
    )?;
    let prepared_index = input.index.take();
    let session = &input.session;
    let index_started = Instant::now();
    let index = match prepared_index {
        Some(index) => index,
        None => {
            if live {
                index_cache.enabled = false;
            }
            let job = session.start_indexing_with_options(
                IndexConfig {
                    chunk_bytes,
                    ..IndexConfig::default()
                },
                threads,
                index_cache,
            )?;
            if live {
                return benchmark_live_viewports(
                    session,
                    job,
                    iterations,
                    rows,
                    Duration::from_millis(interval_ms),
                    chunk_bytes,
                    &cache_state,
                );
            }
            job.wait()?
        }
    };
    let index_elapsed = index_started.elapsed();
    if index.indexed_rows() < rows as u64 {
        return Err(format!(
            "viewport requires {rows} rows, but the file contains {}",
            index.indexed_rows()
        )
        .into());
    }

    let max_start = index.indexed_rows() - rows as u64;
    let repeated_start = max_start / 2;
    let (repeated, repeated_checksum) =
        benchmark_viewports(session, &index, iterations, rows, |_| repeated_start)?;

    let mut sequential_start = repeated_start;
    let (sequential, sequential_checksum) =
        benchmark_viewports(session, &index, iterations, rows, |_| {
            let start = sequential_start;
            sequential_start = sequential_start
                .checked_add(rows as u64)
                .filter(|next| *next <= max_start)
                .unwrap_or(0);
            start
        })?;

    let mut random = XorShift64::new(seed);
    let (random_stats, random_checksum) =
        benchmark_viewports(session, &index, iterations, rows, |_| {
            random.next() % max_start.saturating_add(1)
        })?;

    println!("Quarry viewport benchmark\n");
    input.print_source("File");
    println!("Encoding: {}", session.encoding());
    println!("File size: {}", human_bytes(session.file_size));
    println!("Rows indexed: {}", index.indexed_rows());
    println!("Indexing time: {:.3} s", index_elapsed.as_secs_f64());
    let telemetry = index.telemetry();
    println!("Engine workers: {}", telemetry.effective_workers);
    println!("SIMD backend: {}", telemetry.simd_backend);
    println!("Cache state: {cache_state}");
    println!("Iterations: {iterations} per pattern, {rows} rows per viewport");
    println!("Seed: {seed}\n");
    println!("Pattern       min ms    p50 ms    p95 ms    max ms   requests/s");
    print_viewport_stats("repeated", repeated);
    print_viewport_stats("sequential", sequential);
    print_viewport_stats("random", random_stats);
    println!(
        "Checksum: {}",
        repeated_checksum ^ sequential_checksum ^ random_checksum
    );
    println!("Current memory: {}", optional_bytes(current_rss_bytes()));
    println!("Peak memory: {}", optional_bytes(peak_rss_bytes()));
    Ok(())
}

#[derive(Clone, Copy)]
struct LatencyStats {
    min: Duration,
    p50: Duration,
    p95: Duration,
    max: Duration,
    total: Duration,
    count: usize,
}

fn benchmark_viewports(
    session: &Session,
    index: &StructuralIndex,
    iterations: usize,
    rows: usize,
    mut start: impl FnMut(usize) -> u64,
) -> CliResult<(LatencyStats, u64)> {
    let mut samples = Vec::with_capacity(iterations);
    let mut checksum = 0_u64;
    for iteration in 0..iterations {
        // Ctrl-C ends the run so the input, and any private copy, is dropped cleanly.
        interrupt::check()?;
        let start = start(iteration);
        let began = Instant::now();
        let selected = session.read_rows(index, start, rows)?;
        samples.push(began.elapsed());
        checksum = selected.iter().fold(checksum, |checksum, row| {
            row.fields
                .iter()
                .fold(checksum ^ row.offset, |sum, field| sum ^ field.len() as u64)
        });
    }
    Ok((latency_stats(&mut samples), checksum))
}

fn benchmark_live_viewports(
    session: &Session,
    job: IndexJob,
    iterations: usize,
    rows: usize,
    interval: Duration,
    chunk_bytes: usize,
    cache_state: &str,
) -> CliResult<()> {
    let required_rows = (iterations as u64)
        .checked_mul(rows as u64)
        .ok_or("live viewport workload is too large")?;
    let ready = loop {
        let progress = job.progress();
        if progress.done {
            return live_finished_early(
                job,
                "indexing finished before the live viewport workload was ready",
            );
        }
        if progress.rows_scanned >= required_rows {
            break progress;
        }
        thread::sleep(Duration::from_millis(1));
    };

    let mut snapshot_samples = Vec::with_capacity(iterations);
    let mut read_samples = Vec::with_capacity(iterations);
    let mut combined_samples = Vec::with_capacity(iterations);
    let mut missed_deadlines = 0_usize;
    let mut over_budget = 0_usize;
    let mut checksum = 0_u64;
    let mut deadline = Instant::now();

    for _ in 0..iterations {
        deadline = deadline
            .checked_add(interval)
            .ok_or("live viewport deadline overflowed")?;
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            missed_deadlines += 1;
            if job.progress().done {
                return live_finished_early(
                    job,
                    "indexing finished before the live viewport workload completed",
                );
            }
            continue;
        };
        thread::sleep(remaining);
        if job.progress().done {
            return live_finished_early(
                job,
                "indexing finished before the live viewport workload completed",
            );
        }

        let combined_started = Instant::now();
        let snapshot_started = Instant::now();
        let index = job.snapshot();
        let snapshot_elapsed = snapshot_started.elapsed();
        let start = combined_samples.len() as u64 * rows as u64;
        let read_started = Instant::now();
        let selected = session.read_rows(&index, start, rows)?;
        let read_elapsed = read_started.elapsed();
        let combined_elapsed = combined_started.elapsed();
        if job.progress().done {
            return live_finished_early(job, "indexing finished during the live viewport workload");
        }

        snapshot_samples.push(snapshot_elapsed);
        read_samples.push(read_elapsed);
        combined_samples.push(combined_elapsed);
        over_budget += usize::from(combined_elapsed > interval);
        checksum = selected.iter().fold(checksum, |checksum, row| {
            row.fields
                .iter()
                .fold(checksum ^ row.offset, |sum, field| sum ^ field.len() as u64)
        });
    }
    if combined_samples.is_empty() {
        return Err("every live viewport request deadline was missed".into());
    }

    let sampled = job.progress();
    while !job.progress().done {
        thread::sleep(Duration::from_millis(10));
    }
    let finished = job.progress();
    let index = job.wait()?;

    println!("Quarry live viewport benchmark\n");
    println!("File: {}", session.path().display());
    println!("Encoding: {}", session.encoding());
    println!("File size: {}", human_bytes(session.file_size));
    println!("Cache state: {cache_state}");
    println!("Index chunk: {}", human_bytes(chunk_bytes as u64));
    println!("Scheduled requests: {iterations}, {rows} rows per viewport");
    println!("Completed requests: {}", combined_samples.len());
    println!(
        "Request interval: {:.3} ms",
        interval.as_secs_f64() * 1000.0
    );
    println!(
        "Sampling window: {:.2}% to {:.2}% indexed\n",
        ready.bytes_scanned as f64 * 100.0 / ready.file_size.max(1) as f64,
        sampled.bytes_scanned as f64 * 100.0 / sampled.file_size.max(1) as f64
    );
    println!("Pattern       min ms    p50 ms    p95 ms    max ms    service/s");
    print_viewport_stats("snapshot", latency_stats(&mut snapshot_samples));
    print_viewport_stats("row read", latency_stats(&mut read_samples));
    print_viewport_stats("combined", latency_stats(&mut combined_samples));
    println!("Missed request deadlines: {missed_deadlines} / {iterations}");
    println!(
        "Combined reads over {:.3} ms: {over_budget} / {}",
        interval.as_secs_f64() * 1000.0,
        combined_samples.len()
    );
    println!("Checksum: {checksum}");
    println!("Rows indexed: {}", index.indexed_rows());
    println!("Indexing time: {:.3} s", finished.elapsed.as_secs_f64());
    println!(
        "Indexing throughput: {}/s",
        human_bytes(rate(finished.bytes_scanned, finished.elapsed))
    );
    println!("Index memory: {}", human_bytes(index.memory_bytes() as u64));
    println!("Current memory: {}", optional_bytes(current_rss_bytes()));
    println!("Peak memory: {}", optional_bytes(peak_rss_bytes()));
    Ok(())
}

fn live_finished_early(job: IndexJob, message: &'static str) -> CliResult<()> {
    match job.wait() {
        Ok(_) => Err(message.into()),
        Err(error) => Err(error.into()),
    }
}

fn latency_stats(samples: &mut [Duration]) -> LatencyStats {
    samples.sort_unstable();
    let percentile = |value: usize| {
        let rank = samples.len().saturating_mul(value).div_ceil(100).max(1);
        samples[rank.min(samples.len()) - 1]
    };
    LatencyStats {
        min: samples[0],
        p50: percentile(50),
        p95: percentile(95),
        max: samples[samples.len() - 1],
        total: samples.iter().sum(),
        count: samples.len(),
    }
}

fn print_viewport_stats(pattern: &str, stats: LatencyStats) {
    let milliseconds = |duration: Duration| duration.as_secs_f64() * 1000.0;
    println!(
        "{pattern:<10} {:>9.3} {:>9.3} {:>9.3} {:>9.3} {:>12.1}",
        milliseconds(stats.min),
        milliseconds(stats.p50),
        milliseconds(stats.p95),
        milliseconds(stats.max),
        stats.count as f64 / stats.total.as_secs_f64()
    );
}

fn open_command(args: Vec<String>) -> CliResult<()> {
    let mut encoding = None;
    let mut path = None;
    let mut rows = 100_usize;
    let mut delimiter = None;
    let mut jump: Option<u64> = None;
    let mut jump_count = 5_usize;
    let mut cache_state = "unknown".to_owned();
    let mut wait_for_index = true;
    let mut metrics_only = false;
    let mut threads = None;
    let mut index_cache = IndexCacheConfig::default();
    let mut compressed = CompressedArgs::default();
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--encoding" => encoding = parse_encoding(value(&args, &mut cursor, "--encoding")?)?,
            "--rows" => rows = value(&args, &mut cursor, "--rows")?.parse()?,
            "--delimiter" => {
                delimiter = Some(parse_delimiter(value(&args, &mut cursor, "--delimiter")?)?)
            }
            "--jump" => jump = Some(value(&args, &mut cursor, "--jump")?.parse()?),
            "--jump-count" => jump_count = value(&args, &mut cursor, "--jump-count")?.parse()?,
            "--cache-state" => {
                cache_state = value(&args, &mut cursor, "--cache-state")?.to_owned();
                if !matches!(cache_state.as_str(), "unknown" | "cold" | "warm") {
                    return Err("--cache-state must be unknown, cold, or warm".into());
                }
            }
            "--threads" => {
                threads = Some(parse_threads(value(&args, &mut cursor, "--threads")?)?);
            }
            "--no-index-cache" => index_cache.enabled = false,
            "--index-cache-dir" => {
                index_cache.cache_dir = Some(parse_index_cache_dir(&args, &mut cursor)?);
            }
            "--metrics-only" => metrics_only = true,
            "--no-wait" => wait_for_index = false,
            "--temp-dir" | "--max-decompressed-bytes" | "--require-checksum" => {
                compressed.parse(&args, &mut cursor)?
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            value if path.is_none() => path = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument {value:?}").into()),
        }
        cursor += 1;
    }

    let path = path.ok_or("open requires a file path")?;
    if let Some(format) = detect_compression(&path)? {
        return open_compressed(CompressedOpenRequest {
            path: &path,
            format,
            options: OpenOptions {
                rows,
                delimiter,
                ..OpenOptions::default()
            },
            encoding,
            jump,
            jump_count,
            cache_state: &cache_state,
            metrics_only,
            wait: wait_for_index,
            compressed: &compressed,
        });
    }
    let memory_before = current_rss_bytes();
    let session = Session::open_with_encoding(
        &path,
        OpenOptions {
            rows,
            delimiter,
            ..OpenOptions::default()
        },
        encoding,
    )?;
    let memory_at_first_rows = current_rss_bytes();

    println!("Quarry\n");
    println!("File: {}", session.path().display());
    println!("Encoding: {}", session.encoding());
    println!("File size: {}", human_bytes(session.file_size));
    println!(
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("Cache state: {cache_state}");
    println!(
        "Detected delimiter: {}",
        display_delimiter(session.dialect.delimiter)
    );
    println!(
        "Detected header: {}",
        if session.dialect.has_header {
            "yes"
        } else {
            "no"
        }
    );
    println!(
        "Time to open: {:.3} ms",
        session.metrics.file_open.as_secs_f64() * 1000.0
    );
    println!(
        "Time to first {} rows: {:.3} ms",
        session.first_rows.len(),
        session.metrics.first_rows.as_secs_f64() * 1000.0
    );
    println!(
        "Bootstrap bytes read: {}",
        human_bytes(session.metrics.bootstrap_bytes_read)
    );
    println!("Current memory: {}", optional_bytes(memory_at_first_rows));
    println!("Memory before open: {}", optional_bytes(memory_before));
    println!();
    if !metrics_only {
        for (number, row) in session.first_rows.iter().take(5).enumerate() {
            let rendered = row
                .fields
                .iter()
                .map(|field| render_field(field))
                .collect::<Vec<_>>()
                .join(" | ");
            println!("row {number} @{}: {rendered}", row.offset);
        }
    }

    if !wait_for_index {
        println!("\nIndexing skipped (--no-wait).");
        return Ok(());
    }

    let job = session.start_indexing_with_options(IndexConfig::default(), threads, index_cache)?;

    println!("\nBackground indexing...");
    let mut last_report = Instant::now();
    let mut pending_jump = jump;
    loop {
        let progress = job.progress();
        if let Some(start) = pending_jump {
            let requested_end = start.saturating_add(jump_count as u64);
            if !progress.done && progress.rows_scanned >= requested_end {
                let index = job.snapshot();
                print_jump(
                    &session,
                    &index,
                    start,
                    jump_count,
                    Some(progress),
                    !metrics_only,
                )?;
                pending_jump = None;
            }
        }
        if progress.done {
            break;
        }
        if last_report.elapsed() >= Duration::from_secs(1) {
            println!(
                "  {:>6.2}%  {}  {} rows  {}/s",
                progress.bytes_scanned as f64 * 100.0 / progress.file_size.max(1) as f64,
                human_bytes(progress.bytes_scanned),
                progress.rows_scanned,
                human_bytes(rate(progress.bytes_scanned, progress.elapsed))
            );
            last_report = Instant::now();
        }
        thread::sleep(Duration::from_millis(1));
    }
    if let Some(error) = job.error() {
        return Err(error.into());
    }
    let progress = job.progress();
    let index = job.wait()?;

    let telemetry = index.telemetry();
    if telemetry.cache_hit {
        println!(
            "Indexed coverage: {} (loaded from sidecar cache)",
            human_bytes(index.indexed_bytes())
        );
        println!("Rows indexed: {}", index.indexed_rows());
        println!(
            "Cache load time: {:.3} ms",
            progress.elapsed.as_secs_f64() * 1000.0
        );
    } else {
        println!("Bytes scanned: {}", human_bytes(progress.bytes_scanned));
        println!("Rows parsed: {}", index.indexed_rows());
        println!("Indexing time: {:.3} s", progress.elapsed.as_secs_f64());
        println!(
            "Indexing throughput: {}/s",
            human_bytes(rate(progress.bytes_scanned, progress.elapsed))
        );
    }
    println!(
        "Index cache: {}",
        if telemetry.cache_hit { "hit" } else { "miss" }
    );
    println!("Engine workers: {}", telemetry.effective_workers);
    println!("SIMD backend: {}", telemetry.simd_backend);
    println!(
        "Parallel chunks: {} ({} dual-scan, {} quoted-entry, {} rescanned)",
        telemetry.chunks_processed,
        telemetry.dual_scan_chunks,
        telemetry.quoted_entry_chunks,
        human_bytes(telemetry.rescanned_bytes)
    );
    if let Some(stride) = index.checkpoint_byte_stride() {
        println!(
            "Index: {} checkpoints, every {} bytes, {} memory",
            index.checkpoints().len(),
            human_bytes(stride),
            human_bytes(index.memory_bytes() as u64)
        );
    } else {
        println!(
            "Index: {} checkpoints, every {} rows, {} memory",
            index.checkpoints().len(),
            index.checkpoint_every(),
            human_bytes(index.memory_bytes() as u64)
        );
    }

    if let Some(start) = pending_jump {
        print_jump(&session, &index, start, jump_count, None, !metrics_only)?;
    }

    println!("Current memory: {}", optional_bytes(current_rss_bytes()));
    println!("Peak memory: {}", optional_bytes(peak_rss_bytes()));
    Ok(())
}

fn print_jump(
    session: &Session,
    index: &StructuralIndex,
    start: u64,
    count: usize,
    live_progress: Option<IndexProgress>,
    render_rows: bool,
) -> CliResult<()> {
    interrupt::check()?;
    let began = Instant::now();
    let selected = session.read_rows(index, start, count)?;
    let read_ms = began.elapsed().as_secs_f64() * 1000.0;
    if let Some(progress) = live_progress {
        println!(
            "Live jump to row {start} at {:.2}% indexed ({:.3} s): {} rows in {read_ms:.3} ms",
            progress.bytes_scanned as f64 * 100.0 / progress.file_size.max(1) as f64,
            progress.elapsed.as_secs_f64(),
            selected.len()
        );
    } else {
        println!(
            "Jump to row {start} after indexing: {} rows in {read_ms:.3} ms",
            selected.len()
        );
    }
    if render_rows {
        for (offset, row) in selected.iter().enumerate() {
            interrupt::check()?;
            println!(
                "row {} @{}: {}",
                start + offset as u64,
                row.offset,
                row.fields
                    .iter()
                    .map(|field| render_field(field))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        }
    }
    Ok(())
}

fn generate_command(args: Vec<String>) -> CliResult<()> {
    let mut size = None;
    let mut columns = 40_usize;
    let mut delimiter = b',';
    let mut output = None;
    let mut seed = 1_u64;
    let mut cursor = 0;

    while cursor < args.len() {
        match args[cursor].as_str() {
            "--size" => size = Some(parse_size(value(&args, &mut cursor, "--size")?)?),
            "--columns" => columns = value(&args, &mut cursor, "--columns")?.parse()?,
            "--delimiter" => {
                delimiter = parse_delimiter(value(&args, &mut cursor, "--delimiter")?)?
            }
            "--output" => output = Some(PathBuf::from(value(&args, &mut cursor, "--output")?)),
            "--seed" => seed = value(&args, &mut cursor, "--seed")?.parse()?,
            option => return Err(format!("unknown option {option:?}").into()),
        }
        cursor += 1;
    }

    let requested = size.ok_or("generate requires --size")?;
    let output = output.ok_or("generate requires --output")?;
    reject_compressed_output(&output)?;
    let began = Instant::now();
    let actual = generate_file(&output, requested, columns, delimiter, seed)?;
    println!(
        "Generated {} at {} in {:.3}s (seed {seed}, {columns} columns)",
        human_bytes(actual),
        output.display(),
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn generate_file(
    output: &Path,
    requested: u64,
    columns: usize,
    delimiter: u8,
    seed: u64,
) -> CliResult<u64> {
    if requested == 0 || columns == 0 {
        return Err("size and columns must be non-zero".into());
    }
    parse_delimiter(std::str::from_utf8(&[delimiter])?)?;

    let file = File::create(output)?;
    let mut writer = BufWriter::with_capacity(8 * 1024 * 1024, file);
    let mut row = Vec::with_capacity(columns.saturating_mul(24));
    for column in 0..columns {
        if column > 0 {
            row.push(delimiter);
        }
        write!(&mut row, "column_{}", column + 1)?;
    }
    row.push(b'\n');
    writer.write_all(&row)?;
    let mut written = row.len() as u64;
    let mut random = XorShift64::new(seed);
    let mut row_number = 0_u64;

    while written < requested {
        row.clear();
        for column in 0..columns {
            if column > 0 {
                row.push(delimiter);
            }
            let value = random.next();
            if row_number.is_multiple_of(211) && column == 1 {
                row.extend_from_slice(b"\"line one\nline two\"");
            } else if row_number.is_multiple_of(97) && column == 0 {
                row.push(b'"');
                write!(
                    &mut row,
                    "value{}{}with \"\"quotes\"\"",
                    delimiter as char, value
                )?;
                row.push(b'"');
            } else if row_number.is_multiple_of(503) && column == columns.saturating_sub(1) {
                row.extend(std::iter::repeat_n(b'x', 4096));
            } else {
                write!(&mut row, "{value:016x}")?;
            }
        }
        row.push(b'\n');
        writer.write_all(&row)?;
        written += row.len() as u64;
        row_number += 1;
    }
    writer.flush()?;
    Ok(written)
}

struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

/// Options for commands that can read a gzip- or Zstandard-compressed input.
#[derive(Debug, Default)]
struct CompressedArgs {
    /// Folder for the private decompressed copy; the system temporary folder by default.
    temp_dir: Option<PathBuf>,
    max_decompressed_bytes: Option<u64>,
    require_checksum: bool,
    diagnostics: Diagnostics,
}

impl CompressedArgs {
    /// Reads `--temp-dir`, `--max-decompressed-bytes`, or `--require-checksum` at `cursor`.
    fn parse(&mut self, args: &[String], cursor: &mut usize) -> CliResult<()> {
        let option = args[*cursor].as_str();
        match option {
            "--require-checksum" => {
                self.require_checksum = true;
                return Ok(());
            }
            "--temp-dir" => {
                let raw = value(args, cursor, option)?;
                self.temp_dir = Some(PathBuf::from(raw));
            }
            "--max-decompressed-bytes" => {
                let raw = value(args, cursor, option)?;
                self.max_decompressed_bytes = Some(parse_size(raw)?);
            }
            _ => unreachable!("only compressed-input options are parsed here"),
        }
        Ok(())
    }

    fn config(&self) -> CompressedOpenConfig {
        let mut config = CompressedOpenConfig::new(
            self.temp_dir
                .clone()
                .unwrap_or_else(quarry_core::default_temp_dir),
        );
        config.max_decompressed_bytes = self.max_decompressed_bytes;
        config.require_checksum = self.require_checksum;
        config
    }
}

/// Facts about a compressed input, printed by read-only commands.
struct CompressedSummary {
    format: CompressionFormat,
    checksum_coverage: ChecksumCoverage,
    compressed_size: u64,
    decompressed_size: u64,
    bootstrap: Duration,
    decompression: Duration,
    records: u64,
    columns: usize,
}

/// Prints private-copy cleanup failures once the session that owned the copy is gone.
struct CleanupReport(WorkingCopyCleanup, Diagnostics);

impl CleanupReport {
    fn new(args: &CompressedArgs) -> Self {
        Self(WorkingCopyCleanup::default(), args.diagnostics.clone())
    }
}

impl Drop for CleanupReport {
    fn drop(&mut self) {
        for error in self.0.take_errors() {
            self.1.warning(format!("warning: {error}"));
        }
    }
}

/// A readable document: an ordinary file, or the private copy of a compressed one.
/// Fields drop in order, so the session (which owns any private copy) goes first.
struct OpenedInput {
    session: Session,
    /// Built during decompression, so a compressed input needs no second scan.
    index: Option<StructuralIndex>,
    compressed: Option<CompressedSummary>,
    _cleanup: CleanupReport,
}

impl OpenedInput {
    /// Prints the file the user named; a compressed session reads a private copy.
    fn print_source(&self, label: &str) {
        let mut stdout = std::io::stdout().lock();
        let _ = self.write_source(label, &mut stdout);
    }

    fn write_source(&self, label: &str, out: &mut dyn Write) -> std::io::Result<()> {
        let path = self
            .session
            .compressed_source_path()
            .unwrap_or_else(|| self.session.path());
        writeln!(out, "{label}: {}", path.display())?;
        if let Some(summary) = &self.compressed {
            write_compressed_summary(summary, out)?;
        }
        Ok(())
    }
}

fn write_compressed_summary(
    summary: &CompressedSummary,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    writeln!(out, "Compression: {}", compression_name(summary.format))?;
    writeln!(
        out,
        "Integrity: {}",
        summary.checksum_coverage.cli_summary()
    )?;
    writeln!(
        out,
        "Compressed size: {} ({} bytes)",
        human_bytes(summary.compressed_size),
        summary.compressed_size
    )?;
    writeln!(
        out,
        "Decompressed size: {} ({} bytes)",
        human_bytes(summary.decompressed_size),
        summary.decompressed_size
    )?;
    writeln!(
        out,
        "Bootstrap time: {:.3} ms",
        summary.bootstrap.as_secs_f64() * 1000.0
    )?;
    writeln!(
        out,
        "Decompression and indexing time: {:.3} s",
        summary.decompression.as_secs_f64()
    )?;
    writeln!(out, "Records indexed: {}", summary.records)?;
    writeln!(out, "Columns: {}", summary.columns)
}

fn compression_name(format: CompressionFormat) -> &'static str {
    match format {
        CompressionFormat::Gzip => "Gzip",
        CompressionFormat::Zstd => "Zstandard",
    }
}

/// Opens a file for `filter` or `export`, validating any `--where` expression against the
/// bootstrapped header schema *before* starting full decompression and indexing.
fn open_input_for_filter(
    path: &Path,
    options: OpenOptions,
    encoding: Option<Encoding>,
    compressed: &CompressedArgs,
    prebuilt_query: Option<FilterQuery>,
    where_expr: Option<&str>,
    case_sensitivity: CaseSensitivity,
) -> CliResult<(OpenedInput, FilterQuery)> {
    let cleanup = CleanupReport::new(compressed);
    let Some(format) = detect_compression(path)? else {
        let session = Session::open_with_encoding(path, options, encoding)?;
        let query = match (prebuilt_query, where_expr) {
            (Some(query), None) => query,
            (None, Some(expr)) => {
                parse_filter_expr(expr, &session.filter_column_schema(), case_sensitivity)?
            }
            _ => unreachable!(),
        };
        return Ok((
            OpenedInput {
                session,
                index: None,
                compressed: None,
                _cleanup: cleanup,
            },
            query,
        ));
    };
    interrupt::install();
    let bootstrap = CompressedBootstrap::open_with_checksum_requirement(
        path,
        options,
        encoding,
        compressed.max_decompressed_bytes,
        compressed.require_checksum,
    )?;
    let query = match (prebuilt_query, where_expr) {
        (Some(query), None) => query,
        (None, Some(expr)) => {
            parse_filter_expr(expr, &bootstrap.filter_column_schema(), case_sensitivity)?
        }
        _ => unreachable!(),
    };
    let (session, index, progress) =
        run_decompression(&bootstrap, compressed, &cleanup.0, |_, progress, report| {
            if report {
                compressed
                    .diagnostics
                    .line(decompression_progress_line(&progress));
            }
            Ok(())
        })?;
    let summary = CompressedSummary {
        format,
        checksum_coverage: session
            .compressed_checksum_coverage()
            .expect("completed compressed session always records whole-stream checksum coverage"),
        compressed_size: bootstrap.compressed_size(),
        decompressed_size: session.file_size,
        bootstrap: bootstrap.metrics.first_rows,
        decompression: progress.elapsed,
        records: index.indexed_rows(),
        columns: index.maximum_width(),
    };
    Ok((
        OpenedInput {
            session,
            index: Some(index),
            compressed: Some(summary),
            _cleanup: cleanup,
        },
        query,
    ))
}

/// Opens a file for reading. A compressed file is decompressed once, with its index built in
/// the same pass, into a private copy that is removed when the returned input drops.
fn open_input(
    path: &Path,
    options: OpenOptions,
    encoding: Option<Encoding>,
    compressed: &CompressedArgs,
) -> CliResult<OpenedInput> {
    let cleanup = CleanupReport::new(compressed);
    let Some(format) = detect_compression(path)? else {
        return Ok(OpenedInput {
            session: Session::open_with_encoding(path, options, encoding)?,
            index: None,
            compressed: None,
            _cleanup: cleanup,
        });
    };
    interrupt::install();
    let bootstrap = CompressedBootstrap::open_with_checksum_requirement(
        path,
        options,
        encoding,
        compressed.max_decompressed_bytes,
        compressed.require_checksum,
    )?;
    let (session, index, progress) =
        run_decompression(&bootstrap, compressed, &cleanup.0, |_, progress, report| {
            if report {
                compressed
                    .diagnostics
                    .line(decompression_progress_line(&progress));
            }
            Ok(())
        })?;
    let summary = CompressedSummary {
        format,
        checksum_coverage: session
            .compressed_checksum_coverage()
            .expect("completed compressed session always records whole-stream checksum coverage"),
        compressed_size: bootstrap.compressed_size(),
        decompressed_size: session.file_size,
        bootstrap: bootstrap.metrics.first_rows,
        decompression: progress.elapsed,
        records: index.indexed_rows(),
        columns: index.maximum_width(),
    };
    Ok(OpenedInput {
        session,
        index: Some(index),
        compressed: Some(summary),
        _cleanup: cleanup,
    })
}

/// Runs the single decompression and indexing pass. `on_poll` sees each progress sample,
/// with `report` set about once a second. Ctrl-C or an error from `on_poll` stops the job,
/// which removes its private copy before this returns.
fn run_decompression(
    bootstrap: &CompressedBootstrap,
    compressed: &CompressedArgs,
    cleanup: &WorkingCopyCleanup,
    mut on_poll: impl FnMut(&CompressedDecompressJob, CompressedProgress, bool) -> CliResult<()>,
) -> CliResult<(Session, StructuralIndex, CompressedProgress)> {
    let job = bootstrap.start_decompression(compressed.config(), cleanup.clone())?;
    let mut last_report = Instant::now();
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if interrupt::requested() {
            job.cancel();
        }
        let report = last_report.elapsed() >= Duration::from_secs(1);
        if report {
            last_report = Instant::now();
        }
        on_poll(&job, progress, report)?;
        thread::sleep(Duration::from_millis(10));
    }
    let progress = job.progress();
    match job.wait()? {
        CompressedOpenOutcome::Complete { session, index } => Ok((session, index, progress)),
        CompressedOpenOutcome::Cancelled => Err(interrupt::MESSAGE.into()),
    }
}

fn decompression_progress_line(progress: &CompressedProgress) -> String {
    format!(
        "  {:>6.2}%  {} of {} compressed  {} expanded  {} rows",
        progress.compressed_bytes_read as f64 * 100.0
            / progress.compressed_total_bytes.max(1) as f64,
        human_bytes(progress.compressed_bytes_read),
        human_bytes(progress.compressed_total_bytes),
        human_bytes(progress.decompressed_bytes_written),
        progress.rows_scanned
    )
}

/// Quarry writes uncompressed delimited text, so an output name must not claim
/// compression. The rule (`.gz`, `.tgz`, `.zst`, `.zstd`, or `.tzst`, any case)
/// is the one every core writer enforces.
fn reject_compressed_output(path: &Path) -> CliResult<()> {
    if is_compressed_destination(path) {
        return Err(format!(
            "{}: Quarry writes uncompressed delimited files; choose an output name without .gz, .tgz, .zst, .zstd, or .tzst",
            path.display()
        )
        .into());
    }
    Ok(())
}

/// A verified private copy of a compressed input, not parsed as delimited text.
/// Fields drop in order, so the copy is removed before cleanup errors are printed.
struct DecompressedInput {
    copy: DecompressedCopy,
    decompression: Duration,
    _cleanup: CleanupReport,
}

impl DecompressedInput {
    fn print_summary(&self) {
        println!("Compression: {}", compression_name(self.copy.format()));
        println!("Integrity: {}", self.copy.checksum_coverage().cli_summary());
        println!(
            "Compressed size: {} ({} bytes)",
            human_bytes(self.copy.compressed_size()),
            self.copy.compressed_size()
        );
        println!(
            "Decompressed size: {} ({} bytes)",
            human_bytes(self.copy.decompressed_size()),
            self.copy.decompressed_size()
        );
        println!(
            "Decompression time: {:.3} s",
            self.decompression.as_secs_f64()
        );
    }
}

/// Decompresses a gzip input into a verified private copy without parsing it, so
/// inspection can locate malformed delimited data inside valid gzip. Ctrl-C stops
/// the job, which removes its private copy before this returns.
fn decompress_for_inspection(
    path: &Path,
    compressed: &CompressedArgs,
) -> CliResult<DecompressedInput> {
    interrupt::install();
    let cleanup = CleanupReport::new(compressed);
    let job = CompressedRawDecompressJob::start(path, compressed.config(), cleanup.0.clone())?;
    let mut last_report = Instant::now();
    loop {
        let progress = job.progress();
        if progress.done {
            break;
        }
        if interrupt::requested() {
            job.cancel();
        }
        if last_report.elapsed() >= Duration::from_secs(1) {
            last_report = Instant::now();
            // No rows are counted: the copy is not parsed while it is made.
            eprintln!(
                "  {:>6.2}%  {} of {} compressed  {} expanded",
                progress.compressed_bytes_read as f64 * 100.0
                    / progress.compressed_total_bytes.max(1) as f64,
                human_bytes(progress.compressed_bytes_read),
                human_bytes(progress.compressed_total_bytes),
                human_bytes(progress.decompressed_bytes_written)
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    let decompression = job.progress().elapsed;
    match job.wait()? {
        Some(copy) => Ok(DecompressedInput {
            copy,
            decompression,
            _cleanup: cleanup,
        }),
        None => Err(interrupt::MESSAGE.into()),
    }
}

/// Commands that change data accept only uncompressed files; compressed files are read-only.
fn reject_compressed_input(path: &Path, command: &str) -> CliResult<()> {
    if let Some(format) = detect_compression(path)? {
        return Err(format!(
            "{command} cannot change {}: {format}-compressed files open read-only. Run quarry convert-utf8 FILE --output COPY.csv to write an uncompressed copy, then use that copy.",
            path.display()
        )
        .into());
    }
    Ok(())
}

struct CompressedOpenRequest<'a> {
    path: &'a Path,
    format: CompressionFormat,
    options: OpenOptions,
    encoding: Option<Encoding>,
    jump: Option<u64>,
    jump_count: usize,
    cache_state: &'a str,
    metrics_only: bool,
    wait: bool,
    compressed: &'a CompressedArgs,
}

/// `quarry open` for a compressed file: the first rows come from a bounded in-memory bootstrap;
/// unless `--no-wait` is set, one pass then writes the private copy and its index.
fn open_compressed(request: CompressedOpenRequest<'_>) -> CliResult<()> {
    let memory_before = current_rss_bytes();
    let bootstrap = CompressedBootstrap::open_with_checksum_requirement(
        request.path,
        request.options,
        request.encoding,
        request.compressed.max_decompressed_bytes,
        request.compressed.require_checksum,
    )?;
    let memory_at_first_rows = current_rss_bytes();

    println!("Quarry\n");
    println!("File: {}", request.path.display());
    println!("Compression: {}", compression_name(request.format));
    match bootstrap.checksum_coverage() {
        Some(coverage) => println!("Integrity: {}", coverage.cli_summary()),
        None if bootstrap.saw_unchecksummed_frame() => println!(
            "Integrity: structural only so far (no checksum on previewed frame; full stream not yet verified)"
        ),
        None => println!("Integrity: pending full-stream verification (preview only)"),
    }
    println!(
        "Compressed size: {} ({} bytes)",
        human_bytes(bootstrap.compressed_size()),
        bootstrap.compressed_size()
    );
    match bootstrap.decompressed_size() {
        Some(size) => println!("Decompressed size: {} ({size} bytes)", human_bytes(size)),
        None => println!("Decompressed size: unknown until decompression finishes"),
    }
    println!("Encoding: {}", bootstrap.encoding());
    println!(
        "Build: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!("Cache state: {}", request.cache_state);
    println!(
        "Detected delimiter: {}",
        display_delimiter(bootstrap.dialect.delimiter)
    );
    println!(
        "Detected header: {}",
        if bootstrap.dialect.has_header {
            "yes"
        } else {
            "no"
        }
    );
    println!(
        "Time to open: {:.3} ms",
        bootstrap.metrics.file_open.as_secs_f64() * 1000.0
    );
    println!(
        "Time to first {} rows (bootstrap): {:.3} ms",
        bootstrap.first_rows.len(),
        bootstrap.metrics.first_rows.as_secs_f64() * 1000.0
    );
    println!(
        "Bootstrap compressed bytes read: {}",
        human_bytes(bootstrap.compressed_bytes_read())
    );
    println!(
        "Bootstrap decompressed bytes: {}",
        human_bytes(bootstrap.metrics.bootstrap_bytes_read)
    );
    println!("Current memory: {}", optional_bytes(memory_at_first_rows));
    println!("Memory before open: {}", optional_bytes(memory_before));
    println!();
    if !request.metrics_only {
        for (number, row) in bootstrap.first_rows.iter().take(5).enumerate() {
            println!("row {number} @{}: {}", row.offset, render_row(row));
        }
    }

    if !request.wait {
        println!("\nDecompression skipped (--no-wait); no temporary file was written.");
        return Ok(());
    }

    interrupt::install();
    let cleanup = CleanupReport::new(request.compressed);
    println!("\nDecompressing and indexing...");
    let mut pending_jump = request.jump;
    let (session, index, progress) = run_decompression(
        &bootstrap,
        request.compressed,
        &cleanup.0,
        |job, progress, report| {
            if let Some(start) = pending_jump
                && progress.rows_scanned >= start.saturating_add(request.jump_count as u64)
            {
                let began = Instant::now();
                let rows = job.read_rows(start, request.jump_count)?;
                println!(
                    "Live jump to row {start} during decompression ({:.3} s): {} rows in {:.3} ms",
                    progress.elapsed.as_secs_f64(),
                    rows.len(),
                    began.elapsed().as_secs_f64() * 1000.0
                );
                if !request.metrics_only {
                    for (offset, row) in rows.iter().enumerate() {
                        println!(
                            "row {} @{}: {}",
                            start + offset as u64,
                            row.offset,
                            render_row(row)
                        );
                    }
                }
                pending_jump = None;
            }
            if report {
                println!("{}", decompression_progress_line(&progress));
            }
            Ok(())
        },
    )?;

    println!(
        "Decompressed size: {} ({} bytes)",
        human_bytes(session.file_size),
        session.file_size
    );
    if let Some(final_coverage) = session.compressed_checksum_coverage()
        && bootstrap.checksum_coverage() != Some(final_coverage)
    {
        println!("Integrity: {}", final_coverage.cli_summary());
    }
    println!("Rows parsed: {}", index.indexed_rows());
    println!("Columns: {}", index.maximum_width());
    println!(
        "Decompression and indexing time: {:.3} s",
        progress.elapsed.as_secs_f64()
    );
    println!(
        "Decompression throughput: {}/s compressed, {}/s expanded",
        human_bytes(rate(bootstrap.compressed_size(), progress.elapsed)),
        human_bytes(rate(session.file_size, progress.elapsed))
    );
    println!(
        "Index: {} checkpoints, every {} rows, {} memory",
        index.checkpoints().len(),
        index.checkpoint_every(),
        human_bytes(index.memory_bytes() as u64)
    );
    if let Some(start) = pending_jump {
        print_jump(
            &session,
            &index,
            start,
            request.jump_count,
            None,
            !request.metrics_only,
        )?;
    }
    println!("Current memory: {}", optional_bytes(current_rss_bytes()));
    println!("Peak memory: {}", optional_bytes(peak_rss_bytes()));
    println!("Temporary copy: removed on exit");
    Ok(())
}

fn render_row(row: &quarry_core::Row) -> String {
    row.fields
        .iter()
        .map(|field| render_field(field))
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Ctrl-C (or SIGTERM) asks a running compressed command to stop and remove its private
/// copy; a second signal ends the process at once.
#[cfg(unix)]
mod interrupt {
    use std::sync::Once;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub const MESSAGE: &str = "interrupted; the private decompressed copy was removed";
    static REQUESTED: AtomicBool = AtomicBool::new(false);
    static INSTALL: Once = Once::new();

    extern "C" fn handle(signal: libc::c_int) {
        REQUESTED.store(true, Ordering::SeqCst);
        // SAFETY: signal() is async-signal-safe; restoring the default makes a second
        // signal terminate the process.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
        }
    }

    pub fn install() {
        INSTALL.call_once(|| {
            let handler = handle as extern "C" fn(libc::c_int) as libc::sighandler_t;
            // SAFETY: the handler only stores an atomic flag and calls signal().
            unsafe {
                libc::signal(libc::SIGINT, handler);
                libc::signal(libc::SIGTERM, handler);
            }
        });
    }

    pub fn requested() -> bool {
        REQUESTED.load(Ordering::SeqCst)
    }

    pub fn check() -> super::CliResult<()> {
        if requested() {
            return Err(MESSAGE.into());
        }
        Ok(())
    }
}

#[cfg(not(unix))]
mod interrupt {
    pub const MESSAGE: &str = "interrupted; the private decompressed copy was removed";

    pub fn install() {}

    pub fn requested() -> bool {
        false
    }

    pub fn check() -> super::CliResult<()> {
        Ok(())
    }
}

fn value<'a>(args: &'a [String], cursor: &mut usize, name: &str) -> CliResult<&'a str> {
    *cursor += 1;
    args.get(*cursor)
        .map(String::as_str)
        .ok_or_else(|| format!("{name} requires a value").into())
}

fn parse_encoding(value: &str) -> CliResult<Option<Encoding>> {
    if value.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    value.parse::<Encoding>().map(Some).map_err(Into::into)
}

fn parse_delimiter(value: &str) -> CliResult<u8> {
    if matches!(value, "\\t" | "tab") {
        return Ok(b'\t');
    }
    let bytes = value.as_bytes();
    if bytes.len() != 1 || matches!(bytes[0], b'"' | b'\r' | b'\n') {
        return Err("delimiter must be one ASCII byte other than quote or newline".into());
    }
    Ok(bytes[0])
}

fn parse_size(value: &str) -> CliResult<u64> {
    let trimmed = value.trim();
    let split = trimmed
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .unwrap_or(trimmed.len());
    let number_str = &trimmed[..split];
    if number_str.is_empty() {
        return Err("size must start with a positive number".into());
    }
    let unit = trimmed[split..].trim().to_ascii_uppercase();
    let multiplier: u128 = match unit.as_str() {
        "" | "B" => 1,
        "KB" => 1_000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "TB" => 1_000_000_000_000,
        "KIB" => 1024,
        "MIB" => 1024_u128.pow(2),
        "GIB" => 1024_u128.pow(3),
        "TIB" => 1024_u128.pow(4),
        _ => return Err(format!("unsupported size unit {unit:?}").into()),
    };

    let (int_part, frac_part) = match number_str.split_once('.') {
        Some((int_p, frac_p)) => {
            if frac_p.contains('.') || (int_p.is_empty() && frac_p.is_empty()) {
                return Err("invalid decimal size".into());
            }
            (int_p, frac_p)
        }
        None => (number_str, ""),
    };
    if !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("invalid numeric size".into());
    }

    let int_val: u128 = if int_part.is_empty() {
        0
    } else {
        int_part
            .parse::<u128>()
            .map_err(|_| "size must be between 1 byte and u64::MAX")?
    };
    let int_bytes = int_val
        .checked_mul(multiplier)
        .ok_or("size must be between 1 byte and u64::MAX")?;

    // Scale fractional digits with exact checked integer arithmetic (truncating only sub-byte
    // remainders). Processing right-to-left preserves the exact floor `floor(frac * multiplier)`
    // across arbitrarily many digits (e.g. `0.00000095367431640625MiB == 1 byte`) without ever
    // overflowing `u128`, because `carry <= multiplier <= 1024^4`.
    let mut frac_bytes: u128 = 0;
    for digit in frac_part.bytes().rev() {
        let cur = u128::from(digit - b'0') * multiplier + frac_bytes;
        frac_bytes = cur / 10;
    }

    let total = int_bytes
        .checked_add(frac_bytes)
        .ok_or("size must be between 1 byte and u64::MAX")?;
    if total == 0 || total > u128::from(u64::MAX) {
        return Err("size must be between 1 byte and u64::MAX".into());
    }
    Ok(total as u64)
}

fn render_field(field: &[u8]) -> String {
    let mut rendered = String::from_utf8_lossy(field)
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    if rendered.chars().count() > 80 {
        rendered = rendered.chars().take(77).collect::<String>() + "...";
    }
    rendered
}

fn display_delimiter(delimiter: u8) -> String {
    match delimiter {
        b'\t' => "\\t".to_owned(),
        byte => (byte as char).to_string(),
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.2} {}", UNITS[unit])
}

fn rate(bytes: u64, duration: Duration) -> u64 {
    if duration.is_zero() {
        return 0;
    }
    (bytes as f64 / duration.as_secs_f64()) as u64
}

fn optional_bytes(bytes: Option<u64>) -> String {
    bytes
        .map(human_bytes)
        .unwrap_or_else(|| "unavailable".into())
}

fn current_rss_bytes() -> Option<u64> {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    let kib: u64 = std::str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(kib * 1024)
}

fn peak_rss_bytes() -> Option<u64> {
    // SAFETY: `usage` is valid writable storage and getrusage initializes it for RUSAGE_SELF.
    let usage = unsafe {
        let mut usage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) != 0 {
            return None;
        }
        usage
    };
    #[cfg(target_os = "macos")]
    return Some(usage.ru_maxrss as u64);
    #[cfg(not(target_os = "macos"))]
    return Some(usage.ru_maxrss as u64 * 1024);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::{
        FilterSamples, RAW_HEADER_COMPARE_BUFFER_BYTES, combine_command, compare_raw_headers,
        data_search_position, duplicates_command, edit_save_as_command, export_command,
        filter_command, fnv1a64_file, generate_file, latency_stats, parse_header_mode, parse_size,
        parse_sort_direction, physical_to_data_row, record_filter_sample,
        replace_all_save_as_command, sample_filtered_rows, search_command,
        sort_artifact_permissions, sort_save_as_command, transform_save_as_command,
        validate_saved_transformation, validate_sort_completion_evidence, validate_sorted_output,
        viewport_command, wait_for_save_as,
    };
    use quarry_core::{
        CaseSensitivity, ColumnTransformation, FilterOperator, FilterQuery, HeaderMode,
        IndexConfig, OpenOptions, Session, SortDirection, SortMode, SortOutcome, SortSpec,
    };

    #[test]
    fn duplicates_command_counts_and_keeps_exact_first_rows_without_clobbering() {
        for (args, message) in [
            (vec![], "duplicates requires a file path"),
            (
                vec!["missing.csv"],
                "duplicates requires --columns or --all-fields",
            ),
            (
                vec!["missing.csv", "--columns", "0"],
                "duplicate columns must be at least 1",
            ),
            (
                vec!["missing.csv", "--columns", "1,1"],
                "duplicate columns must be unique",
            ),
            (
                vec!["missing.csv", "--columns", "1", "--cancel-after-bytes", "0"],
                "cancel-after-bytes must be non-zero",
            ),
            (
                vec!["missing.csv", "--columns", "1", "--cache-state", "other"],
                "--cache-state must be unknown, cold, or warm",
            ),
        ] {
            assert_eq!(
                duplicates_command(args.into_iter().map(str::to_owned).collect())
                    .unwrap_err()
                    .to_string(),
                message
            );
        }
        for columns in ["", "1,", "-1", "a", "184467440737095516160"] {
            assert!(
                duplicates_command(vec![
                    "missing.csv".into(),
                    "--columns".into(),
                    columns.into()
                ])
                .is_err()
            );
        }
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-duplicates-cli-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let insensitive = directory.join("insensitive.csv");
        let sensitive = directory.join("sensitive.csv");
        let source_bytes = b"\xEF\xBB\xBFkey,payload,group\r\nA,\"first,\nline\",x\r\na,later,X\r\nB,first\r\nb,later,\"\"\r\nB,last,\r\nA,\"first,\nline\",x";
        fs::write(&source, source_bytes).unwrap();
        let args = vec![
            source.to_string_lossy().into_owned(),
            "--columns".into(),
            "1,3".into(),
            "--header".into(),
            "first-row".into(),
        ];
        let candidate_directories = || {
            let prefix = format!("quarry-duplicates-{}-", std::process::id());
            fs::read_dir(quarry_core::default_temp_dir())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .filter(|name| name.to_string_lossy().starts_with(&prefix))
                .collect::<std::collections::BTreeSet<_>>()
        };
        let before = candidate_directories();
        duplicates_command(args.clone()).unwrap();
        assert_eq!(candidate_directories(), before);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);

        let mut with_output = args.clone();
        with_output.extend([
            "--output".into(),
            insensitive.to_string_lossy().into_owned(),
        ]);
        duplicates_command(with_output.clone()).unwrap();
        let expected = b"\xEF\xBB\xBFkey,payload,group\r\nA,\"first,\nline\",x\r\nB,first\r\n";
        assert_eq!(fs::read(&insensitive).unwrap(), expected);
        assert!(duplicates_command(with_output).is_err());
        assert_eq!(fs::read(&insensitive).unwrap(), expected);

        let mut with_case = args.clone();
        with_case.extend([
            "--match-case".into(),
            "--output".into(),
            sensitive.to_string_lossy().into_owned(),
        ]);
        duplicates_command(with_case).unwrap();
        assert_eq!(fs::read(&sensitive).unwrap(), b"\xEF\xBB\xBFkey,payload,group\r\nA,\"first,\nline\",x\r\na,later,X\r\nB,first\r\nb,later,\"\"\r\n");

        let mut same_source = args;
        same_source.extend(["--output".into(), source.to_string_lossy().into_owned()]);
        assert!(duplicates_command(same_source).is_err());
        assert_eq!(fs::read(&source).unwrap(), source_bytes);

        let headerless = directory.join("headerless.tsv");
        let headerless_output = directory.join("retained.tsv");
        fs::write(&headerless, b"1\tfirst\n1\tsecond\n2\tlast").unwrap();
        duplicates_command(vec![
            headerless.to_string_lossy().into_owned(),
            "--columns".into(),
            "1".into(),
            "--header".into(),
            "none".into(),
            "--delimiter".into(),
            "\\t".into(),
            "--output".into(),
            headerless_output.to_string_lossy().into_owned(),
        ])
        .unwrap();
        assert_eq!(fs::read(&headerless_output).unwrap(), b"1\tfirst\n2\tlast");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn duplicates_command_cancellation_preserves_source_and_cleans_output() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-duplicates-cancel-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("retained.csv");
        let scratch = directory.join("scratch");
        fs::create_dir(&scratch).unwrap();
        generate_file(&source, 64 * 1024 * 1024, 11, b',', 7).unwrap();
        let source_hash = fnv1a64_file(&source).unwrap();
        duplicates_command(vec![
            source.to_string_lossy().into_owned(),
            "--columns".into(),
            "1".into(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--temp-dir".into(),
            scratch.to_string_lossy().into_owned(),
            "--cancel-after-bytes".into(),
            "1".into(),
        ])
        .unwrap();
        assert!(!destination.exists());
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
        assert_eq!(fnv1a64_file(&source).unwrap(), source_hash);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn temporary_directory_commands_preserve_source_and_clean_selected_location() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-temporary-directory-cli-{}-{suffix}",
            std::process::id()
        ));
        let scratch = directory.join("scratch");
        fs::create_dir_all(&scratch).unwrap();
        let source = directory.join("source.csv");
        let retained = directory.join("retained.csv");
        let sorted = directory.join("sorted.csv");
        let source_bytes = b"key,note\r\nb,first\r\na,second\r\nb,last\r\n";
        fs::write(&source, source_bytes).unwrap();
        let duplicate_args = vec![
            source.to_string_lossy().into_owned(),
            "--columns".into(),
            "1".into(),
            "--header".into(),
            "first-row".into(),
            "--temp-dir".into(),
            scratch.to_string_lossy().into_owned(),
        ];
        duplicates_command(duplicate_args.clone()).unwrap();
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        let mut duplicate_output_args = duplicate_args.clone();
        duplicate_output_args.extend(["--output".into(), retained.to_string_lossy().into_owned()]);
        duplicates_command(duplicate_output_args).unwrap();
        assert_eq!(
            fs::read(&retained).unwrap(),
            b"key,note\r\nb,first\r\na,second\r\n"
        );
        let sort_args = vec![
            source.to_string_lossy().into_owned(),
            sorted.to_string_lossy().into_owned(),
            "--column".into(),
            "1".into(),
            "--order".into(),
            "asc".into(),
            "--header".into(),
            "first-row".into(),
            "--temp-dir".into(),
            scratch.to_string_lossy().into_owned(),
        ];
        sort_save_as_command(sort_args.clone()).unwrap();
        assert_eq!(
            fs::read(&sorted).unwrap(),
            b"key,note\r\na,second\r\nb,first\r\nb,last\r\n"
        );
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        fs::remove_file(&sorted).unwrap();

        for invalid in [directory.join("missing"), source.clone()] {
            let mut duplicate_invalid = duplicate_args.clone();
            *duplicate_invalid.last_mut().unwrap() = invalid.to_string_lossy().into_owned();
            assert!(duplicates_command(duplicate_invalid).is_err());
            let mut sort_invalid = sort_args.clone();
            *sort_invalid.last_mut().unwrap() = invalid.to_string_lossy().into_owned();
            assert!(sort_save_as_command(sort_invalid).is_err());
            assert!(!sorted.exists());
            assert!(!invalid.is_dir());
        }
        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn summarizes_viewport_latency_and_rejects_empty_workloads() {
        let mut samples = [1, 2, 3, 4, 100].map(Duration::from_millis);
        let stats = latency_stats(&mut samples);
        assert_eq!(stats.min, Duration::from_millis(1));
        assert_eq!(stats.p50, Duration::from_millis(3));
        assert_eq!(stats.p95, Duration::from_millis(100));
        assert_eq!(stats.max, Duration::from_millis(100));
        assert_eq!(stats.total, Duration::from_millis(110));
        assert_eq!(stats.count, 5);

        let error = viewport_command(vec!["--iterations".into(), "0".into()]).unwrap_err();
        assert_eq!(error.to_string(), "iterations and rows must be non-zero");

        let error = viewport_command(vec!["--live".into(), "--interval-ms".into(), "0".into()])
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "interval and chunk bytes must be non-zero"
        );

        let error = viewport_command(vec!["--chunk-bytes".into(), "0".into()]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "interval and chunk bytes must be non-zero"
        );

        let error = viewport_command(vec![
            "--live".into(),
            "--iterations".into(),
            "1000".into(),
            "--interval-ms".into(),
            "1000".into(),
        ])
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "live viewport schedule must not exceed 60 seconds"
        );
    }

    #[test]
    fn validates_search_arguments_and_converts_data_coordinates() {
        let error = search_command(Vec::new()).unwrap_err();
        assert_eq!(error.to_string(), "search requires a file path");

        let error = search_command(vec!["missing.csv".into()]).unwrap_err();
        assert_eq!(error.to_string(), "search requires --query");

        for (option, expected) in [
            ("--start-row", "start row and column must be at least 1"),
            ("--start-column", "start row and column must be at least 1"),
            (
                "--cancel-after-bytes",
                "cancel-after-bytes must be non-zero",
            ),
        ] {
            let error = search_command(vec![
                "missing.csv".into(),
                "--query".into(),
                "needle".into(),
                option.into(),
                "0".into(),
            ])
            .unwrap_err();
            assert_eq!(error.to_string(), expected);
        }

        let error = search_command(vec!["missing.csv".into(), "--query".into(), String::new()])
            .unwrap_err();
        assert_eq!(error.to_string(), "query must not be empty");

        let error = search_command(vec![
            "missing.csv".into(),
            "--query".into(),
            "needle".into(),
            "--cache-state".into(),
            "hot".into(),
        ])
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "--cache-state must be unknown, cold, or warm"
        );

        let error = search_command(vec![
            "missing.csv".into(),
            "--query".into(),
            "needle".into(),
            "--cache-state".into(),
            "cold".into(),
        ])
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "search cannot be cold because indexing reads the file first"
        );

        let with_header = data_search_position(1, 1, true).unwrap();
        assert_eq!((with_header.row, with_header.column), (1, 0));
        assert_eq!(physical_to_data_row(with_header.row, true), 1);

        let without_header = data_search_position(42, 3, false).unwrap();
        assert_eq!((without_header.row, without_header.column), (41, 2));
        assert_eq!(physical_to_data_row(without_header.row, false), 42);

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "quarry-search-command-{}-{suffix}.csv",
            std::process::id()
        ));
        fs::write(&path, b"name,value\none,needle\n").unwrap();
        search_command(vec![
            path.to_string_lossy().into_owned(),
            "--query".into(),
            "needle".into(),
        ])
        .unwrap();

        let error = search_command(vec![
            path.to_string_lossy().into_owned(),
            "--query".into(),
            "missing".into(),
            "--cancel-after-bytes".into(),
            fs::metadata(&path).unwrap().len().to_string(),
        ])
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cancel-after-bytes must be less than the searchable byte span"
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn validates_filter_arguments_and_reads_bounded_samples() {
        let error = filter_command(Vec::new()).unwrap_err();
        assert_eq!(error.to_string(), "filter requires a file path");

        let error = filter_command(vec!["missing.csv".into()]).unwrap_err();
        assert_eq!(error.to_string(), "filter requires --column");

        for (args, expected) in [
            (
                vec!["missing.csv", "--column", "1"],
                "filter requires --operator",
            ),
            (
                vec!["missing.csv", "--column", "1", "--operator", "equals"],
                "filter requires --value",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "0",
                    "--operator",
                    "equals",
                    "--value",
                    "x",
                ],
                "filter column must be at least 1",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "contains",
                    "--value",
                    "",
                ],
                "contains filter value must not be empty",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "wildcard",
                    "--value",
                    "x",
                ],
                "--operator must be contains, equals, not-equals, regex, gt, gte, lt, lte, or between",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "equals",
                    "--value",
                    "x",
                    "--cancel-after-bytes",
                    "0",
                ],
                "cancel-after-bytes must be non-zero",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "equals",
                    "--value",
                    "x",
                    "--cache-state",
                    "hot",
                ],
                "--cache-state must be unknown, cold, or warm",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "equals",
                    "--value",
                    "x",
                    "--and",
                    "2",
                    "equals",
                ],
                "--and requires COLUMN OPERATOR VALUE [UPPER]",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "equals",
                    "--value",
                    "x",
                    "--and",
                    "0",
                    "equals",
                    "x",
                ],
                "AND filter column must be at least 1",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "equals",
                    "--value",
                    "x",
                    "--and",
                    "2",
                    "contains",
                    "",
                ],
                "AND contains filter value must not be empty",
            ),
            (
                vec![
                    "missing.csv",
                    "--column",
                    "1",
                    "--operator",
                    "equals",
                    "--value",
                    "x",
                    "--and",
                    "2",
                    "wildcard",
                    "x",
                ],
                "--and operator must be contains, equals, not-equals, regex, gt, gte, lt, lte, or between",
            ),
        ] {
            let error = filter_command(args.into_iter().map(str::to_owned).collect()).unwrap_err();
            assert_eq!(error.to_string(), expected);
        }

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "quarry-filter-command-{}-{suffix}.csv",
            std::process::id()
        ));
        fs::write(
            &path,
            b"name,note\none,\"line one\nline two\"\ntwo,needle\nthree,needle\nfour,\n",
        )
        .unwrap();

        for (operator, value) in [
            ("contains", "line one\nline two"),
            ("equals", "needle"),
            ("not-equals", "needle"),
            ("equals", ""),
            ("not-equals", ""),
        ] {
            filter_command(vec![
                path.to_string_lossy().into_owned(),
                "--column".into(),
                "2".into(),
                "--operator".into(),
                operator.into(),
                "--value".into(),
                value.into(),
            ])
            .unwrap();
        }

        let session = Session::open(
            &path,
            OpenOptions {
                header_mode: HeaderMode::FirstRow,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let index = session
            .start_filter(FilterQuery::single(
                1,
                FilterOperator::Equals,
                b"needle".to_vec(),
            ))
            .unwrap()
            .wait()
            .unwrap();
        let samples = sample_filtered_rows(&session, &index).unwrap();
        let mut expected = FilterSamples::default();
        for found in session.read_filtered_rows(&index, 0, 2).unwrap() {
            record_filter_sample(&mut expected, &found);
        }
        assert_eq!(index.matches_found(), 2);
        assert_eq!(samples.rows_read, 2);
        assert_eq!(samples.checksum, expected.checksum);

        let error = filter_command(vec![
            path.to_string_lossy().into_owned(),
            "--column".into(),
            "1".into(),
            "--operator".into(),
            "contains".into(),
            "--value".into(),
            "missing".into(),
            "--cancel-after-bytes".into(),
            fs::metadata(&path).unwrap().len().to_string(),
        ])
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cancel-after-bytes must be less than file size"
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn filter_command_accepts_repeatable_and_predicates() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "quarry-filter-and-command-{}-{suffix}.csv",
            std::process::id()
        ));
        fs::write(
            &path,
            b"name,state,status,kind\none,TX,active,gold\ntwo,TX,active,silver\nthree,TX,inactive,gold\nfour,CA,active,gold\nfive,TX,active,gold\n",
        )
        .unwrap();

        let mut and_args = vec![
            path.to_string_lossy().into_owned(),
            "--column".into(),
            "2".into(),
            "--operator".into(),
            "equals".into(),
            "--value".into(),
            "TX".into(),
        ];
        and_args.extend([
            "--and".into(),
            "3".into(),
            "equals".into(),
            "active".into(),
            "--and".into(),
            "4".into(),
            "equals".into(),
            "gold".into(),
        ]);
        filter_command(and_args).unwrap();

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn numeric_filter_and_export_commands_validate_bounds_and_preserve_records() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-numeric-filter-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("filtered.csv");
        let original = b"amount,state\r\n-1,keep\r\n0,keep\r\n1,keep\r\n1.00000000000000000001,keep\r\n2,skip\r\nNaN,keep\r\n,keep\r\nmissing\r\n";
        fs::write(&source, original).unwrap();

        for (operator, bound, upper, expected) in [
            ("gt", "1", None, "1.00000000000000000001,keep\r\n2,skip\r\n"),
            (
                "gte",
                "1",
                None,
                "1,keep\r\n1.00000000000000000001,keep\r\n2,skip\r\n",
            ),
            ("lt", "0", None, "-1,keep\r\n"),
            ("lte", "0", None, "-1,keep\r\n0,keep\r\n"),
            ("between", "0", Some("1"), "0,keep\r\n1,keep\r\n"),
        ] {
            let mut args = vec![
                source.to_string_lossy().into_owned(),
                "--column".into(),
                "1".into(),
                "--operator".into(),
                operator.into(),
                "--value".into(),
                bound.into(),
            ];
            if let Some(upper) = upper {
                args.extend(["--upper-bound".into(), upper.into()]);
            }
            filter_command(args.clone()).unwrap();
            args.extend([
                "--output".into(),
                destination.to_string_lossy().into_owned(),
            ]);
            export_command(args).unwrap();
            assert_eq!(
                fs::read(&destination).unwrap(),
                format!("amount,state\r\n{expected}").as_bytes()
            );
            fs::remove_file(&destination).unwrap();
        }

        let mut args = vec![
            source.to_string_lossy().into_owned(),
            "--column".into(),
            "2".into(),
            "--operator".into(),
            "equals".into(),
            "--value".into(),
            "keep".into(),
            "--and".into(),
            "1".into(),
            "between".into(),
            "0".into(),
            "1".into(),
        ];
        filter_command(args.clone()).unwrap();
        args.extend([
            "--output".into(),
            destination.to_string_lossy().into_owned(),
        ]);
        export_command(args).unwrap();
        assert_eq!(
            fs::read(&destination).unwrap(),
            b"amount,state\r\n0,keep\r\n1,keep\r\n"
        );
        fs::remove_file(&destination).unwrap();

        for options in [
            vec!["--operator", "gt", "--value", ""],
            vec!["--operator", "gte", "--value", "NaN"],
            vec!["--operator", "lt", "--value", "1,000"],
            vec!["--operator", "lte", "--value", "no"],
            vec!["--operator", "between", "--value", "0"],
            vec!["--operator", "between", "--value", "0", "--upper-bound", ""],
            vec![
                "--operator",
                "between",
                "--value",
                "0",
                "--upper-bound",
                "inf",
            ],
            vec![
                "--operator",
                "between",
                "--value",
                "2",
                "--upper-bound",
                "1",
            ],
            vec!["--operator", "equals", "--value", "1", "--upper-bound", "2"],
            vec![
                "--operator",
                "gt",
                "--value",
                "1",
                "--and",
                "2",
                "between",
                "0",
            ],
            vec![
                "--operator",
                "gt",
                "--value",
                "1",
                "--and",
                "2",
                "between",
                "2",
                "1",
            ],
        ] {
            let mut args = vec![
                source.to_string_lossy().into_owned(),
                "--column".into(),
                "1".into(),
            ];
            args.extend(options.into_iter().map(str::to_owned));
            assert!(filter_command(args.clone()).is_err());
            args.extend([
                "--output".into(),
                destination.to_string_lossy().into_owned(),
            ]);
            assert!(export_command(args).is_err());
            assert!(!destination.exists());
        }
        assert_eq!(fs::read(&source).unwrap(), original);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn and_between_reports_missing_upper_bound_before_an_option() {
        let args: Vec<String> = [
            "source.csv",
            "--column",
            "1",
            "--operator",
            "gt",
            "--value",
            "0",
            "--and",
            "2",
            "between",
            "-2",
            "--cache-state",
            "warm",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let expected = "--and between requires an upper bound";
        assert_eq!(
            filter_command(args.clone()).unwrap_err().to_string(),
            expected
        );
        assert_eq!(export_command(args).unwrap_err().to_string(), expected);

        let args =
            ["--and", "2", "between", "-2", "-1", "--cache-state", "warm"].map(str::to_owned);
        let mut cursor = 0;
        let predicate = super::parse_and_filter(&args, &mut cursor).unwrap();
        assert_eq!(predicate.upper_bound.as_deref(), Some(b"-1".as_slice()));
        assert_eq!(cursor, 4);
    }

    #[test]
    fn filter_command_exercises_cancellation_branch() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "quarry-filter-cancellation-{}-{suffix}.csv",
            std::process::id()
        ));
        generate_file(&path, 64 * 1024 * 1024, 11, b',', 7).unwrap();
        filter_command(vec![
            path.to_string_lossy().into_owned(),
            "--column".into(),
            "1".into(),
            "--operator".into(),
            "contains".into(),
            "--value".into(),
            "QUARRY_NO_MATCH_9F7B2C".into(),
            "--cancel-after-bytes".into(),
            "1".into(),
        ])
        .unwrap();
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn export_command_preserves_raw_records_and_source() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-export-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("filtered.csv");
        let source_bytes = b"name,note,state\r\none,\"line, \"\"one\"\"\r\nline two\",TX\r\ntwo,plain,CA\r\nthree,\"other\",TX\r\n";
        let expected = b"name,note,state\r\none,\"line, \"\"one\"\"\r\nline two\",TX\r\nthree,\"other\",TX\r\n";
        fs::write(&source, source_bytes).unwrap();

        export_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--column".into(),
            "3".into(),
            "--operator".into(),
            "equals".into(),
            "--value".into(),
            "TX".into(),
        ])
        .unwrap();

        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(fs::read(&destination).unwrap(), expected);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn export_command_cancellation_leaves_no_output_or_temporary_file() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-export-cancellation-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("filtered.csv");
        generate_file(&source, 64 * 1024 * 1024, 11, b',', 7).unwrap();

        export_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--column".into(),
            "1".into(),
            "--operator".into(),
            "contains".into(),
            "--value".into(),
            "QUARRY_NO_MATCH_9F7B2C".into(),
            "--cancel-after-bytes".into(),
            "1".into(),
        ])
        .unwrap();

        assert!(!destination.exists());
        let names = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0], source.file_name().unwrap());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn edit_save_as_command_validates_sparse_cells_and_preserves_source() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-edit-save-as-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("edited.csv");
        let source_bytes = b"name,note,state\r\none,\"line, \"\"one\"\"\r\nline two\",TX\r\ntwo,plain,CA\r\nthree,other,WA";
        let expected = b"name,note,state\r\none,\"changed, \"\"quoted\"\"\nnext\",TX\r\ntwo,plain,CA\r\nthree,other,TX";
        fs::write(&source, source_bytes).unwrap();

        edit_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--edit".into(),
            "1".into(),
            "2".into(),
            "changed, \"quoted\"\nnext".into(),
            "--edit".into(),
            "3".into(),
            "3".into(),
            "TX".into(),
        ])
        .unwrap();

        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(fs::read(&destination).unwrap(), expected);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn edit_save_as_command_reuses_the_resolved_source_dialect_for_validation() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-edit-save-as-dialect-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.tsv");
        let destination = directory.join("edited.tsv");
        fs::write(&source, b"1\t2\n3\t4\n").unwrap();

        edit_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--edit".into(),
            "1".into(),
            "2".into(),
            "a,b,c".into(),
            "--edit".into(),
            "2".into(),
            "2".into(),
            "d,e,f".into(),
        ])
        .unwrap();

        assert_eq!(fs::read(&source).unwrap(), b"1\t2\n3\t4\n");
        assert_eq!(fs::read(&destination).unwrap(), b"1\ta,b,c\n3\td,e,f\n");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn edit_save_as_command_rejects_invalid_and_duplicate_edits() {
        let error = edit_save_as_command(Vec::new()).unwrap_err();
        assert_eq!(error.to_string(), "edit-save-as requires a file path");

        let error = edit_save_as_command(vec!["missing.csv".into()]).unwrap_err();
        assert_eq!(error.to_string(), "edit-save-as requires --output");

        let error = edit_save_as_command(vec![
            "missing.csv".into(),
            "--output".into(),
            "output.csv".into(),
        ])
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "edit-save-as requires at least one --edit"
        );

        for (row, column) in [("0", "1"), ("1", "0")] {
            let error = edit_save_as_command(vec![
                "missing.csv".into(),
                "--output".into(),
                "output.csv".into(),
                "--edit".into(),
                row.into(),
                column.into(),
                "value".into(),
            ])
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                "edit data row and column must be at least 1"
            );
        }

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-edit-save-as-duplicate-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("edited.csv");
        fs::write(&source, b"name,value\none,1\n").unwrap();
        let error = edit_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--edit".into(),
            "1".into(),
            "2".into(),
            "first".into(),
            "--edit".into(),
            "1".into(),
            "2".into(),
            "second".into(),
        ])
        .unwrap_err();
        assert_eq!(error.to_string(), "duplicate edit for data row 1, column 2");
        assert!(!destination.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn edit_save_as_command_cancellation_preserves_source_and_cleans_output() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-edit-save-as-cancellation-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("edited.csv");
        generate_file(&source, 64 * 1024 * 1024, 11, b',', 7).unwrap();
        let source_size = fs::metadata(&source).unwrap().len();

        edit_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--edit".into(),
            "1".into(),
            "1".into(),
            "cancelled".into(),
            "--cancel-after-bytes".into(),
            "1".into(),
        ])
        .unwrap();

        assert_eq!(fs::metadata(&source).unwrap().len(), source_size);
        assert!(!destination.exists());
        let names = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0], source.file_name().unwrap());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn replace_all_save_as_is_exact_and_cancellation_cleans_private_output() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-replace-all-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("replaced.csv");
        let source_bytes = b"name,note\none,alpha alpha\ntwo,beta\n";
        fs::write(&source, source_bytes).unwrap();

        replace_all_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            destination.to_string_lossy().into_owned(),
            "--query".into(),
            "alpha".into(),
            "--replacement".into(),
            "gamma".into(),
        ])
        .unwrap();

        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(
            fs::read(&destination).unwrap(),
            b"name,note\none,gamma gamma\ntwo,beta\n"
        );

        let cancellation_directory = directory.join("cancel");
        fs::create_dir(&cancellation_directory).unwrap();
        let cancellation_source = cancellation_directory.join("source.csv");
        let cancellation_destination = cancellation_directory.join("replaced.csv");
        generate_file(&cancellation_source, 64 * 1024 * 1024, 11, b',', 7).unwrap();
        let source_size = fs::metadata(&cancellation_source).unwrap().len();
        replace_all_save_as_command(vec![
            cancellation_source.to_string_lossy().into_owned(),
            "--output".into(),
            cancellation_destination.to_string_lossy().into_owned(),
            "--query".into(),
            "a".into(),
            "--replacement".into(),
            "A".into(),
            "--cancel-after-bytes".into(),
            "1".into(),
        ])
        .unwrap();

        assert_eq!(
            fs::metadata(&cancellation_source).unwrap().len(),
            source_size
        );
        assert!(!cancellation_destination.exists());
        let names = fs::read_dir(&cancellation_directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(names, vec![cancellation_source.file_name().unwrap()]);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sort_save_as_parses_required_arguments_and_dialect_overrides() {
        assert!(matches!(
            parse_sort_direction("asc").unwrap(),
            SortDirection::Ascending
        ));
        assert!(matches!(
            parse_sort_direction("desc").unwrap(),
            SortDirection::Descending
        ));
        assert_eq!(
            parse_sort_direction("ascending").unwrap_err().to_string(),
            "--order must be asc or desc"
        );
        assert_eq!(parse_header_mode("auto").unwrap(), HeaderMode::Auto);
        assert_eq!(
            parse_header_mode("first-row").unwrap(),
            HeaderMode::FirstRow
        );
        assert_eq!(parse_header_mode("none").unwrap(), HeaderMode::NoHeader);
        assert_eq!(
            parse_header_mode("yes").unwrap_err().to_string(),
            "--header must be auto, first-row, or none"
        );

        for (args, expected) in [
            (vec![], "sort-save-as requires a source file path"),
            (
                vec!["source.csv", "sorted.csv", "--mode", "numeric"],
                "--mode must be text, natural, number, date, characters, words, shuffle, or reverse",
            ),
            (
                vec!["source.csv"],
                "sort-save-as requires a destination file path",
            ),
            (
                vec!["source.csv", "sorted.csv"],
                "sort-save-as requires --column for this sort mode (omit only with --mode shuffle|reverse)",
            ),
            (
                vec!["source.csv", "sorted.csv", "--column", "1"],
                "sort-save-as requires --order asc|desc for this sort mode (omit only with --mode shuffle|reverse)",
            ),
            (
                vec![
                    "source.csv",
                    "sorted.csv",
                    "--column",
                    "0",
                    "--order",
                    "asc",
                ],
                "sort column must be at least 1",
            ),
            (
                vec![
                    "source.csv",
                    "sorted.csv",
                    "--column",
                    "1",
                    "--order",
                    "asc",
                    "--cancel-after-bytes",
                    "0",
                ],
                "cancel-after-bytes must be non-zero",
            ),
        ] {
            let error =
                sort_save_as_command(args.into_iter().map(str::to_owned).collect()).unwrap_err();
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn sort_file_hash_is_deterministic() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "quarry-sort-hash-{}-{suffix}.txt",
            std::process::id()
        ));
        fs::write(&path, b"").unwrap();
        assert_eq!(fnv1a64_file(&path).unwrap(), 0xcbf2_9ce4_8422_2325);
        fs::write(&path, b"a").unwrap();
        assert_eq!(fnv1a64_file(&path).unwrap(), 0xaf63_dc4c_8601_ec8c);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn sort_completion_requires_multiset_and_stable_tie_evidence() {
        validate_sort_completion_evidence(true, true).unwrap();
        assert_eq!(
            validate_sort_completion_evidence(false, true)
                .unwrap_err()
                .to_string(),
            "sort did not verify record multiset preservation"
        );
        assert_eq!(
            validate_sort_completion_evidence(true, false)
                .unwrap_err()
                .to_string(),
            "sort did not verify stable equal-key ordering"
        );
    }

    #[test]
    fn sort_artifact_permissions_report_observed_mode_or_not_published() {
        assert_eq!(
            sort_artifact_permissions(None).unwrap(),
            "n/a (not published)"
        );

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "quarry-sort-permissions-{}-{suffix}.tmp",
            std::process::id()
        ));
        fs::write(&path, b"artifact").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mut permissions = fs::metadata(&path).unwrap().permissions();
            permissions.set_mode(0o640);
            fs::set_permissions(&path, permissions).unwrap();
            assert_eq!(
                sort_artifact_permissions(Some(&path)).unwrap(),
                "0640 (observed Unix mode)"
            );
        }
        #[cfg(not(unix))]
        assert_eq!(
            sort_artifact_permissions(Some(&path)).unwrap(),
            "n/a (Unix mode unavailable)"
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn raw_header_comparison_streams_a_single_record_header() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-sort-raw-header-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let header = vec![b'a'; RAW_HEADER_COMPARE_BUFFER_BYTES * 2 + 17];
        fs::write(&source, &header).unwrap();
        fs::write(&destination, &header).unwrap();

        let open = |path| {
            Session::open(
                path,
                OpenOptions {
                    rows: 1,
                    delimiter: Some(b','),
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
            )
            .unwrap()
        };
        let source_session = open(&source);
        let source_index = source_session
            .start_indexing(IndexConfig::default())
            .unwrap()
            .wait()
            .unwrap();
        let destination_session = open(&destination);
        let destination_index = destination_session
            .start_indexing(IndexConfig::default())
            .unwrap()
            .wait()
            .unwrap();

        assert_eq!(
            compare_raw_headers(
                &source,
                &source_session,
                &source_index,
                &destination,
                &destination_session,
                &destination_index,
            )
            .unwrap(),
            Some(header.len() as u64)
        );

        let mut changed = header;
        *changed.last_mut().unwrap() = b'b';
        fs::write(&destination, changed).unwrap();
        assert_eq!(
            compare_raw_headers(
                &source,
                &source_session,
                &source_index,
                &destination,
                &destination_session,
                &destination_index,
            )
            .unwrap_err()
            .to_string(),
            "sorted output raw header changed"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sort_save_as_writes_exact_stable_output_and_preserves_source() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-sort-save-as-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.psv");
        let destination = directory.join("sorted.psv");
        let source_bytes = b"name|note\r\nbeta|\"line one\nline two\"\r\nalpha|\"comma, value\"\r\nalpha|plain\r\n";
        let expected = b"name|note\r\nalpha|\"comma, value\"\r\nalpha|plain\r\nbeta|\"line one\nline two\"\r\n";
        fs::write(&source, source_bytes).unwrap();

        sort_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            destination.to_string_lossy().into_owned(),
            "--column".into(),
            "1".into(),
            "--order".into(),
            "asc".into(),
            "--delimiter".into(),
            "|".into(),
            "--header".into(),
            "first-row".into(),
        ])
        .unwrap();

        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(fs::read(&destination).unwrap(), expected);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&destination).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sort_validation_measures_adopted_index_and_supports_fallback() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-sort-index-handoff-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        let mut contents = String::from("key,note\n");
        for row in (0..8_200).rev() {
            contents.push_str(&format!("{row:04},\"line\n{row}\"\n"));
        }
        fs::write(&source, &contents).unwrap();
        let source = Session::open(&source, OpenOptions::default()).unwrap();
        let source_index = source
            .start_indexing(IndexConfig::default())
            .unwrap()
            .wait()
            .unwrap();
        let spec = SortSpec {
            column: 0,
            direction: SortDirection::Ascending,
            mode: SortMode::Text,
            case_sensitivity: CaseSensitivity::Sensitive,
        };
        let SortOutcome::Complete(summary) = source
            .start_create_sorted_working_copy(BTreeMap::new(), BTreeMap::new(), spec, &destination)
            .unwrap()
            .wait()
            .unwrap()
        else {
            panic!("sort cancelled");
        };
        let available = summary.output_index.is_some();
        assert!(available || !cfg!(target_os = "macos"));
        for completed_index in [summary.output_index, None] {
            let expected_handoff = completed_index.is_some();
            let validation =
                validate_sorted_output(&source, &source_index, &destination, spec, completed_index)
                    .unwrap();
            assert_eq!(validation.data_rows, 8_200);
            assert_eq!(validation.header_bytes, Some(9));
            assert_eq!(validation.index_handoff_elapsed.is_some(), expected_handoff);
            assert_eq!(
                validation.index_handoff_sample_rows,
                if expected_handoff { 3 } else { 0 }
            );
        }
        assert_eq!(fs::read_to_string(source.path()).unwrap(), contents);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn numeric_sort_command_preserves_precision_ties_and_source() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-numeric-sort-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let original =
            b"amount,id\n10,a\n2,b\n02.00,c\n-1.5,d\n,e\n9007199254740993,f\n9007199254740992,g\n";
        fs::write(&source, original).unwrap();
        for (order, expected) in [
            (
                "asc",
                "amount,id\n,e\n-1.5,d\n2,b\n02.00,c\n10,a\n9007199254740992,g\n9007199254740993,f\n",
            ),
            (
                "desc",
                "amount,id\n9007199254740993,f\n9007199254740992,g\n10,a\n2,b\n02.00,c\n-1.5,d\n,e\n",
            ),
        ] {
            let destination = directory.join(format!("{order}.csv"));
            sort_save_as_command(vec![
                source.to_string_lossy().into_owned(),
                destination.to_string_lossy().into_owned(),
                "--column".into(),
                "1".into(),
                "--order".into(),
                order.into(),
                "--mode".into(),
                "number".into(),
                "--header".into(),
                "first-row".into(),
            ])
            .unwrap();
            assert_eq!(fs::read(&destination).unwrap(), expected.as_bytes());
        }
        assert_eq!(fs::read(&source).unwrap(), original);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn date_sort_command_requires_format_and_preserves_instants_ties_and_source() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-date-sort-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let original = b"time,id\n2026-01-01T01:00:00+02:00,a\n2025-12-31T23:00:00Z,b\n2025-12-31T22:59:59.999999999Z,c\n,d\n";
        fs::write(&source, original).unwrap();
        for args in [
            vec!["--mode", "date"],
            vec!["--date-format", "ymd"],
            vec!["--mode", "date", "--date-format", "auto"],
        ] {
            let mut arguments = vec![
                source.to_string_lossy().into_owned(),
                directory.join("invalid.csv").to_string_lossy().into_owned(),
            ];
            arguments.extend(args.into_iter().map(str::to_owned));
            assert!(sort_save_as_command(arguments).is_err());
            assert!(!directory.join("invalid.csv").exists());
        }
        for (order, expected) in [
            (
                "asc",
                "time,id\n,d\n2025-12-31T22:59:59.999999999Z,c\n2026-01-01T01:00:00+02:00,a\n2025-12-31T23:00:00Z,b\n",
            ),
            (
                "desc",
                "time,id\n2026-01-01T01:00:00+02:00,a\n2025-12-31T23:00:00Z,b\n2025-12-31T22:59:59.999999999Z,c\n,d\n",
            ),
        ] {
            let destination = directory.join(format!("{order}.csv"));
            sort_save_as_command(vec![
                source.to_string_lossy().into_owned(),
                destination.to_string_lossy().into_owned(),
                "--column".into(),
                "1".into(),
                "--order".into(),
                order.into(),
                "--mode".into(),
                "date".into(),
                "--date-format".into(),
                "rfc3339".into(),
                "--header".into(),
                "first-row".into(),
            ])
            .unwrap();
            assert_eq!(fs::read(&destination).unwrap(), expected.as_bytes());
        }
        assert_eq!(fs::read(&source).unwrap(), original);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn extra_sort_modes_validate_counts_reverse_and_seeded_shuffle() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-extra-sort-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let original = "key,id\nz,1\ntwo words,2\né,3\n,4\nbb,5\n\"x\ny z\",6\nlongtext,7\n";
        fs::write(&source, original).unwrap();
        for (mode, ids) in [
            ("characters", "4135672"),
            ("words", "4135726"),
            ("reverse", "7654321"),
        ] {
            let destination = directory.join(format!("{mode}.csv"));
            let mut args = vec![
                source.to_string_lossy().into_owned(),
                destination.to_string_lossy().into_owned(),
                "--mode".into(),
                mode.into(),
                "--header".into(),
                "first-row".into(),
            ];
            if mode != "reverse" {
                args.extend([
                    "--column".into(),
                    "1".into(),
                    "--order".into(),
                    "asc".into(),
                ]);
            }
            sort_save_as_command(args).unwrap();
            let result = Session::open(
                &destination,
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
            let actual = result
                .first_rows
                .iter()
                .skip(1)
                .flat_map(|row| row.fields[1].iter().copied())
                .collect::<Vec<_>>();
            assert_eq!(actual, ids.as_bytes(), "{mode}");
        }
        let mut shuffled = Vec::new();
        for (index, seed) in [7, 7, 19].into_iter().enumerate() {
            let destination = directory.join(format!("shuffle-{index}.csv"));
            sort_save_as_command(vec![
                source.to_string_lossy().into_owned(),
                destination.to_string_lossy().into_owned(),
                "--mode".into(),
                "shuffle".into(),
                "--seed".into(),
                seed.to_string(),
                "--header".into(),
                "first-row".into(),
            ])
            .unwrap();
            let result = Session::open(
                &destination,
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
            let mut ids = result
                .first_rows
                .iter()
                .skip(1)
                .flat_map(|row| row.fields[1].iter().copied())
                .collect::<Vec<_>>();
            ids.sort_unstable();
            assert_eq!(ids, b"1234567");
            shuffled.push(fs::read(destination).unwrap());
        }
        assert_eq!(shuffled[0], shuffled[1]);
        assert_ne!(shuffled[0], shuffled[2]);
        for args in [
            vec!["--mode", "reverse", "--order", "desc"],
            vec!["--mode", "reverse", "--seed", "7"],
        ] {
            let destination = directory.join("invalid.csv");
            let mut command = vec![
                source.to_string_lossy().into_owned(),
                destination.to_string_lossy().into_owned(),
            ];
            command.extend(args.into_iter().map(str::to_owned));
            assert!(sort_save_as_command(command).is_err());
            assert!(!destination.exists());
        }
        assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sort_save_as_cancellation_preserves_source_and_cleans_output() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-sort-save-as-cancellation-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("sorted.csv");
        generate_file(&source, 64 * 1024 * 1024, 11, b',', 7).unwrap();
        let source_size = fs::metadata(&source).unwrap().len();

        sort_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            destination.to_string_lossy().into_owned(),
            "--column".into(),
            "1".into(),
            "--order".into(),
            "desc".into(),
            "--header".into(),
            "first-row".into(),
            "--cancel-after-bytes".into(),
            "1".into(),
        ])
        .unwrap();

        assert_eq!(fs::metadata(&source).unwrap().len(), source_size);
        assert!(!destination.exists());
        let names = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(names, vec![source.file_name().unwrap()]);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn transform_save_as_command_validates_split_and_join_outputs() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-transform-save-as-command-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let split = directory.join("split.csv");
        let auto_split = directory.join("auto-split.csv");
        let joined = directory.join("joined.csv");
        let source_bytes = b"name,city,state\nAda::Lovelace,London,UK\nGrace,Arlington,US\n";
        fs::write(&source, source_bytes).unwrap();

        transform_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            auto_split.to_string_lossy().into_owned(),
            "--split-auto".into(),
            "1".into(),
            "::".into(),
        ])
        .unwrap();

        transform_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            split.to_string_lossy().into_owned(),
            "--split".into(),
            "1".into(),
            "::".into(),
            "2".into(),
            "--output-header".into(),
            "first".into(),
            "--output-header".into(),
            "last".into(),
        ])
        .unwrap();

        transform_save_as_command(vec![
            source.to_string_lossy().into_owned(),
            "--output".into(),
            joined.to_string_lossy().into_owned(),
            "--join".into(),
            "2,3".into(),
            ", ".into(),
            "--output-header".into(),
            "location".into(),
        ])
        .unwrap();

        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(
            fs::read(&split).unwrap(),
            b"first,last,city,state\nAda,Lovelace,London,UK\nGrace,,Arlington,US\n"
        );
        assert_eq!(
            fs::read(&auto_split).unwrap(),
            b"name,,city,state\nAda,Lovelace,London,UK\nGrace,,Arlington,US\n"
        );
        assert_eq!(
            fs::read(&joined).unwrap(),
            b"name,location\nAda::Lovelace,\"London, UK\"\nGrace,\"Arlington, US\"\n"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn transform_validation_handles_headered_and_headerless_bom() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "quarry-transform-save-as-bom-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let destination = directory.join("split.csv");
        fs::write(
            &source,
            b"\xEF\xBB\xBFname,city\nAda::Lovelace,London\nGrace,Arlington\n",
        )
        .unwrap();
        let session = Session::open(
            &source,
            OpenOptions {
                delimiter: Some(b','),
                header_mode: HeaderMode::FirstRow,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let transformation = ColumnTransformation::Split {
            source_column: 0,
            separator: b"::".to_vec(),
            output_count: 2,
            output_headers: Some(vec![b"first".to_vec(), b"last".to_vec()]),
        };
        let job = session
            .start_save_as_with_transformation(
                std::collections::BTreeMap::new(),
                std::collections::BTreeMap::new(),
                transformation.clone(),
                &destination,
            )
            .unwrap();
        wait_for_save_as(job, None, Duration::from_millis(1)).unwrap();

        let (samples, total_rows, _) =
            validate_saved_transformation(&session, &destination, &transformation).unwrap();
        assert_eq!((samples, total_rows), (2, 2));
        assert_eq!(
            fs::read(&destination).unwrap(),
            b"\xEF\xBB\xBFfirst,last,city\nAda,Lovelace,London\nGrace,,Arlington\n"
        );

        let headerless_source = directory.join("headerless.csv");
        let headerless_destination = directory.join("joined.csv");
        fs::write(&headerless_source, b"\xEF\xBB\xBFone,two\nthree,four\n").unwrap();
        let headerless_session = Session::open(
            &headerless_source,
            OpenOptions {
                delimiter: Some(b','),
                header_mode: HeaderMode::NoHeader,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let join = ColumnTransformation::Join {
            source_columns: vec![1, 0],
            separator: b",\n".to_vec(),
            output_header: None,
        };
        let job = headerless_session
            .start_save_as_with_transformation(
                std::collections::BTreeMap::new(),
                std::collections::BTreeMap::new(),
                join.clone(),
                &headerless_destination,
            )
            .unwrap();
        wait_for_save_as(job, None, Duration::from_millis(1)).unwrap();
        validate_saved_transformation(&headerless_session, &headerless_destination, &join).unwrap();
        assert_eq!(
            fs::read(&headerless_destination).unwrap(),
            b"\xEF\xBB\xBF\"two,\none\"\n\"four,\nthree\"\n"
        );

        let quoted_bom_source = directory.join("quoted-bom.csv");
        let quoted_bom_destination = directory.join("quoted-bom-joined.csv");
        fs::write(&quoted_bom_source, b"\"\xEF\xBB\xBFone\",two\n").unwrap();
        let quoted_bom_session = Session::open(
            &quoted_bom_source,
            OpenOptions {
                delimiter: Some(b','),
                header_mode: HeaderMode::NoHeader,
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let quoted_bom_join = ColumnTransformation::Join {
            source_columns: vec![1, 0],
            separator: b"|".to_vec(),
            output_header: None,
        };
        let job = quoted_bom_session
            .start_save_as_with_transformation(
                std::collections::BTreeMap::new(),
                std::collections::BTreeMap::new(),
                quoted_bom_join.clone(),
                &quoted_bom_destination,
            )
            .unwrap();
        wait_for_save_as(job, None, Duration::from_millis(1)).unwrap();
        validate_saved_transformation(
            &quoted_bom_session,
            &quoted_bom_destination,
            &quoted_bom_join,
        )
        .unwrap();
        assert_eq!(
            fs::read(&quoted_bom_destination).unwrap(),
            b"two|\xEF\xBB\xBFone\n"
        );

        let leading_bom_source = directory.join("leading-bom.csv");
        let leading_bom_destination = directory.join("leading-bom-joined.csv");
        fs::write(&leading_bom_source, b"\"\xEF\xBB\xBFone\",two\n").unwrap();
        transform_save_as_command(vec![
            leading_bom_source.to_string_lossy().into_owned(),
            "--output".into(),
            leading_bom_destination.to_string_lossy().into_owned(),
            "--join".into(),
            "1,2".into(),
            "|".into(),
        ])
        .unwrap();
        assert_eq!(
            fs::read(&leading_bom_destination).unwrap(),
            b"\"\xEF\xBB\xBFone|two\"\n"
        );

        let empty_source = directory.join("empty-fields.csv");
        let empty_destination = directory.join("empty-fields-joined.csv");
        fs::write(&empty_source, b",").unwrap();
        transform_save_as_command(vec![
            empty_source.to_string_lossy().into_owned(),
            "--output".into(),
            empty_destination.to_string_lossy().into_owned(),
            "--join".into(),
            "1,2".into(),
            String::new(),
        ])
        .unwrap();
        assert_eq!(fs::read(&empty_destination).unwrap(), b"\"\"");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn parses_sizes_and_generates_deterministically() {
        assert_eq!(parse_size("10GB").unwrap(), 10_000_000_000);
        assert_eq!(parse_size("1GiB").unwrap(), 1_073_741_824);

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let first = std::env::temp_dir().join(format!("quarry-generator-{suffix}-1.csv"));
        let second = std::env::temp_dir().join(format!("quarry-generator-{suffix}-2.csv"));
        let first_size = generate_file(&first, 64 * 1024, 8, b',', 42).unwrap();
        let second_size = generate_file(&second, 64 * 1024, 8, b',', 42).unwrap();
        assert!(first_size >= 64 * 1024);
        assert_eq!(first_size, second_size);
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        fs::remove_file(first).unwrap();
        fs::remove_file(second).unwrap();
    }
    #[test]
    fn explicit_legacy_encoding_and_utf8_conversion_preserve_source() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("quarry-encoding-{}-{suffix}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.csv");
        let output = directory.join("unicode.csv");
        let bytes = b"name,value\r\ncaf\xe9,1\r\n";
        std::fs::write(&source, bytes).unwrap();
        super::run(vec![
            "convert-utf8".into(),
            source.display().to_string(),
            "--encoding".into(),
            "windows-1252".into(),
            "--output".into(),
            output.display().to_string(),
            "--edit".into(),
            "1".into(),
            "1".into(),
            "café 😀".into(),
        ])
        .unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(
            std::fs::read(&output).unwrap(),
            "name,value\r\ncafé 😀,1\r\n".as_bytes()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn index_cache_dir_rejects_option_tokens_and_allows_relative_prefix() {
        for args in [
            vec![
                "open".into(),
                "sample.csv".into(),
                "--index-cache-dir".into(),
                "--no-index-cache".into(),
            ],
            vec![
                "search".into(),
                "sample.csv".into(),
                "--query".into(),
                "x".into(),
                "--index-cache-dir".into(),
                "--no-index-cache".into(),
            ],
            vec![
                "viewport".into(),
                "sample.csv".into(),
                "--index-cache-dir".into(),
                "--no-index-cache".into(),
            ],
            vec![
                "clear-index-cache".into(),
                "--index-cache-dir".into(),
                "--no-index-cache".into(),
            ],
        ] {
            let err = super::run(args).unwrap_err();
            assert!(
                err.to_string().contains("--index-cache-dir"),
                "expected missing cache dir error, got: {err}"
            );
        }

        let args = vec!["--index-cache-dir".into(), "./--no-index-cache".into()];
        let mut cursor = 0;
        assert_eq!(
            super::parse_index_cache_dir(&args, &mut cursor).unwrap(),
            std::path::PathBuf::from("./--no-index-cache")
        );
        assert_eq!(cursor, 1);
    }

    #[test]
    fn cli_natural_sort_whole_row_duplicates_and_suggest_date_format() {
        let dir = std::env::temp_dir().join(format!(
            "quarry-cli-phase3b-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let src = dir.join("items.csv");
        std::fs::write(
            &src,
            b"ver,when\nv1.10,01/02/2020\nv1.2,03/04/2026\nV1.9,01/02/2020\n\"v1.2\",03/04/2026\nv1.2,03/04/2026,\n",
        )
        .unwrap();

        // Natural sort (insensitive ascending).
        let sorted = dir.join("sorted.csv");
        super::run(vec![
            "sort-save-as".into(),
            src.display().to_string(),
            sorted.display().to_string(),
            "--column".into(),
            "1".into(),
            "--order".into(),
            "asc".into(),
            "--mode".into(),
            "natural".into(),
            "--ignore-case".into(),
            "--header".into(),
            "first-row".into(),
        ])
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&sorted).unwrap(),
            "ver,when\nv1.2,03/04/2026\n\"v1.2\",03/04/2026\nv1.2,03/04/2026,\nV1.9,01/02/2020\nv1.10,01/02/2020\n"
        );

        // --ignore-case rejected for numeric sort.
        assert!(
            super::run(vec![
                "sort-save-as".into(),
                src.display().to_string(),
                dir.join("bad.csv").display().to_string(),
                "--column".into(),
                "1".into(),
                "--order".into(),
                "asc".into(),
                "--mode".into(),
                "number".into(),
                "--ignore-case".into(),
            ])
            .is_err()
        );

        // Whole-row duplicates: `"v1.2",03/04/2026` deduplicates with `v1.2,03/04/2026`,
        // while `v1.2,03/04/2026,` (3 fields) stays distinct.
        let deduped = dir.join("deduped.csv");
        super::run(vec![
            "duplicates".into(),
            src.display().to_string(),
            "--all-fields".into(),
            "--output".into(),
            deduped.display().to_string(),
            "--header".into(),
            "first-row".into(),
        ])
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&deduped).unwrap(),
            "ver,when\nv1.10,01/02/2020\nv1.2,03/04/2026\nV1.9,01/02/2020\nv1.2,03/04/2026,\n"
        );

        // Reject --columns together with --all-fields, or neither.
        assert!(
            super::run(vec![
                "duplicates".into(),
                src.display().to_string(),
                "--columns".into(),
                "1".into(),
                "--all-fields".into(),
            ])
            .is_err()
        );
        assert!(super::run(vec!["duplicates".into(), src.display().to_string()]).is_err());

        // Bounded date-format suggestion CLI command.
        super::run(vec![
            "suggest-date-format".into(),
            src.display().to_string(),
            "--column".into(),
            "2".into(),
            "--max-rows".into(),
            "10".into(),
            "--max-bytes".into(),
            "4096".into(),
            "--header".into(),
            "first-row".into(),
        ])
        .unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cli_version_and_memory_budget_size_suffixes_and_sort_error_clarity() {
        assert!(super::run(vec!["--version".into()]).is_ok());
        assert!(super::run(vec!["-V".into()]).is_ok());
        assert!(super::run(vec!["version".into()]).is_ok());

        assert_eq!(super::parse_memory_budget("512MB").unwrap(), 512_000_000);
        assert_eq!(
            super::parse_memory_budget("512MiB").unwrap(),
            512 * 1024 * 1024
        );
        assert_eq!(super::parse_memory_budget("1048576").unwrap(), 1_048_576);
        // Exact integer byte counts > 2^53 must not lose precision through f64,
        // and u64::MAX + 1 must fail instead of saturating to u64::MAX.
        assert_eq!(
            super::parse_size("9007199254740993").unwrap(),
            9_007_199_254_740_993
        );
        assert_eq!(
            super::parse_size("9007199254740993.0B").unwrap(),
            9_007_199_254_740_993
        );
        assert_eq!(super::parse_size("18446744073709551615").unwrap(), u64::MAX);
        assert_eq!(
            super::parse_size("18446744073709551615.0B").unwrap(),
            u64::MAX
        );
        assert_eq!(super::parse_size("1.5GB").unwrap(), 1_500_000_000);
        // Binary fractions requiring >18 decimal digits (1 / 2^20 MiB == 1 byte) must stay exact.
        assert_eq!(
            super::parse_size("1.00000095367431640625MiB").unwrap(),
            1_048_577
        );
        assert_eq!(super::parse_size("0.00000095367431640625MiB").unwrap(), 1);
        assert_eq!(super::parse_size(".00000095367431640625MiB").unwrap(), 1);
        assert!(super::parse_size("18446744073709551616").is_err());
        assert!(super::parse_size("18446744073709551616.0B").is_err());
        assert!(super::parse_memory_budget("18446744073709551616").is_err());
        assert!(super::parse_memory_budget("18446744073709551616.0B").is_err());
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(
                super::parse_memory_budget("9007199254740993").unwrap(),
                9_007_199_254_740_993
            );
            assert_eq!(
                super::parse_memory_budget("9007199254740993.0B").unwrap(),
                9_007_199_254_740_993
            );
            assert_eq!(
                super::parse_memory_budget("18446744073709551615.0B").unwrap(),
                usize::MAX
            );
        }
        let bad_budget = super::parse_memory_budget("abc").unwrap_err().to_string();
        assert!(
            bad_budget.contains("--memory-budget"),
            "error must name --memory-budget; got {bad_budget}"
        );

        let dir = std::env::temp_dir().join(format!(
            "quarry-cli-227-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.csv");
        let dst = dir.join("dst.csv");
        fs::write(&src, b"k,v\nb,2\na,1\n").unwrap();

        // Missing --order in default text mode gives an explicit error mentioning shuffle/reverse.
        let missing_order = super::run(vec![
            "sort-save-as".into(),
            src.display().to_string(),
            dst.display().to_string(),
            "--column".into(),
            "1".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(missing_order.contains("--order"));
        assert!(missing_order.contains("shuffle"));

        // --memory-budget 512MB works end-to-end on sort-save-as.
        super::run(vec![
            "sort-save-as".into(),
            src.display().to_string(),
            dst.display().to_string(),
            "--column".into(),
            "1".into(),
            "--order".into(),
            "asc".into(),
            "--header".into(),
            "first-row".into(),
            "--memory-budget".into(),
            "512MB".into(),
        ])
        .unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "k,v\na,1\nb,2\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cli_regex_search_filter_and_export_preserve_literal_defaults_and_validate_bounds() {
        let dir = std::env::temp_dir().join(format!(
            "quarry-cli-regex-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("data.csv");
        let dst = dir.join("filtered.csv");
        let dst_ci = dir.join("filtered-ci.csv");
        fs::write(
            &src,
            "id,code,city\n1,a+b,plain\n2,ERR-007,CAFÉ\n3,ERR-99,café\n4,OK-123,other\n",
        )
        .unwrap();

        // Literal search remains the default (a+b matches literally on data row 1, col 2).
        let mut literal_out = Vec::new();
        super::search_command_to_writer(
            vec![
                src.display().to_string(),
                "--query".into(),
                "a+b".into(),
                "--no-index-cache".into(),
            ],
            &mut literal_out,
        )
        .unwrap();
        let literal_text = String::from_utf8(literal_out).unwrap();
        assert!(literal_text.contains("Mode: literal"), "{literal_text}");
        assert!(literal_text.contains("Outcome: match"), "{literal_text}");
        assert!(
            literal_text.contains("Match: data row 1, column 2,"),
            "{literal_text}"
        );

        // Opt-in regex search with --ignore-case matches Unicode CAFÉ on data row 2, col 3.
        let mut regex_out = Vec::new();
        super::search_command_to_writer(
            vec![
                src.display().to_string(),
                "--query".into(),
                "^café$".into(),
                "--regex".into(),
                "--ignore-case".into(),
                "--no-index-cache".into(),
            ],
            &mut regex_out,
        )
        .unwrap();
        let regex_text = String::from_utf8(regex_out).unwrap();
        assert!(regex_text.contains("Mode: regex"), "{regex_text}");
        assert!(
            regex_text.contains("Case sensitivity: insensitive"),
            "{regex_text}"
        );
        assert!(regex_text.contains("Outcome: match"), "{regex_text}");
        assert!(
            regex_text.contains("Match: data row 2, column 3,"),
            "{regex_text}"
        );

        // Invalid or oversized regex fails immediately on search, filter, and export.
        let bad_search = search_command(vec![
            src.display().to_string(),
            "--query".into(),
            "[unclosed".into(),
            "--regex".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(bad_search.contains("invalid regular expression"));

        let oversized_pattern = "a".repeat(quarry_core::MAX_REGEX_PATTERN_BYTES + 1);
        let big_search = search_command(vec![
            src.display().to_string(),
            "--query".into(),
            oversized_pattern.clone(),
            "--regex".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(big_search.contains("4096-byte limit"));

        let bad_filter = filter_command(vec![
            src.display().to_string(),
            "--column".into(),
            "2".into(),
            "--operator".into(),
            "regex".into(),
            "--value".into(),
            "a{1000000}".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(bad_filter.contains("size limit"));

        // Filter & export with --operator regex + --and regex.
        filter_command(vec![
            src.display().to_string(),
            "--column".into(),
            "2".into(),
            "--operator".into(),
            "regex".into(),
            "--value".into(),
            "^ERR-[0-9]{3}$".into(),
        ])
        .unwrap();

        export_command(vec![
            src.display().to_string(),
            "--output".into(),
            dst.display().to_string(),
            "--column".into(),
            "2".into(),
            "--operator".into(),
            "regex".into(),
            "--value".into(),
            "^ERR-[0-9]{3}$".into(),
        ])
        .unwrap();
        assert_eq!(
            fs::read_to_string(&dst).unwrap(),
            "id,code,city\n2,ERR-007,CAFÉ\n"
        );

        // --ignore-case uses Unicode simple case folding for regex filters.
        export_command(vec![
            src.display().to_string(),
            "--output".into(),
            dst_ci.display().to_string(),
            "--column".into(),
            "3".into(),
            "--operator".into(),
            "regex".into(),
            "--value".into(),
            "^café$".into(),
            "--and".into(),
            "2".into(),
            "regex".into(),
            "^err-[0-9]+$".into(),
            "--ignore-case".into(),
        ])
        .unwrap();
        assert_eq!(
            fs::read_to_string(&dst_ci).unwrap(),
            "id,code,city\n2,ERR-007,CAFÉ\n3,ERR-99,café\n"
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cli_where_expression_matches_flag_filters_and_rejects_ambiguous_or_mixed_args() {
        let dir = std::env::temp_dir().join(format!(
            "quarry-cli-where-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("orders.csv");
        fs::write(
            &src,
            "state,order total,code,tag\n\
             TX,25,ERR-007,d1\n\
             FL,100,ERR-042,d2\n\
             CA,50,ERR-009,d3\n\
             TX,150,ERR-099,d4\n\
             FL,10,OK-001,d5\n\
             TX,25,ERR-008,d6\n",
        )
        .unwrap();

        let out_where = dir.join("out-where.csv");
        let out_flags = dir.join("out-flags.csv");
        let expr = "state == \"TX\" OR state == \"FL\" AND [order total] >= 10 AND [order total] <= 100 AND code =~ /^ERR-\\d+$/ AND #4 != \"d6\"";

        filter_command(vec![
            src.display().to_string(),
            "--where".into(),
            expr.into(),
        ])
        .unwrap();

        export_command(vec![
            src.display().to_string(),
            "--output".into(),
            out_where.display().to_string(),
            "--where".into(),
            expr.into(),
        ])
        .unwrap();

        export_command(vec![
            src.display().to_string(),
            "--output".into(),
            out_flags.display().to_string(),
            "--column".into(),
            "1".into(),
            "--operator".into(),
            "equals".into(),
            "--value".into(),
            "TX".into(),
            "--and".into(),
            "1".into(),
            "equals".into(),
            "FL".into(),
            "--and".into(),
            "2".into(),
            "between".into(),
            "10".into(),
            "100".into(),
            "--and".into(),
            "3".into(),
            "regex".into(),
            "^ERR-\\d+$".into(),
            "--and".into(),
            "4".into(),
            "not-equals".into(),
            "d6".into(),
        ])
        .unwrap();

        let expected = "state,order total,code,tag\nTX,25,ERR-007,d1\nFL,100,ERR-042,d2\n";
        assert_eq!(fs::read_to_string(&out_where).unwrap(), expected);
        assert_eq!(fs::read(&out_where).unwrap(), fs::read(&out_flags).unwrap());

        // --ignore-case applies cleanly with --where.
        let out_ci = dir.join("out-ci.csv");
        export_command(vec![
            src.display().to_string(),
            "--output".into(),
            out_ci.display().to_string(),
            "--where".into(),
            "state == \"tx\" AND code =~ /^err-007$/".into(),
            "--ignore-case".into(),
        ])
        .unwrap();
        assert_eq!(
            fs::read_to_string(&out_ci).unwrap(),
            "state,order total,code,tag\nTX,25,ERR-007,d1\n"
        );

        // Headerless custom-delimiter file with #N column refs.
        let semi = dir.join("headerless.csv");
        let out_semi = dir.join("out-semi.csv");
        fs::write(&semi, "TX;25\nCA;80\nFL;15\n").unwrap();
        export_command(vec![
            semi.display().to_string(),
            "--output".into(),
            out_semi.display().to_string(),
            "--delimiter".into(),
            ";".into(),
            "--header".into(),
            "none".into(),
            "--where".into(),
            "#1 == \"TX\" OR #1 == \"FL\" AND #2 >= 20".into(),
        ])
        .unwrap();
        assert_eq!(fs::read_to_string(&out_semi).unwrap(), "TX;25\n");

        // Duplicate headers with --header first-row reject ambiguous name and allow #N.
        let dup_src = dir.join("dup-headers.csv");
        let out_dup = dir.join("out-dup.csv");
        fs::write(&dup_src, "state,dup,dup\nTX,a1,b1\nFL,a2,b2\n").unwrap();
        let ambiguous = filter_command(vec![
            dup_src.display().to_string(),
            "--header".into(),
            "first-row".into(),
            "--where".into(),
            "dup == \"a1\"".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(ambiguous.contains("ambiguous column name 'dup'"));

        export_command(vec![
            dup_src.display().to_string(),
            "--header".into(),
            "first-row".into(),
            "--output".into(),
            out_dup.display().to_string(),
            "--where".into(),
            "#2 == \"a1\"".into(),
        ])
        .unwrap();
        assert_eq!(
            fs::read_to_string(&out_dup).unwrap(),
            "state,dup,dup\nTX,a1,b1\n"
        );

        // Error cases: mixed --where + --column, duplicate --where, cross-column OR.
        let mixed = filter_command(vec![
            src.display().to_string(),
            "--where".into(),
            "state == \"TX\"".into(),
            "--column".into(),
            "1".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(mixed.contains("--where cannot be combined"));

        let dup_where = export_command(vec![
            src.display().to_string(),
            "--output".into(),
            dir.join("unused.csv").display().to_string(),
            "--where".into(),
            "state == \"TX\"".into(),
            "--where".into(),
            "state == \"FL\"".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(dup_where.contains("only be specified once"));

        let cross_or = export_command(vec![
            src.display().to_string(),
            "--output".into(),
            dir.join("unused2.csv").display().to_string(),
            "--where".into(),
            "state == \"TX\" OR [order total] > 10".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(cross_or.contains("same column"));
        assert!(!dir.join("unused2.csv").exists());

        // Gzip input validates --where against the bootstrap header BEFORE full decompression.
        // Passing a regular file as --temp-dir makes decompression fail immediately if started,
        // so returning `unknown column 'nope'` proves --where ran on the in-memory bootstrap.
        let gz_src = dir.join("sample.csv.gz");
        let not_a_dir = dir.join("not-a-dir");
        fs::write(&not_a_dir, b"file").unwrap();
        {
            use flate2::Compression;
            use flate2::write::GzEncoder;
            use std::io::Write;
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder
                .write_all(b"state,amount\nTX,25\nFL,100\nCA,50\n")
                .unwrap();
            let gz_bytes = encoder.finish().unwrap();
            fs::write(&gz_src, gz_bytes).unwrap();
        }
        let gz_filter_err = filter_command(vec![
            gz_src.display().to_string(),
            "--temp-dir".into(),
            not_a_dir.display().to_string(),
            "--where".into(),
            "nope == \"TX\"".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            gz_filter_err.contains("unknown column 'nope'"),
            "expected early --where error before decompression, got: {gz_filter_err}"
        );

        let gz_out = dir.join("gz-unused.csv");
        let gz_export_err = export_command(vec![
            gz_src.display().to_string(),
            "--output".into(),
            gz_out.display().to_string(),
            "--temp-dir".into(),
            not_a_dir.display().to_string(),
            "--where".into(),
            "nope == \"TX\"".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            gz_export_err.contains("unknown column 'nope'"),
            "expected early --where error before decompression, got: {gz_export_err}"
        );
        assert!(!gz_out.exists());

        // Control check: a valid --where proceeds to decompression and hits the invalid --temp-dir.
        let gz_valid_err = filter_command(vec![
            gz_src.display().to_string(),
            "--temp-dir".into(),
            not_a_dir.display().to_string(),
            "--where".into(),
            "state == \"TX\"".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            !gz_valid_err.contains("unknown column"),
            "valid --where should pass bootstrap validation and fail during decompression: {gz_valid_err}"
        );

        // Legacy flag export with >256 predicates still succeeds without failing summary printing.
        let out_legacy_many = dir.join("out-legacy-many.csv");
        let mut legacy_args = vec![
            src.display().to_string(),
            "--output".into(),
            out_legacy_many.display().to_string(),
            "--column".into(),
            "1".into(),
            "--operator".into(),
            "equals".into(),
            "--value".into(),
            "TX".into(),
        ];
        for i in 0..260 {
            legacy_args.push("--and".into());
            legacy_args.push("1".into());
            legacy_args.push("equals".into());
            legacy_args.push(format!("NONE_{i}"));
        }
        export_command(legacy_args).unwrap();
        assert!(
            fs::read_to_string(&out_legacy_many)
                .unwrap()
                .contains("TX,25,ERR-007,d1")
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn combine_cli_expands_folder_aligns_headers_and_rejects_glob_destination() {
        let dir = std::env::temp_dir().join(format!(
            "quarry-combine-cli-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shards = dir.join("shards");
        let out_dir = dir.join("out");
        fs::create_dir_all(&shards).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::write(shards.join("part10.csv"), "B;a;c\n10;x;z\n").unwrap();
        fs::write(shards.join("part2.csv"), "a,b\n2,y\n").unwrap();
        fs::write(shards.join("._part2.csv"), "appledouble").unwrap();
        fs::write(shards.join("part3.csv.gz"), b"\x1f\x8b\x08\x00").unwrap();

        // Missing option value before another flag must fail rather than creating `--source-file-column`.
        let missing_out_err = combine_command(vec![
            shards.join("part2.csv").display().to_string(),
            shards.join("part10.csv").display().to_string(),
            "--output".into(),
            "--source-file-column".into(),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            missing_out_err.contains("--output requires a value"),
            "unexpected error: {missing_out_err}"
        );

        // Destination matching folder glob must be rejected.
        let bad = combine_command(vec![
            "--folder".into(),
            shards.display().to_string(),
            "--glob".into(),
            "*.csv".into(),
            "--mode".into(),
            "align-by-header".into(),
            "--header-match".into(),
            "normalized".into(),
            "--output".into(),
            shards.join("combined.csv").display().to_string(),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            bad.contains("matches this folder expansion pattern"),
            "unexpected error: {bad}"
        );

        // Valid write to sibling folder with normalized headers and `_source_file`.
        let out_path = out_dir.join("combined.csv");
        combine_command(vec![
            "--folder".into(),
            shards.display().to_string(),
            "--glob".into(),
            "*.csv".into(),
            "--mode".into(),
            "align-by-header".into(),
            "--header-match".into(),
            "normalized".into(),
            "--source-file-column".into(),
            "--output".into(),
            out_path.display().to_string(),
        ])
        .unwrap();

        assert_eq!(
            fs::read_to_string(&out_path).unwrap(),
            "a,b,c,_source_file\n2,y,,part2.csv\nx,10,z,part10.csv\n"
        );

        fs::remove_dir_all(&dir).unwrap();
    }
}
