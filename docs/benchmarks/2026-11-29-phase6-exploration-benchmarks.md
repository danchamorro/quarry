# Phase 6 Interactive Exploration, Regex & Inspection Verification Report (2026-11-29)

This report records the Phase 6.9 empirical verification and split-latency benchmarks for Quarry's interactive exploration, bounded regex search/filtering, filter-expression grammar, Hover-to-Peek, Cell Inspector, Smart Copy, visual ergonomics, and customization features (`C11`, `C12`, `C14`, `C30`, `C33`, `C34`, `C36`, `C37`).

## Environment & Reproduction

- **Venue:** `host-bare-metal` (headless `quarry-core` / `quarry-workbench` / `quarry-cli` release builds; desktop GPUI UI tests and live verification ran separately inside `macOS VM 1` and `Omarchy VM 4`)
- **Hardware:** MacBook Pro, Apple M3 Max, 16 cores, 128 GiB RAM, macOS `arm64`
- **Public datasets** ([dataset setup](../BENCHMARK_DATASETS.md)):
  - **Weather:** `daily_weather_preprocessed_1896_2023.csv` — `9.10 GiB` (`9,770,967,575 B`), `131,985,330` data rows, `30` columns (6-byte `StationId` in column 1)
  - **Hacker News:** `hacknernews.csv` — `11.84 GiB` (`12,718,039,463 B`), `28,737,558` data rows, `15` columns (long prose/HTML `text` in column 6, `title` in column 13)
- **Cache state:** Warm OS filesystem page cache (one untimed warm-up pass per dataset before measured runs); Quarry sidecar index cache warm from prior indexing
- **Worker count & repetitions:** `--threads 8`, `3` runs per public-dataset query (median reported); `1,000` iterations (`p50`/`p95`/`p99`) for Hover-to-Peek; `100` iterations for small Cell Inspector fixtures and `20` iterations for hostile `10 MiB` single-line cells
- **Peak process memory (entire 20.94 GiB dual-dataset + 10 MiB cell run):** `56.73 MiB` peak RSS (`59,490,304 B`), `55.05 MiB` `peak memory footprint` (`57,721,336 B`)

### Reproduction Commands

```bash
# 1. Build release CLI and Phase 6 exploration benchmark harness
cargo build --release -p quarry-cli
cargo build --release -p quarry-workbench --example bench_phase6_exploration

# 2. Run Hover-to-Peek, Cell Inspector, regex ratio, and split-latency benchmarks
/usr/bin/time -l ./target/release/examples/bench_phase6_exploration \
  --weather daily_weather_preprocessed_1896_2023.csv \
  --hn hacknernews.csv \
  --threads 8 --runs 3

# 3. Run independent Python oracle verification (CLI --where vs flag CLI vs Python raw-record SHA-256 + search --regex; -O proves checks do not rely on assert)
python3 -O scripts/verify-phase6-oracles.py \
  --quarry ./target/release/quarry \
  --weather daily_weather_preprocessed_1896_2023.csv \
  --hn hacknernews.csv \
  --threads 8

# Standalone CLI regex search example verified by the oracle script:
./target/release/quarry search hacknernews.csv --query '^Show HN:.*Rust' --regex --threads 8
```

---

## 1. Parallel Regex Contention Discovery & Fix (`ParallelWorkerPool`)

Initial Phase 6.9 measurements on `main` (`351b110`) exposed a multi-core scaling bottleneck when evaluating `FilterOperator::Regex` across 131.99M short 6-byte `StationId` cells in Weather:

- **1-thread scaling check (`quarry export`, Weather):** Single-threaded `^C0X100$` added only `1.07 CPU-s` (`8.1 ns/row`) of user CPU time over literal `Contains` (`user 37.11 s vs. 36.04 s`; wall `38.34 s vs. 37.65 s`, delta `0.69 s`).
- **8-thread bottleneck before fix (`351b110`):** Sharing one `Arc<Vec<PredicateMatcher>>` across 8 workers caused all threads to contend on `regex::bytes::Regex`'s internal `Pool` cache (`18.90 CPU-s` vs. `4.69 CPU-s` for literal `Contains`), dropping Weather regex throughput to `2.29–2.92 GiB/s` (`5.21×–6.63×` slower than literal `Contains`).
- **Fix (`crates/quarry-core/src/regex_match.rs`, `filter.rs`, `export_parallel.rs`, `search.rs`):** Introduced `ParallelWorkerPool<T>`, a bounded per-`ThreadId` lazy matcher cache capped at `MAX_PARALLEL_REGEX_WORKERS = 16` with slot reservation before releasing the mutex (preventing excess concurrent builds and releasing reservations on unwind). Per-worker NFA and lazy-DFA limits are partitioned by `MAX_PARALLEL_REGEX_WORKERS + 1` (`123,361 B` each) so `shared` plus all 16 worker NFAs stay within `MAX_REGEX_COMPILED_SIZE_BYTES` (`2 MiB`) and all 16 worker lazy-DFA caches stay strictly within `MAX_REGEX_DFA_SIZE_BYTES` (`2 MiB`), while oversized patterns that exceed the split limit disable worker compilation and fall back cleanly to `shared`. Compound queries share immutable `Text` (`Arc<ByteMatcher>`) and `Numeric` (`Arc<[u8]>`) matchers by `Arc`, and non-regex / single-threaded jobs bypass locking completely.

