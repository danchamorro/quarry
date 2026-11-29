//! Reproducible Phase 6.9 benchmark & latency harness for Quarry.
//!
//! Measures:
//! 1. Hover-to-Peek (`C11`) zero-I/O viewport preview latency across short, clipped, multiline
//!    stack trace, 63 KiB JSON, and hostile 10 MiB single-line cells.
//! 2. Cell Inspector (`C36`) bounded snapshot, pretty-JSON, and line tokenization latency across
//!    JSON, stack traces, Markdown, and a 10 MiB single-line cell.
//! 3. Public-dataset (`daily_weather_preprocessed_1896_2023.csv` and `hacknernews.csv`) regex vs
//!    literal `Contains` throughput ratio on the same column across a fixed named pattern set
//!    (literal, anchored literal, simple character class, simple alternation) plus split latency
//!    attribution:
//!    - (a) keypress-to-visible-feedback (`parse_filter_expr` + `start_filter` dispatch)
//!    - (b) dispatch-to-first-ordered-match (early/common, late, absent)
//!    - (c) full scan completion (wall time, GiB/s, match count)
//!
//! Run:
//! ```sh
//! cargo run --release -p quarry-workbench --example bench_phase6_exploration --locked -- \
//!   --weather daily_weather_preprocessed_1896_2023.csv \
//!   --hn hacknernews.csv \
//!   --threads 8 \
//!   --runs 3
//! ```

use std::collections::BTreeMap;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use quarry_core::{
    CaseSensitivity, FilterOperator, FilterPredicate, FilterQuery, IndexConfig, OpenOptions,
    Session, parse_filter_expr,
};
use quarry_workbench::{
    CellFormat, MAX_INSPECTOR_LINE_BYTES, build_hover_peek, build_inspector_snapshot,
    pretty_print_json_streaming, tokenize_line, whitespace,
};

fn percentile_us(samples: &mut [f64], p: f64) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = (((samples.len().saturating_sub(1)) as f64) * p).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

fn bench_hover_peek() {
    println!("=== 1. Hover-to-Peek Latency (C11, zero file I/O, 1,000 iters) ===");
    let short_cell = b"Ada Lovelace".to_vec();
    let clipped_cell = "Quarry clipped viewport cell preview text "
        .repeat(14)
        .into_bytes();
    let stack_trace = concat!(
        "java.lang.IllegalStateException: Failed to reconcile batch #49210\n",
        "\tat com.example.ledger.BatchRunner.run(BatchRunner.java:142)\n",
        "\tat com.example.ledger.Pipeline.execute(Pipeline.java:88)\n",
        "\tat com.example.ledger.Worker.main(Worker.java:31)\n",
    )
    .repeat(18)
    .into_bytes();
    let json_63k = format!(
        "{{\"event\":\"order_filled\",\"items\":[{}]}}",
        "{\"sku\":\"A-100\",\"qty\":4,\"price\":\"19.95\"},"
            .repeat(1400)
            .trim_end_matches(',')
    )
    .into_bytes();
    let hostile_10mib = vec![b'x'; 10 * 1024 * 1024];

    let cases: Vec<(String, &[u8])> = vec![
        (
            format!("Short normal ({} B, skipped)", short_cell.len()),
            &short_cell,
        ),
        (
            format!("Clipped text ({} B)", clipped_cell.len()),
            &clipped_cell,
        ),
        (
            format!(
                "Multiline stack trace ({:.1} KiB)",
                stack_trace.len() as f64 / 1024.0
            ),
            &stack_trace,
        ),
        (
            format!("Large JSON ({:.1} KiB)", json_63k.len() as f64 / 1024.0),
            &json_63k,
        ),
        (
            format!(
                "Hostile {:.0} MiB single-line cell",
                hostile_10mib.len() as f64 / (1024.0 * 1024.0)
            ),
            &hostile_10mib,
        ),
    ];

    for (label, payload) in &cases {
        for _ in 0..20 {
            black_box(build_hover_peek(black_box(payload), 160.0, 13.0));
        }
        let mut samples = Vec::with_capacity(1000);
        let mut preview_bytes = 0usize;
        let mut last_truncated = false;
        let mut format_out = CellFormat::PlainText;
        for _ in 0..1000 {
            let t0 = Instant::now();
            let peek = build_hover_peek(black_box(payload), 160.0, 13.0);
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            if let Some(ref p) = peek {
                preview_bytes = p.preview_text.len();
                last_truncated = p.truncated;
                format_out = p.format;
            }
            black_box(peek);
            samples.push(elapsed_us);
        }
        let p50 = percentile_us(&mut samples, 0.50);
        let p95 = percentile_us(&mut samples, 0.95);
        let p99 = percentile_us(&mut samples, 0.99);
        println!(
            "  {label:<36} | p50={p50:7.2} us | p95={p95:7.2} us | p99={p99:7.2} us | fmt={format_out:?} preview_bytes={preview_bytes} truncated={last_truncated}"
        );
    }
    println!();
}

