# Benchmark and verification reports

For a performance comparison, start with the [dataset setup and reproduction commands](../BENCHMARK_DATASETS.md). Match the input hashes, operation, hardware, worker count, and cache state in the report. In particular, a warm filesystem cache can coexist with an empty Quarry index cache. CLI bootstrap time measures when rows are available to the caller. Desktop first paint includes rendering.

## Engine comparisons

| Question | Evidence |
|---|---|
| What is the reference result on the weather and Hacker News datasets? | [Single-threaded baseline](2026-11-21-phase1-public-datasets-baseline.md) and [expected output hashes, byte counts, and row counts](2026-11-21-phase1-public-datasets-golden.json) |
| How much do parallel indexing, searching, and filtering change throughput? | [Engine measurements](2026-11-21-phase2-engine-benchmarks.md), including sidecar hits and misses |
| What do sort, deduplication, and Replace All cost when the data exceeds the memory budget? | [Out-of-core benchmarks](2026-11-22-phase3-out-of-core-benchmarks.md), including whole-command time and output parity |
| Why does the join engine use a partitioned hash join with a sort-merge fallback? | [Join profiling](2026-11-22-phase3c-join-profiling.md) compares implementations on the same wide and narrow workloads |

## Desktop evidence

- [GPUI hardening](2026-11-23-phase4b1-gpui-hardening.md) records the dependency audit, accessibility checks, and macOS and Wayland observations before the frontend switch.
- [Workbench verification](2026-11-23-phase4b2-gpui-workbench-verification.md) records the 200-file, multi-window runs and resource observations in both VMs.
- [Packaging cutover](2026-11-23-phase4b3-gpui-cutover-verification.md) covers installation, rollback, and platform integration for the GPUI transition.
- [Word-wrap measurements](2026-11-26-phase5a6-adaptive-word-wrap.md) compare layout cost across file sizes and long cells.
- [Interactive exploration and regex verification](2026-11-29-phase6-exploration-benchmarks.md) records public-dataset regex vs. literal throughput, split latency attribution, Python oracle parity, Hover-to-Peek, and 10 MiB Cell Inspector timings.
- [Homebrew cask verification](2026-12-05-homebrew-cask-verification.md) records the `v0.2.0-beta.9` Apple Silicon VM audit, clean install, Gatekeeper launch, and uninstall checks for `danchamorro/homebrew-quarry`.

## Earlier measurements with distinct coverage

These runs used earlier builds. Their revisions, fixtures, and UI observations belong to the dates in the reports.

| Workload | What the report preserves |
|---|---|
| [50 GB capability suite](2026-08-22-50gb-capability-suite.md) | Engine operations on a 48.25 GiB input, beyond the size of either public benchmark CSV |
| [Delete selected rows](2026-09-04-delete-selected-rows.md) and [insert rows and columns](2026-10-10-row-column-insertion.md) | Separate large-file rewrite measurements and output checks for deletion and insertion |
| [Date and time sorting](2026-10-10-date-time-sorting.md) | Date ordering checked against an independent expected output |
| [Bulk cleanup](bulk-cleanup.md) | Selected-column transforms on a 17 GiB synthetic input |
| [Inspection and recovery](../INSPECTION_VALIDATION.md) | Inspection of UTF-8 and UTF-16, cancellation, and byte-for-byte recovery checks |
| [Gzip input](2026-11-20-compressed-files.md) | Compressed-input limits, resource observations, and [machine-readable results](2026-11-20-compressed-files.json) |

The [archived benchmark directory](https://github.com/danchamorro/quarry/tree/c3febf35a86dfde37122fa6cf49b44d454288156/docs/benchmarks) includes the verification reports for v0.1.0 beta builds 127, 140, and 167. Each report identifies the archive tested and the limits of those checks. The [claim ledger](../V1_CLAIM_LEDGER.md) records which product targets have sufficient evidence and which still need testing.