| Dataset & Pattern (`--threads 8`, case-sensitive) | Before (`351b110`, shared `Regex`) | After (`ParallelWorkerPool`) | Speedup |
|---|---:|---:|---:|
| Weather `^C0X100$` | `3,976.23 ms` (`2.29 GiB/s`, `6.63×`) | `1,068.17 ms` (`8.52 GiB/s`, `1.86×`) | **`3.72×`** |
| Weather `C0X10[01]` | `3,288.94 ms` (`2.77 GiB/s`, `5.49×`) | `1,043.90 ms` (`8.72 GiB/s`, `1.82×`) | **`3.15×`** |
| Weather `C0X100\|C0X101` | `3,120.28 ms` (`2.92 GiB/s`, `5.21×`) | `1,160.76 ms` (`7.84 GiB/s`, `2.02×`) | **`2.69×`** |
| Hacker News `^ClickHouse` | `1,853.65 ms` (`6.39 GiB/s`, `1.18×`) | `1,613.90 ms` (`7.34 GiB/s`, `0.98×`) | **`1.15×`** |
| Hacker News `ClickH[oO]use` | `2,013.82 ms` (`5.88 GiB/s`, `1.28×`) | `1,660.14 ms` (`7.13 GiB/s`, `1.00×`) | **`1.21×`** |
| Hacker News `ClickHouse\|PostgreSQL` | `2,095.32 ms` (`5.65 GiB/s`, `1.34×`) | `1,669.80 ms` (`7.09 GiB/s`, `1.01×`) | **`1.25×`** |

---

## 2. Regex vs. Literal `Contains` Throughput (`--threads 8`, Warm Cache)

### Hacker News (`hacknernews.csv`, `11.84 GiB`, `28,737,558` rows, `text` col 6)

| Pattern Class | Pattern | Median Wall | Throughput | Ratio vs. Literal `Contains` | Matches | `<= 1.5×` Gate |
|---|---|---:|---:|---:|---:|---|
| Literal `Contains` | `ClickHouse` | `1,653.24 ms` | `7.16 GiB/s` | `1.00×` | `518` | Baseline |
| Anchored literal | `^ClickHouse` | `1,613.90 ms` | `7.34 GiB/s` | **`0.98×`** | `48` | Pass |
| Simple char class | `ClickH[oO]use` | `1,660.14 ms` | `7.13 GiB/s` | **`1.00×`** | `518` | Pass |
| Simple alternation | `ClickHouse\|PostgreSQL` | `1,669.80 ms` | `7.09 GiB/s` | **`1.01×`** | `19,922` | Pass |

### Weather (`daily_weather_preprocessed_1896_2023.csv`, `9.10 GiB`, `131,985,330` rows, `StationId` col 1)

| Pattern Class | Pattern | Median Wall | Throughput | Ratio vs. Literal `Contains` | Matches | `<= 1.5×` Gate |
|---|---|---:|---:|---:|---:|---|
| Literal `Contains` | `C0X100` | `573.27 ms` | `15.87 GiB/s` | `1.00×` | `93,773` | Baseline |
| Anchored literal | `^C0X100$` | `1,068.17 ms` | `8.52 GiB/s` | **`1.86×`** | `93,773` | Above ratio on 6-byte fields (`8.52 GiB/s` abs.) |
| Simple char class | `C0X10[01]` | `1,043.90 ms` | `8.72 GiB/s` | **`1.82×`** | `93,773` | Above ratio on 6-byte fields (`8.72 GiB/s` abs.) |
| Simple alternation | `C0X100\|C0X101` | `1,160.76 ms` | `7.84 GiB/s` | **`2.02×`** | `93,773` | Above ratio on 6-byte fields (`7.84 GiB/s` abs.) |