fn bench_cell_inspector() {
    println!("=== 2. Cell Inspector Snapshot & 10 MiB Single-Line Cell (C36) ===");
    let cancel = AtomicBool::new(false);

    let json_4k = Arc::new(
        format!(
            "{{\"id\":12345678901234567890,\"dup\":1,\"dup\":2,\"rows\":[{}]}}",
            "{\"name\":\"Ada\",\"score\":99.5,\"ok\":true},"
                .repeat(90)
                .trim_end_matches(',')
        )
        .into_bytes(),
    );
    let stack_4k = Arc::new(
        concat!(
            "Traceback (most recent call last):\n",
            "  File \"/srv/app/worker.py\", line 204, in process_chunk\n",
            "    result = parse_record(raw_line)\n",
            "ValueError: unexpected delimiter at byte 4096\n",
        )
        .repeat(24)
        .into_bytes(),
    );
    let md_4k = Arc::new(
        concat!(
            "# Release Notes\n\n",
            "```rust\nfn main() { println!(\"hello\"); }\n```\n\n",
            "- Item one with `inline code` and **bold** text.\n",
        )
        .repeat(32)
        .into_bytes(),
    );
    let ten_mib_plain = Arc::new(vec![b'A'; 10 * 1024 * 1024]);
    let mut ten_mib_json_vec = Vec::with_capacity(10 * 1024 * 1024 + 32);
    ten_mib_json_vec.extend_from_slice(b"{\"blob\":\"");
    ten_mib_json_vec.resize(10 * 1024 * 1024 - 16, b'z');
    ten_mib_json_vec.extend_from_slice(b"\"}");
    let ten_mib_json = Arc::new(ten_mib_json_vec);

    let cases: Vec<(String, &Arc<Vec<u8>>, usize)> = vec![
        (
            format!("JSON ({:.1} KiB)", json_4k.len() as f64 / 1024.0),
            &json_4k,
            100,
        ),
        (
            format!(
                "Python stack trace ({:.1} KiB)",
                stack_4k.len() as f64 / 1024.0
            ),
            &stack_4k,
            100,
        ),
        (
            format!("Markdown ({:.1} KiB)", md_4k.len() as f64 / 1024.0),
            &md_4k,
            100,
        ),
        (
            "10 MiB single-line plain cell".to_owned(),
            &ten_mib_plain,
            20,
        ),
        ("10 MiB single-line JSON cell".to_owned(), &ten_mib_json, 20),
    ];

    for (label, payload, iters) in &cases {
        let mut samples = Vec::with_capacity(*iters);
        let mut format_out = CellFormat::PlainText;
        let mut line_count = 0usize;
        let mut raw_len = 0usize;
        for i in 0..*iters {
            let t0 = Instant::now();
            let snap = build_inspector_snapshot(
                i as u64 + 1,
                whitespace::Input::Owned(Arc::clone(payload)),
                false,
                &cancel,
            )
            .expect("snapshot should complete");
            let slice = snap
                .raw_lines
                .line_slice(snap.raw.bytes(), 0, MAX_INSPECTOR_LINE_BYTES)
                .expect("line 0 slice");
            let toks = tokenize_line(
                &slice.text,
                snap.detected_format,
                false,
                MAX_INSPECTOR_LINE_BYTES,
            );
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            format_out = snap.detected_format;
            line_count = snap.raw_lines.len();
            raw_len = snap.raw.bytes().len();
            black_box((slice, toks));
            black_box(snap);
            samples.push(elapsed_us);
        }
        let p50 = percentile_us(&mut samples, 0.50);
        let p95 = percentile_us(&mut samples, 0.95);
        let p99 = percentile_us(&mut samples, 0.99);
        println!(
            "  {label:<36} | iters={iters:3} | p50={p50:8.2} us | p95={p95:8.2} us | p99={p99:8.2} us | fmt={format_out:?} lines={line_count} bytes={raw_len}"
        );
    }

    let t0 = Instant::now();
    let pretty_4k = pretty_print_json_streaming(&json_4k, &cancel);
    let dt_4k = t0.elapsed().as_secs_f64() * 1_000_000.0;
    let t1 = Instant::now();
    let pretty_10m = pretty_print_json_streaming(&ten_mib_json, &cancel);
    let dt_10m = t1.elapsed().as_secs_f64() * 1_000_000.0;
    println!(
        "  pretty_print_json_streaming({:.1} KiB): {dt_4k:.2} us (ok={}); 10 MiB guard: {dt_10m:.2} us ({:?})",
        json_4k.len() as f64 / 1024.0,
        matches!(pretty_4k, quarry_workbench::PrettyJsonResult::Ready { .. }),
        pretty_10m
    );
    println!();
}