**Analysis of the Weather ratio:** On Weather's 6-byte `StationId` column, Quarry evaluates `131,985,330` fields in ~1 second (`114M–126M` regex evaluations/sec at `7.84–8.72 GiB/s`). Literal `Contains` runs an inlined `memchr::memmem::Finder` directly on each 6-byte slice at near-DRAM bandwidth (`15.87 GiB/s`, `~35 ns/row` including SIMD CSV newline scanning and delimiter search), whereas `regex::bytes::Regex::is_match` pays `~28–35 ns/row` of per-call `PoolGuard` and meta-engine dispatch overhead on every tiny field. On realistic text columns (Hacker News `text`, ~350 B/row), that per-call overhead is amortized and all three regex classes pass at **`0.98×–1.01×`** (and **`1.00×–1.07×`** at `7.95–8.56 GiB/s` across alternating forward/reverse/forward round order, confirming `< 1%` execution-order variance). Avoiding a direct `regex-automata` dependency keeps `regex` as the sole Phase 6 crate (`T19`).

---

## 3. Core Split Latency Attribution (`C33`)

Each query separates three headless core timings:
1. **Core parse + dispatch:** `parse_filter_expr` + `Session::start_filter_with_edits_and_threads`.
2. **Post-dispatch first ordered match:** Elapsed time after `start_filter_with_edits_and_threads` returns until `FilterProgress::matches_found > 0` (sampled at `250 µs` polling granularity).
3. **Post-dispatch full scan completion:** Elapsed time after dispatch until all chunks are scanned and ordered in `FilterIndex`.