struct SplitRun {
    dispatch_ms: f64,
    first_match_ms: Option<f64>,
    complete_ms: f64,
    matches: u64,
}

fn run_filter_split(session: &Session, query: FilterQuery, threads: usize) -> SplitRun {
    let empty_edits: quarry_core::FilterEdits = Arc::new(BTreeMap::new());
    let t_dispatch = Instant::now();
    let job = session
        .start_filter_with_edits_and_threads(query, empty_edits, Some(threads))
        .expect("start_filter should succeed");
    let dispatch_ms = t_dispatch.elapsed().as_secs_f64() * 1000.0;

    // Post-dispatch clock starts after `start_filter_with_edits_and_threads` returns.
    let t_post_dispatch = Instant::now();
    let mut first_match_ms = None;
    loop {
        let prog = job.progress();
        if first_match_ms.is_none() && prog.matches_found > 0 {
            first_match_ms = Some(t_post_dispatch.elapsed().as_secs_f64() * 1000.0);
        }
        if prog.done {
            break;
        }
        std::thread::sleep(Duration::from_micros(250));
    }
    let idx = job.wait().expect("filter job should complete cleanly");
    let complete_ms = t_post_dispatch.elapsed().as_secs_f64() * 1000.0;
    let total_matches = idx.matches_found();
    if first_match_ms.is_none() && total_matches > 0 {
        first_match_ms = Some(complete_ms);
    }
    SplitRun {
        dispatch_ms,
        first_match_ms,
        complete_ms,
        matches: total_matches,
    }
}

fn median_f64(vals: &mut [f64]) -> f64 {
    vals.sort_by(|a, b| a.total_cmp(b));
    vals[vals.len() / 2]
}