> **Measured boundary:** These timings cover the headless `quarry-core` parse, dispatch, and streaming scan paths only. End-to-end GPUI keypress-to-visible-frame latency (including Enter-to-apply vs. live-apply's `180 ms` debounce in `apps/quarry-gpui/src/query_bar.rs` and GPU frame presentation) is not measured by this harness and remains open under `C33` / `T18`.

### Weather (`9.10 GiB`, `131,985,330` rows, `--threads 8`)

| Scenario | Filter Expression (`--where`) | Parse + Dispatch (core) | Post-Dispatch First Match (`250 µs` poll) | Post-Dispatch Full Scan | Throughput | Matches |
|---|---|---:|---:|---:|---:|---:|
| Early / common literal | `StationId == "C0X100"` | `0.095 ms` | `1.17 ms` | `545.02 ms` | `16.70 GiB/s` | `93,773` |
| Early / common regex | `StationId =~ /^C0X100$/` | `0.128 ms` | `1.93 ms` | `1,157.14 ms` | `7.86 GiB/s` | `93,773` |
| Compound numeric + text | `StationId == "C0X100" AND Tx >= 30` | `0.085 ms` | `2.13 ms` | `638.29 ms` | `14.26 GiB/s` | `16,151` |
| Late match (final row) | `StationId == "C1D420" AND MeasuredDate == "2024-01-01 00:00:00"` | `0.079 ms` | `589.41 ms` | `589.52 ms` | `15.44 GiB/s` | `1` |
| Absent match (`0` rows) | `StationId == "ZZZ999"` | `0.082 ms` | `none (absent)` | `538.79 ms` | `16.89 GiB/s` | `0` |

### Hacker News (`11.84 GiB`, `28,737,558` rows, `--threads 8`)

| Scenario | Filter Expression (`--where`) | Parse + Dispatch (core) | Post-Dispatch First Match (`250 µs` poll) | Post-Dispatch Full Scan | Throughput | Matches |
|---|---|---:|---:|---:|---:|---:|
| Early / common literal | `text CONTAINS "ClickHouse"` | `0.081 ms` | `12.83 ms` | `1,465.56 ms` | `8.08 GiB/s` | `518` |
| Early / common regex | `title =~ /^Show HN:/` | `0.122 ms` | `3.44 ms` | `1,428.83 ms` | `8.29 GiB/s` | `109,424` |
| Compound regex + numeric | `type == "story" AND score >= 500 AND title =~ /^Show HN:/` | `0.123 ms` | `6.44 ms` | `1,478.41 ms` | `8.01 GiB/s` | `244` |
| Late match (final row) | `id == "7536640"` | `0.095 ms` | `1,478.00 ms` | `1,478.15 ms` | `8.01 GiB/s` | `1` |
| Absent match (`0` rows) | `text CONTAINS "QU4RRY_NO_MATCH_999"` | `0.080 ms` | `none (absent)` | `1,497.06 ms` | `7.91 GiB/s` | `0` |

---

## 4. Independent Python Oracle Parity (`C33`)

Verified via `python3 -O scripts/verify-phase6-oracles.py --threads 8` (explicit `require()` checks active under `-O`), comparing `quarry export --where ...`, `quarry export --column ... --operator ...`, and independent Python raw-record SHA-256 scans (hashing the exact raw header and matched source records, including multi-line quoted Hacker News records) byte-for-byte, plus `quarry search --regex`:

| Dataset | Query | Matching Rows | Output Bytes | CLI Wall (`--threads 8`) | Full Expected SHA-256 (`--where` == Flag CLI == Python Oracle) | Status |
|---|---|---:|---:|---|---|---|
| Weather | `StationId =~ /^C0X10[01]$/` | `93,773` | `7,803,508 B` | `--where` `1.89 s`, flag `1.07 s` | `f9fd4543f52edac307850a3949acd36d68f9e850fc49de60105fffa058f3aa58` | **100% Match** |
| Weather | `StationId == "C0X100" AND Tx >= 30` | `16,151` | `1,344,794 B` | `--where` `0.71 s`, flag `0.71 s` | `3233cc5069840e5d151fd5ec03742e5106e879b1c66a3426eb749ab09bffc6c0` | **100% Match** |
| Hacker News | `type == "story" AND score >= 500 AND title =~ /^Show HN:/` | `244` | `181,828 B` | `--where` `1.64 s`, flag `1.54 s` | `c7edb68273b75c3ecede945ffe5fd83260e63ec895f1883391e050fba2085606` | **100% Match** |
| Hacker News | `./target/release/quarry search hacknernews.csv --query '^Show HN:.*Rust' --regex --threads 8` | First hit: row `155,155`, col `13` | `62.00 MiB` scanned | `0.013 s` (`4.51–4.58 GiB/s`, `33.30–33.67 MiB` peak RSS) | Matches Python `csv.reader` first hit (`Show HN: SliceUp - building the world's fastest time series database in Rust`) | **100% Match** |

---

## 5. Hover-to-Peek (`C11`) & Bounded Cell Inspector (`C36`) Microbenchmarks

### Hover-to-Peek (`build_hover_peek`, zero file I/O, `1,000` iterations)

| Cell Fixture | `p50` | `p95` | `p99` | Detected Format | Preview Bytes | Truncated |
|---|---:|---:|---:|---|---:|---|
| Short normal (`12 B`, skipped) | `0.04 µs` | `0.04 µs` | `0.04 µs` | `PlainText` | `0 B` | `false` |
| Clipped text (`588 B`) | `0.79 µs` | `0.92 µs` | `0.96 µs` | `PlainText` | `127 B` | `true` |
| Multiline stack trace (`4.1 KiB`) | `3.58 µs` | `3.92 µs` | `4.12 µs` | `StackTrace` | `494 B` | `true` |
| Large JSON (`54.7 KiB`, `56,034 B`) | `1.12 µs` | `1.29 µs` | `1.46 µs` | `Json` | `147 B` | `true` |
| Hostile `10 MiB` single-line cell | **`1.62 µs`** | **`1.79 µs`** | **`2.04 µs`** | `PlainText` | `150 B` | `true` |

### Cell Inspector Snapshot + Bounded Line Slice (`MAX_INSPECTOR_LINE_BYTES`) + Tokenization (`C36`)

| Cell Fixture | Iters | `p50` | `p95` | `p99` | Detected Format | Lines | Raw Bytes |
|---|---:|---:|---:|---:|---|---:|---:|
| JSON (`3.4 KiB`) | `100` | `21.75 µs` | `25.46 µs` | `55.08 µs` | `Json` | `1` | `3,472 B` |
| Python stack trace (`4.1 KiB`) | `100` | `4.92 µs` | `5.21 µs` | `5.54 µs` | `StackTrace` | `96` | `4,152 B` |
| Markdown (`3.5 KiB`) | `100` | `5.50 µs` | `5.71 µs` | `5.96 µs` | `Markdown` | `224` | `3,584 B` |
| Hostile `10 MiB` single-line plain cell | `20` | **`6.00 ms`** | **`6.85 ms`** | **`7.37 ms`** | `PlainText` | `1` | `10,485,760 B` |
| Hostile `10 MiB` single-line JSON cell | `20` | **`5.53 ms`** | **`5.88 ms`** | **`5.90 ms`** | `Json` | `1` | `10,485,746 B` |

- `pretty_print_json_streaming` formats the `3.4 KiB` (`3,472 B`) JSON payload in `25.21 µs` (`Ready`) while preserving duplicate keys and exact numeric lexemes.
- On the hostile `10 MiB` single-line JSON cell, the `4 MiB` pretty-print guard rejects immediately in `< 1 µs` (`TooLarge { actual_bytes: 10485746, limit_bytes: 4194304 }`), leaving raw text inspectable and horizontally pannable under the per-line byte budget.

> **Measured boundary:** Section 5 times the `quarry-workbench` preview, line-indexing, slicing, tokenization, and pretty-print helpers in a headless benchmark. End-to-end GPUI text layout, popover jank, and 120 Hz presentation frame drops remain tracked separately under `C07`/`C11`/`C36`/`T18`.

---

## 6. Round-Trip, Edge & Dual-Platform Desktop Verification Summary

All Phase 6 features passed automated tests across `quarry-core`, `quarry-workbench`, `quarry-cli`, and `quarry-gpui` (`62/62` GPUI UI tests on both `macOS VM 1` and `Omarchy VM 4`), plus live dual-platform `verify-quarry` journeys with attached before/after screenshots on each PR:

| Verification Area | Coverage & Evidence | PRs |
|---|---|---|
| Bounded regex & expression grammar round-trip + fuzzing | `cargo test -p quarry-core filter_expr` (5 tests including structured/mutated fuzz invariants `parse(print(q))` and canonical `print(parse(text))`), `cargo test -p quarry-core regex` (6 tests including ReDoS/size/nesting limits, UTF-8/UTF-16/Latin-1/Win-1252, sparse overlays, parallel parity), plus `ParallelWorkerPool` budget-arithmetic, contention, unwind-safety, oversized-fallback, and non-regex `Arc`-sharing tests | `#232`, `#234`, `#238` |
| Keyboard-first navigation, opt-in Vim, Command Palette, Column Jump (`C34`) | Arrow cursor, Tab focus contract, opt-in Vim (`hjkl`/`gg`/`G`/`0`/`$`/`n`/`N`) inactive in inputs/IME, `Cmd/Ctrl+K` palette, `Cmd/Ctrl+L` & `#N` column jump unhiding & centering wide columns; live-verified on `macOS VM 1` & `Omarchy VM 4` | `#240` |
| Bounded Cell Inspector & Hover-to-Peek (`C11`, `C36`) | Zero-heavy-dep JSON/stack-trace/Markdown lexers, `10 MiB` single-line cell test, duplicate-key & exact-number pretty JSON, zero-I/O Hover-to-Peek; live-verified on `macOS VM 1` & `Omarchy VM 4` | `#242` |
| Rectangular Selection & Smart Copy (`C37`) | CSV/TSV/JSON/SQL `IN (...)`/Markdown golden-output escaping unit tests (verbatim leading zeros & large IDs, `absent` vs `""` vs literal `"NULL"`), streaming `64 MiB` post-escape cap preserving clipboard on failure, Copy Row unchanged; live-verified on `macOS VM 1` & `Omarchy VM 4` | `#244` |
| Pinned Columns, Frozen Header Band, Semantic Tinting & Focus Mode (`C12`, `C14`, `C30`) | `0..=8` pins within 64-col paint budget, hiding a pin auto-unpins, wide jump across col 64 with pins, `0..=16` frozen header preamble rows, WCAG AA `>= 4.5:1` non-amber semantic tinting, Focus Mode `95.19% >= 95%` at `860 × 540` min window; continuous gridlines (`#249`); live-verified on `macOS VM 1` & `Omarchy VM 4` | `#247`, `#249` |
| Custom TOML Themes & Custom Keybindings (`C14`, `C34`) | Strict non-symlink containment (`O_DIRECTORY \| O_NOFOLLOW`, Windows `FILE_FLAG_OPEN_REPARSE_POINT`), `64 KiB` cap, WCAG AA `>= 4.5:1` across 36 pairs (`#250`), OS-reserved/screenshot & text-input shortcut protection, conflict detection, synchronized native menus & Command Palette hints, safe fallback warnings (`#252`); live-verified on `macOS VM 1` & `Omarchy VM 4` | `#250`, `#252` |
| Accessibility (`T2` status) | Keyboard-only journeys and AccessKit trees (`accesskit_macos` on `macOS VM 1`, `accesskit_unix` AT-SPI on `Omarchy VM 4`) verified across Phase 6 controls; audible VoiceOver speech readout check remains tracked under `T2` in [`V1_CLAIM_LEDGER.md`](../V1_CLAIM_LEDGER.md) | `T2` |