fn bench_public_dataset(
    name: &str,
    path: &Path,
    col_zero_based: usize,
    pattern_cases: &[(&str, FilterOperator, &str)],
    split_expr_cases: &[(&str, &str)],
    threads: usize,
    runs: usize,
) {
    println!(
        "=== 3. Public Dataset: {name} ({}, threads={threads}, runs={runs}) ===",
        path.display()
    );
    let t_open = Instant::now();
    let session = Session::open(path, OpenOptions::default()).expect("open public dataset");
    let index = session
        .start_indexing_with_threads(IndexConfig::default(), Some(threads))
        .expect("start indexing")
        .wait()
        .expect("index public dataset");
    let file_size = session.file_size;
    let gib = (file_size as f64) / (1024.0 * 1024.0 * 1024.0);
    let total_rows = index.indexed_rows();
    println!(
        "  Opened & indexed: {:.2} GiB, {total_rows} data rows (index wait {:.2} ms)",
        gib,
        t_open.elapsed().as_secs_f64() * 1000.0
    );

    // One untimed warm-up pass so all measured queries share the same warm OS page cache.
    if let Some((_, op, value)) = pattern_cases.first() {
        let warmup = FilterQuery {
            predicates: vec![FilterPredicate {
                column: col_zero_based,
                operator: *op,
                value: value.as_bytes().to_vec(),
                upper_bound: None,
            }],
            case_sensitivity: CaseSensitivity::Sensitive,
        };
        let _ = run_filter_split(&session, warmup, threads);
    }

    println!(
        "  --- Regex vs Literal Contains on col {} (alternating round order, <= 1.5x gate) ---",
        col_zero_based + 1
    );
    let mut all_samples: Vec<Vec<f64>> = vec![Vec::with_capacity(runs); pattern_cases.len()];
    let mut match_counts: Vec<u64> = vec![0; pattern_cases.len()];
    for round in 0..runs {
        let indices: Vec<usize> = if round % 2 == 0 {
            (0..pattern_cases.len()).collect()
        } else {
            (0..pattern_cases.len()).rev().collect()
        };
        let order_names: Vec<&str> = indices.iter().map(|&idx| pattern_cases[idx].0).collect();
        let mut round_timings = Vec::with_capacity(indices.len());
        for &idx in &indices {
            let (label, op, value) = pattern_cases[idx];
            let query = FilterQuery {
                predicates: vec![FilterPredicate {
                    column: col_zero_based,
                    operator: op,
                    value: value.as_bytes().to_vec(),
                    upper_bound: None,
                }],
                case_sensitivity: CaseSensitivity::Sensitive,
            };
            let r = run_filter_split(&session, query, threads);
            all_samples[idx].push(r.complete_ms);
            match_counts[idx] = r.matches;
            round_timings.push(format!("{label}={:.2}ms", r.complete_ms));
        }
        println!(
            "  [round {}/{} order: {}] {}",
            round + 1,
            runs,
            order_names.join(" -> "),
            round_timings.join(", ")
        );
    }
    let mut literal_median_ms: Option<f64> = None;
    for (idx, (label, _, value)) in pattern_cases.iter().enumerate() {
        let mut sorted = all_samples[idx].clone();
        let med_ms = median_f64(&mut sorted);
        let gib_s = gib / (med_ms / 1000.0);
        if literal_median_ms.is_none() {
            literal_median_ms = Some(med_ms);
        }
        let ratio = med_ms / literal_median_ms.unwrap();
        let matches = match_counts[idx];
        println!(
            "  {label:<32} | val={value:<24} | med={med_ms:8.2} ms | {gib_s:5.2} GiB/s | ratio={ratio:4.2}x | matches={matches}"
        );
    }

    println!(
        "  --- Split Latency Attribution (core parse+dispatch, post-dispatch first-match [250 us poll], post-dispatch full scan) ---"
    );
    let schema = session.filter_column_schema();
    for (label, expr) in split_expr_cases {
        let mut dispatch_samples = Vec::with_capacity(runs);
        let mut first_samples = Vec::with_capacity(runs);
        let mut full_samples = Vec::with_capacity(runs);
        let mut matches = 0u64;
        for _ in 0..runs {
            let t_parse = Instant::now();
            let query =
                parse_filter_expr(expr, &schema, CaseSensitivity::Sensitive).expect("valid expr");
            let parse_ms = t_parse.elapsed().as_secs_f64() * 1000.0;
            let r = run_filter_split(&session, query, threads);
            dispatch_samples.push(parse_ms + r.dispatch_ms);
            if let Some(fm) = r.first_match_ms {
                first_samples.push(fm);
            }
            full_samples.push(r.complete_ms);
            matches = r.matches;
        }
        let med_dispatch = median_f64(&mut dispatch_samples);
        let med_full = median_f64(&mut full_samples);
        let first_str = if first_samples.is_empty() {
            "none (absent)".to_owned()
        } else {
            format!("{:7.2} ms", median_f64(&mut first_samples))
        };
        let gib_s = gib / (med_full / 1000.0);
        println!(
            "  {label:<30} | parse+dispatch={med_dispatch:6.3} ms | first_match={first_str:<14} | full={med_full:8.2} ms ({gib_s:5.2} GiB/s) | matches={matches}"
        );
    }
    println!();
}

fn require_arg<'a>(args: &'a [String], flag: &str, index: usize) -> &'a str {
    match args.get(index) {
        Some(value) if !value.is_empty() => value.as_str(),
        _ => {
            eprintln!("error: {flag} requires a value");
            std::process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut weather: Option<PathBuf> = None;
    let mut hn: Option<PathBuf> = None;
    let mut threads: usize = 8;
    let mut runs: usize = 3;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--weather" => {
                i += 1;
                weather = Some(PathBuf::from(require_arg(&args, "--weather", i)));
            }
            "--hn" => {
                i += 1;
                hn = Some(PathBuf::from(require_arg(&args, "--hn", i)));
            }
            "--threads" => {
                i += 1;
                let raw = require_arg(&args, "--threads", i);
                threads = raw.parse().unwrap_or_else(|_| {
                    eprintln!("error: --threads must be a positive integer (got {raw:?})");
                    std::process::exit(2);
                });
                if threads == 0 {
                    eprintln!("error: --threads must be >= 1");
                    std::process::exit(2);
                }
            }
            "--runs" => {
                i += 1;
                let raw = require_arg(&args, "--runs", i);
                runs = raw.parse().unwrap_or_else(|_| {
                    eprintln!("error: --runs must be a positive integer (got {raw:?})");
                    std::process::exit(2);
                });
                if runs == 0 {
                    eprintln!("error: --runs must be >= 1");
                    std::process::exit(2);
                }
            }
            other => {
                eprintln!("error: unknown argument {other:?}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    bench_hover_peek();
    bench_cell_inspector();

    if let Some(path) = weather {
        bench_public_dataset(
            "Weather (daily_weather_preprocessed_1896_2023.csv)",
            &path,
            0, // StationId (1-based col 1)
            &[
                ("Literal Contains", FilterOperator::Contains, "C0X100"),
                ("Regex: Anchored literal", FilterOperator::Regex, "^C0X100$"),
                (
                    "Regex: Simple char class",
                    FilterOperator::Regex,
                    "C0X10[01]",
                ),
                (
                    "Regex: Simple alternation",
                    FilterOperator::Regex,
                    "C0X100|C0X101",
                ),
            ],
            &[
                ("Early/common literal", "StationId == \"C0X100\""),
                ("Early/common regex", "StationId =~ /^C0X100$/"),
                (
                    "Compound numeric+text",
                    "StationId == \"C0X100\" AND Tx >= 30",
                ),
                (
                    "Late match (final row)",
                    "StationId == \"C1D420\" AND MeasuredDate == \"2024-01-01 00:00:00\"",
                ),
                ("Absent match (0 rows)", "StationId == \"ZZZ999\""),
            ],
            threads,
            runs,
        );
    }

    if let Some(path) = hn {
        bench_public_dataset(
            "Hacker News (hacknernews.csv)",
            &path,
            5, // text (1-based col 6)
            &[
                ("Literal Contains", FilterOperator::Contains, "ClickHouse"),
                (
                    "Regex: Anchored literal",
                    FilterOperator::Regex,
                    "^ClickHouse",
                ),
                (
                    "Regex: Simple char class",
                    FilterOperator::Regex,
                    "ClickH[oO]use",
                ),
                (
                    "Regex: Simple alternation",
                    FilterOperator::Regex,
                    "ClickHouse|PostgreSQL",
                ),
            ],
            &[
                ("Early/common literal", "text CONTAINS \"ClickHouse\""),
                ("Early/common regex", "title =~ /^Show HN:/"),
                (
                    "Compound regex+numeric",
                    "type == \"story\" AND score >= 500 AND title =~ /^Show HN:/",
                ),
                ("Late match (final row ID)", "id == \"7536640\""),
                (
                    "Absent match (0 rows)",
                    "text CONTAINS \"QU4RRY_NO_MATCH_999\"",
                ),
            ],
            threads,
            runs,
        );
    }
}
