# Quarry Architecture

## Objective
Quarry must operate on files larger than available RAM. Treat it as a **large-file data engine with a desktop interface**, not a conventional text editor that happens to parse CSV.

## Current design
```text
GPUI desktop app (`apps/quarry-gpui`)
   |
quarry-workbench
   +-- UI-neutral Document, WorkingCopyState, EditHistory, StructuralOverlay
   +-- ColumnView, GridSelection, RowSelection, GridCursor
   +-- WorkbenchTab state, WorkbenchScheduler (200-tab dormancy, multi-window, FD budget)
   +-- WindowId / DocumentId, CommandId enablement & targeting
   +-- CompressedDocument / DecompressionSlots, Theme/Storage preferences, multi-file workflows
   |
   +----------------+<--- CLI (`quarry-cli`) / AppKit comparator (`quarry-appkit`, frozen)
   |
quarry-core
   +-- Session and format detection
   +-- Structural index worker
   +-- Bounded viewport reads
   +-- Literal and bounded regex search
   +-- Filter expression parser and bounded filter-index worker
   +-- Bounded filtered-row read worker
   +-- Streaming filtered-export worker
   +-- Streaming edited Save and Save As worker
   +-- Split analysis worker
   +-- Streaming structural materialization worker
   +-- Append-only live watch worker (kqueue / inotify / polling)
   +-- External merge sort worker
   |
quarry-delimited
   +-- Record scanner
   +-- Delimited record parser
```

The GPUI desktop app (`apps/quarry-gpui`, adopted in [ADR 0013](adr/0013-adopt-gpui-desktop-frontend.md)) is the sole active desktop UI for macOS and Linux/Omarchy (`apps/quarry-egui` was retired following Phase 4B-3 cutover verification). `quarry-workbench` owns the frontend-neutral document, tab, dormant-tab scheduler, multi-window command enablement, theme, and workflow model so frontends only render and dispatch. The CLI exposes the engine and benchmark commands. `apps/quarry-appkit` is **frozen as-is**: it stays building in the workspace as a historical macOS comparator and receives no new features. The Rust engine and workbench crates stay UI-independent so new filter operators, transformations, sorting, and export reuse the same boundaries.

## Current workspace
```text
quarry/
  crates/
    quarry-delimited/
    quarry-core/
    quarry-workbench/
  apps/
    quarry-cli/
    quarry-gpui/     # active packaged desktop UI (ADR 0013)
    quarry-appkit/   # frozen comparator (no new features)
  packaging/
    linux/           # XDG installer, uninstaller, and .desktop launcher
    macos/           # Info.plist
    licenses/        # audited third-party notice inventories
  scripts/           # macOS/Linux packaging, notices, benchmarks
  fixtures/
  docs/
```

`quarry-cli` provides the `quarry` and `quarry-bench` binaries. File access,
structural indexing, bounded viewport reads, literal search, and filtering
remain modules in core until their APIs or dependencies justify separate
crates. See
[ADR 0001](adr/0001-initial-engine.md).

## Character encoding boundaries

Session resolves Auto from a Unicode BOM, otherwise UTF-8. Explicit options
cover UTF-8, UTF-16 LE/BE, Windows-1252 and ISO-8859-1. No heuristic changes how
a file is read. When nobody chose an encoding and there is no BOM, opening also
checks the bytes it already read for the first rows and may attach an
`EncodingSuggestion` to the session. Frontends show it, and only an explicit
reopen or `--encoding` applies it. Physical file offsets remain the unit of the structural index and
source guards. The encoding-aware scanner maps UTF-16 code units to structural
tokens without confusing low bytes of non-ASCII characters with CSV syntax;
legacy streams bypass UTF-8 BOM recognition.

Each bounded record is decoded to UTF-8 before field parsing, filter/search
matching, sort keys, cleanup, or edit overlays. UTF-16 validation rejects
unpaired surrogates and odd trailing bytes; Windows-1252 rejects its five
undefined bytes. UTF-8 retains the existing raw-byte/read-only-invalid-value
behavior. Both native and decoded record sizes are bounded.

ExportTarget strictly encodes generated UTF-8 records to the selected native
encoding, tracks actual output bytes, and publishes only after source checks.
Unrepresentable edits leave the original and unpublished destination untouched.
Save As UTF-8 explicitly changes the output encoding. Sort runs contain
normalized UTF-8 records and keys; completed output indexes carry encoding
provenance. Combine validates matching resolved encodings and decoded headers,
then copies native records while encoding any inserted line ending.

The desktop keeps an explicit encoding choice through reload and opens native
working copies with their resolved encoding. Save completion reopens with the
actual output encoding. Every file-oriented CLI command accepts --encoding;
convert-utf8 provides the explicit conversion path.

## Format profiles

A format profile is a named set of open options: delimiter, header mode, preamble
rows and encoding. `crates/quarry-core/src/format_profile.rs` owns the version 1
TOML schema and the store, so the desktop app and CLI read and write the same
files in `quarry/formats/` under the XDG configuration folder.

- **Schema:** The parser accepts only the documented keys, quoted strings and
  whole numbers. An unknown key, value, section or version is an error with the
  file and line. A newer version is reported before its unknown keys. Quarry adds
  no TOML dependency: `strict_toml.rs` holds the lexical rules shared with
  `keymap.toml`.
- **Quote and escape:** The delimited scanner can frame other quote and escape
  bytes, but search, edits, sort, exports and saves assume doubled `"`. The schema
  therefore names `quote` and `escape` and refuses every other value instead of
  ignoring it. Accepting more needs the same dialect in the sequential scanner,
  the field decoder and every writer.
- **Files:** Names are plain ASCII without separators, so they cannot leave the
  folder and work on case-insensitive disks. Reads are bounded to 64 KiB and
  refuse symbolic links below the user's own configuration root. Saves go through
  `ContainedDir` and are atomic. Replacing an existing name is a separate request
  and needs one regular file with that name.
- **Precedence:** An explicit option comes first, then the profile, then automatic
  detection, for each setting separately. Preamble rows are never detected. Their
  default is zero. Every CLI command parses these options
  through `FormatArgs`, which keeps an explicit `auto` apart from a missing
  option.
- **No automatic use:** Nothing maps a file name or folder to a profile. In the
  desktop app, choosing one fills in the Format controls and **Reopen** applies
  them.

## File access

The GPUI desktop app runs in a single process across multiple windows and up to
200 open document tabs managed by `quarry_workbench::WorkbenchScheduler`. Idle
tabs—both clean and dirty—can transition to a dormant state (retaining
canonical-path and `(dev, ino)` hard-link identity, plus sparse edits, history,
and private working copies for dirty tabs under explicit overlay and scratch
caps, while evicting heavy structural indexes and row buffers) so active tabs
stay within an internal code-counted `< 128` file-descriptor reservation budget
(`FdBudgetLedger`); at most two file-writing operations run concurrently across
tabs, Combine Files, and Join Files. Temporary working files are released when
their owning document closes. See [ADR 0007](adr/0007-document-tabs.md) for
lifecycle and resource policy.

Core uses parallel positional reads (`pread` / `FileExt::read_at` with OS read-ahead hints on Unix; `seek_read` on Windows) through `crates/quarry-core/src/positional_io.rs` and a bounded `EnginePool`. Memory mapping (`mmap`) on user source files remains intentionally avoided so external file truncation or media removal surfaces as a clean `SourceChanged` or I/O error rather than an unrecoverable `SIGBUS` ([ADR 0001](adr/0001-initial-engine.md)).

## Progressive open
Bootstrap by sampling a bounded region and parsing enough rows for the first viewport. Return that viewport immediately. Continue structural indexing in background workers.

## Compressed files

Quarry opens gzip (`.gz`) and Zstandard (`.zst`, `.zstd`) delimited files
read-only; see [ADR 0012](adr/0012-compressed-delimited-files.md). Detection uses
the file signature, not the name. bzip2, XZ, ZIP, legacy Zstandard (v0.1–v0.7),
and tar archives (`.tar.gz`, `.tgz`, `.tar.zst`, `.tzst`, or a 512-byte `ustar`
header) are rejected with a message that names the format.

`CompressedBootstrap` decompresses only as far as the first rows need, in
memory. The app shows those rows at once through an inert preview session that
names no readable file. `CompressedDecompressJob` then streams the source once
into an owner-only private copy in the temporary-storage folder and builds the
structural index in the same pass. Rows already written can be read while the
pass runs. On completion the document adopts the copy's `Session` and index, so
no second scan runs, and search, filters, filtered export, Save As, and
inspection read the copy unchanged.

The pass verifies every gzip member's CRC-32 and length, strictly validates every
Zstandard frame per RFC 8878 §3.1 (concatenated data frames, bounded skippable
frames, pre-allocation `128 MiB` / `windowLog <= 27` window bound, no external
dictionaries, declared `Frame_Content_Size`, and any present xxHash64 content
checksum), and rejects empty-output streams and trailing data. Valid checksum-free
Zstandard frames are accepted by default and reported as
`Integrity: structural only (no checksum)`, with `--require-checksum` (CLI) and a
persisted desktop setting to fail closed when checksums are absent. It keeps a
256 MiB free-space reserve, checked before the first write and every 64 MiB (and
up front with the exact size when the bootstrap verified it), and honours an
optional decompressed-size cap (`--max-decompressed-bytes` in the CLI).
Cancelling, a failure, or closing the document deletes the copy; the CLI also
cancels on Ctrl-C. In the app, a cancelled or failed open keeps only the
bootstrap rows as a preview, and an active decompression counts against the
two-operation limit. A delimiter, header, or encoding change re-reads the
existing copy while the source is unchanged; Reload from Disk always
decompresses the source again.

A compressed document has no in-place Save and no editing, structural, sort,
duplicate, or replace commands. Save As and Save As UTF-8 write an uncompressed
copy, which then opens as an ordinary document. Quarry never writes gzip, so
every output name ending in `.gz` is refused. Join Files and Combine Files need
an uncompressed copy first. The macOS bundle declares gzip archives
(`org.gnu.gnu-zip-archive`) with the Viewer role.

## Live Watch Mode

Live Watch Mode streams rows appended to an active delimited file without
re-indexing it; see [ADR 0016](adr/0016-live-watch-mode.md). It is opt-in and
limited to clean, fully indexed whole files that are not compressed, are not
reserved as a join input, and have no running operation; the tab stays read-only
until watching stops.

`crates/quarry-core/src/watch.rs` owns a `LiveWatchJob` built on a `WatchBackend`:
native `kqueue` on macOS, `inotify` on Linux, and bounded polling for network
filesystems and platforms without a native vnode watch. Local reconciliation
runs on a 250 ms interval alongside native events; network polling uses 500 ms.
The notification backend and its self-pipe pair add three descriptors on
`kqueue`/`inotify` and none under polling, which is why watching counts against
the workbench's open-descriptor budget instead of being free.

The job keeps the pinned source descriptor and its `FileIdentity`, then scans
only bytes past the last committed record boundary in the same encoding, dialect,
and quote state as the index. Bytes past the final newline are held as a
**provisional tail** (`WatchProvisionalTail`) and are never committed as a record
until a newline terminates them; the pending tail is capped at 64 MiB. Commits
advance the committed record end, row count, and a monotonic generation that the
viewport uses to extend reads without repainting settled rows. When an active
filter is set, the job maintains its filter index incrementally and reports
matching-row counts while watching.

Watching stops itself with a `WatchAlert` when the file identity changes after a
rename rotation (`Rotated`), when the file shrinks (`Truncated`), when the
committed tail seam is rewritten in place by an overwrite or `copytruncate`
(`Rewritten`), or on a parse/encoding/I-O failure. The app turns `Rotated` into
**Open New File** and `Truncated`/`Rewritten` into **Reload from Disk**;
stopping cleanly hands back a reconciled `Session` and index so the tab returns
to normal editing.

## Structural indexing and persistent sidecar cache

Delimited files cannot be indexed correctly by blindly finding newline bytes because quoted fields may contain line breaks. The indexer tracks dialect and quote state across chunk boundaries.

`crates/quarry-delimited/src/simd.rs` provides a runtime-dispatched 64-byte SIMD structural scanner (Apple Silicon NEON, x86_64 AVX2, and pure-scalar fallback) verified against a scalar oracle for byte-identical record boundaries. Multi-threaded parallel indexing splits large files across `EnginePool` workers using positional I/O, starting with a 256 KiB byte-stride checkpoint interval (smaller or serial-path inputs start at one checkpoint per 4,096 records) under a 16 MiB default checkpoint budget, doubling the stride/interval and compacting checkpoints if needed.

An optional privacy-preserving **persistent sidecar index cache** (`crates/quarry-core/src/sidecar.rs`) accelerates reopening large unchanged files. Sidecar files live under an owner-only cache directory (`0700` dir / `0600` files, `O_NOFOLLOW`/`O_EXCL` atomic writes, 256 MiB LRU cap, automatic opt-out on network/FAT/exFAT filesystems) with keyed opaque filenames and store **only** structural offsets, file identity, and content hashes—never filenames, headers, or cell contents. Users can clear the cache at any time via **File → Temporary Storage…**.

## Parallel out-of-core execution, adaptive 300 MB budget, and hash-join
Out-of-core Sort (including Natural sort) and Find & Remove Duplicates (selected columns or whole-row `DuplicateTarget::AllFields`) share bounded parallel workers and an adaptive **300 MB** default memory budget drawn from `EnginePool`'s shared byte budget ([ADR 0005](adr/0005-temporary-storage.md) amendment). When a run fits within its share of the budget it completes without disk spills while producing byte-identical output to the multi-pass external merge path; larger or worker-split runs spill seamlessly. Parallel Replace All streams through an output-byte-bounded 64 MiB reorder buffer (`crates/quarry-core/src/replace_parallel.rs`).

Join Files uses a partitioned multi-threaded **Hash-Join** under its own 512 MiB memory budget with key-only late materialization and automatic fallback to external sort-merge on heavy key skew ([ADR 0011](adr/0011-bounded-file-joining.md) amendment).

## Pause/resume indexing, bounded section windows, splice-save, and row bookmarks
- **Pause / Resume Indexing & Live Resource HUD:** Background indexing supports park-the-job pause/resume without parking pool worker threads (`PinReason::IndexingPaused`), paired with an off-thread (`<= 2 Hz`) Live Resource HUD reporting `phys_footprint` (macOS), `VmRSS` (Linux), and per-volume free disk space without probe writes.
- **Bounded Section Windows (`Session::open_section`):** Opens arbitrary byte slices of multi-gigabyte to multi-terabyte files (verified on a 20 TiB sparse file) using checked `u64` arithmetic, outward line-boundary snapping, and an explicit two-tier boundary trust contract (`BoundaryTrust::Verified` vs `BoundaryTrust::Speculative`) with pausable/cancellable `VerifyBoundaryJob` ([ADR 0014](adr/0014-large-file-controller-and-section-windows.md)).
- **Guarded Section Splice-Save:** For `Verified` sections, saves section edits back into the full source file by assembling `prefix + rewritten section + suffix` in private staging—using APFS `fclonefileat` or Linux `FICLONE` consistent-snapshot copy-on-write when supported, with a bounded streaming fallback—under strict source guards, dirty mutual exclusion across sibling tabs, and post-splice sibling refresh ([ADR 0015](adr/0015-guarded-section-splice-save.md)). `Speculative` sections allow **Save Section As New File** until boundaries are verified.
- **Session Row Bookmarks:** `RowBookmarks` (capped at `10,000` entries per document, keyed by source generation, record start offset, and global ordinal) tracks marked rows across cell edits, filtering, and tab dormancy, shifts deterministically on row inserts/deletes, and clears cleanly (restorable via Undo) on full-file reorder/dedup operations.

## Parsing
Optimize common paths without compromising quoted fields, escaped quotes, embedded delimiters/newlines, CRLF/LF, UTF-8 boundaries, malformed records, wide rows, or giant fields. Avoid allocating an owned string for every cell; materialize only what the viewport needs.

## Viewport
The engine seeks from a structural checkpoint and parses a bounded range of records. The GPUI grid reports the visible row range to the workbench, which requests viewport data with overscan. Rendering tracks visible columns independently of the file’s record width.

## Column views

Source column numbers identify fields across hiding, reordering, and search. The columns popover changes the display order and visibility. These changes leave the document clean. In-place Save preserves source order. Save As can apply the display order to a new copy and includes all columns, even hidden ones. Structural Move and Delete operations create a new working version.

The opening viewport supplies an initial width. During the ordinary background
index pass, the encoding-aware scanner counts fields in completed logical records
and publishes the widest count with progress. The viewer appends newly found
columns without resetting the layout and confirms the count on successful
completion. Sort-produced indexes carry the width collected during run creation.

The [Cell Inspector](../apps/quarry-gpui/src/cell_inspector.rs) reads the selected value independently of grid clipping. The hover preview uses already-loaded viewport data. Opening the drawer exposes syntax highlighting, raw text, and bounded JSON formatting. Grid focus, range selection, and the inspector therefore share the selected cell identity while serving different read and copy operations.

## Clipboard copying
Quarry maintains two distinct clipboard contracts so row-level raw data export and display-space rectangular Smart Copy never silently collide:

1. **Copy Row (source-space TSV):** Selecting a row via the `#` gutter and pressing **Copy** (`Cmd/Ctrl+C`) or choosing **Copy Row** serializes every actual source field of that row in physical file/source-column order as UTF-8 TSV, including columns currently hidden in the view, applying the sparse edit overlay and excluding the header and synthetic row number. Fields containing tabs, line breaks, or quotes are RFC-style quoted with doubled embedded quotes.
2. **Copy Range / Smart Copy (display-space):** Selecting a rectangular cell range (`Shift+Arrow`, `Shift+Click`, `Shift+Home/End`, `Shift+PageUp/PageDown`, `Shift+Cmd/Ctrl+Arrow`) or choosing **Edit → Copy As** / cell context menu / Command Palette **Copy as TSV / CSV / JSON / SQL IN / Markdown** serializes selected visible rows (including filtered views) in display order × shown columns in display order only—never hidden columns—while applying sparse cell edits. The rectangular selection (`DisplayCellRange`) is bound to the document's `view_revision` and cleared cleanly whenever filtering, sorting/materialization, reload, or column visibility/order changes.
   - **Zero type inference:** All formats keep cell text verbatim so leading-zero codes (`007`) and large integer IDs survive unmodified. CSV/TSV map ragged absent fields to empty; JSON maps absent fields to `null`, empty cells to `""`, literal `NULL` to `"NULL"`, and falls back from object rows to array-of-arrays (`[[...]]`) when headers are absent (`HeaderMode::NoHeader`), empty, or duplicated; SQL `IN (...)` uses ANSI SQL quoting (`NULL` for absent, `''` for empty, `'NULL'` for literal `NULL`, single-column `IN ('a', ...)` or multi-column row tuples `IN (('a', 'b'), ...)`, treating `\` literally and warning when backslashes are present so MySQL/MariaDB users enable `NO_BACKSLASH_ESCAPES`); Markdown pipe tables escape `\` → `\\` and `|` → `\|` and convert `\r\n`, `\n`, and `\r` to `<br>`.
   - **Bounded streaming & error preservation:** Small in-memory selections serialize directly; larger (`> 64` rows) or unbuffered selections (including filtered and live-watched views) stream in 512-row chunks via a cancellable background worker through `Session` / `FilterIndex` / `LiveWatchReader`. Invalid UTF-8 refuses the copy cleanly without lossy replacement, the 64 MiB (`MAX_COPY_BYTES`) cap is enforced **after escaping** during serialization, and any error or view invalidation leaves the existing system clipboard untouched.

## Bounded memory
Core defaults to 1 MiB read chunks, with a 64 MiB bootstrap and record limit and
fixed budgets for the adaptive structural and filter indexes. The UI retains
the bounded bootstrap rows, one source viewport buffer, one filtered viewport
buffer when filtering is active, compact metadata per known column, bounded
individual-edit history, the user-driven Find navigation history, and at most a
64 MiB clipboard payload.
[ADR 0002](adr/0002-defer-viewport-cache.md) records why an application viewport
cache remains deferred. The conditional reassessment is tracked in
[issue #77](https://github.com/danchamorro/quarry/issues/77).

Before a materialized operation, unsaved cell and header values remain a sparse
overlay on the active indexed CSV. A confirmed Split, Combine, Move Selected
Columns, Delete Selected Columns, Delete Selected Rows, Insert Rows, Insert Columns, or Replace All does not
stay as a lazy operation. A bounded worker materializes the operation and sparse
overlay into a private working CSV, then Quarry reopens that file as the ordinary
indexed document. Split first makes a cancellable analysis pass that retains
only the current bounded record and width counters.
The materialization pass retains a fixed read chunk, one bounded decoded
record, and its output fields. Replace All additionally retains only its two
literal inputs and a replacement counter, not every match.
RAM therefore grows with user changes, schema width, and record size rather
than file size.

The materialized working copy necessarily uses disk proportional to the current
document. Quarry retains the current private CSV and may retain one adjacent
private CSV for one-level structural Undo or Redo. Each retained version keeps
its individual-edit history, limited to 1,000 combined Undo and Redo entries and
16 MiB of before-and-after text payload. There are at most two retained versions;
background preparation and history switching may temporarily clone this state.
These limits cover history payload, not the sparse overlay or allocator
overhead. Its private directory is owner-only, and each materialized CSV is
created with owner-only permissions.
Quarry removes private working files on Discard, successful publication,
document replacement, and shutdown.

## Temporary storage and capacity checks

The shared core storage inspector checks the target volume's available bytes
and probes private-file creation, writing, and removal. Unix uses `statvfs` via
rustix; Windows uses `GetDiskFreeSpaceExW`. Unavailable, unwritable, and
insufficient locations report a path-specific storage error, separate from
source-conflict errors. Checks are advisory: existing RAII targets still remove
unpublished files after later write, flush, sync, or cancellation failures.

Private working-copy, sort, and duplicate jobs keep their output in a job-owned
staging directory on the destination volume. On Unix that directory is created
with mode `0700` and its file with mode `0600`. After flush and sync, progress
reports `done` so the caller can consume `wait()`. The worker then rechecks the
source and publishes without replacing an existing destination. Cancellation
or drop wakes a waiting worker and removes only its staging, never the requested
destination. Public Save, Save As, and filtered export still publish without
waiting for result consumption. Private-job elapsed time can include the wait
for the caller's handoff; final publication errors still come from `wait()`.

The GUI's working-folder choice persists across restarts and is revalidated on
every use (mounted, owner-accessible, not a symlink); if validation fails, Quarry
surfaces a notice and requires reselection rather than silently falling back to
another volume. Each generation is
created in an owner-only directory under that folder. A folder change retains
previous directories needed by the active document and adjacent Undo/Redo
snapshot. History lookup and cleanup recognize all owned directories. Existing
versions already reduce available space on their volumes; they are displayed
separately and never counted twice as new allocation.

Output estimates include serialized sparse edits, transformation padding and
quote growth, replacement expansion, and spill generations. Sort and duplicate
workers count logical records in a bounded cancellable pass before estimating
capacity; expanding rewrites also obtain the real row count. This avoids
assuming each source byte is a row. Raw exports and sparse saves do not need
that counting pass. Checks precede data writes and run on workers.

The GUI reviews allowances of at least 256 MiB before starting writes. It uses
the completed index and, for Split, the existing read-only width analysis.
Folder inspection runs off the render thread. A checked folder can only be
accepted while its path is unchanged and its available space covers the
allowance. The engine repeats the check when the job starts. Smaller jobs use
the same engine checks without an extra confirmation.

Save and export staging always remains on the destination volume. Each writer
keeps unpublished output inside an owner-only directory (0700 on Unix). New
export and recovery files are owner-readable/writable (0600 on Unix), independent
of the process umask. On macOS, inherited ACLs are removed from the new staging
directory and files before writing. Sort and duplicate spill directories and files
use the same ACL protection. Failure to establish private staging aborts
the operation. Filesystems without ACL support use verified private POSIX modes;
filesystems that cannot enforce private access are rejected. For Unix file-only drop folders, staging may use the user's
normal temporary directory after verifying it is on the destination filesystem.
Replacing an existing file preserves its standard permissions and, on macOS,
restores the existing destination ACL inside private staging before publication. Sort and
duplicates can use a separate scratch folder through additive Session APIs and
CLI `--temp-dir`. Their preflight checks both scratch and destination, combining
the allowance when both share a volume. See
[ADR 0005](adr/0005-temporary-storage.md) for the capacity policy.

## Concurrency
Rust workers currently handle indexing, overlay-aware literal and bounded regex search,
filtering, filtered viewport reads, filtered export, Split analysis, structural
materialization, external merge sorting, Replace All, and edited Save and Save
As. Each long operation publishes progress and supports cancellation.
Jobs normally join before they are dropped. Rapid filtered navigation cancels
obsolete reads, keeps only the newest pending window, and joins a cancelled read
after it finishes. Filter resets and document lifecycle changes detach an active
read-only viewport worker so the render thread never waits for cleanup; each
worker owns its resources and exits at its next cancellation check. An active
filtered export, structural materialization, Save, or Save As blocks document
replacement until cancellation finishes. App shutdown joins active output
workers so temporary-output cleanup is guaranteed.

## Search and filtering

Find/Replace, Filters, and Text sorting each carry an independent case-sensitivity
setting with their operation input. The unchecked default folds ASCII letters
for comparison while leaving all other bytes unchanged. **Match case** selects
raw byte comparison. This preserves byte offsets and invalid UTF-8 handling
without claiming locale-aware or full Unicode case folding.

The GPUI [Query Bar](../apps/quarry-gpui/src/query_bar.rs) and CLI `filter --where` and `export --where` share the [filter expression parser](../crates/quarry-core/src/filter_expr.rs). The desktop stores each tab’s draft separately from its active query. Invalid input leaves the active result visible. Apply and live edits submit validated queries to the same filter engine as the rule builder.

Literal matching stays the default. `crates/quarry-core/src/regex_match.rs` adds
opt-in bounded regular expressions for `quarry search --regex`,
`quarry filter --operator regex`, and `quarry export --operator regex`. Patterns
match decoded field values with unsaved cell overlays applied, so per-field `^`
and `$` anchors do not span newlines inside a quoted multiline cell; regex
matching uses Unicode simple case folding under `--ignore-case`, while literal
matching keeps ASCII folding. Every pattern is validated before scanning against
explicit bounds — 4,096-byte pattern length, 2 MiB compiled program, 2 MiB DFA
cache, nesting limit 64, and at most 16 regex predicates per compound filter
query — so a pathological pattern fails immediately instead of consuming worker
memory or time.

Literal Find Next uses the Find/Replace setting in a cancellable core worker
after structural indexing. It
starts at the nearest row checkpoint, scans fixed 1 MiB chunks with the shared
delimited-record scanner, parses one bounded record at a time, substitutes any
sparse edit for the corresponding existing data cell, and retains only the
first decoded-cell match. Edits aimed outside existing data cells are ignored.
The job publishes byte/row progress and joins its worker on wait or drop. Memory
therefore depends on the query, fixed chunk, 64 MiB maximum record and decoded
fields, sparse cell overlay, one match, and bounded structural index, not on
file size or match count.

Find Previous does not start a reverse file scan. The desktop retains matches
already visited for the current query and case setting, then moves backward or
forward through that history until Find Next must resume the bounded worker.
The history grows with explicit user navigation, not the file's total match
count.

**Replace in Cell** operates only on the revealed current Find match. It
replaces every non-overlapping literal occurrence in that cell's effective
value under the same Find/Replace case setting, records the result through the
same sparse-edit and individual-history path as inline editing, and starts the
next search. **Replace All** also uses
that setting, applies sparse data-cell edits first, skips the header, and
streams every data record through the existing private rewrite worker. A
successful run publishes and reindexes a private working CSV, then participates
in the existing one-level change history. No match, cancellation, record-limit
failure, or source conflict publishes a result. Exact core and desktop
regressions cover these semantics and the accessible controls.

Filtering scans an immutable snapshot of sparse data-cell edits over the active
CSV. Filter indexes share the snapshot without copying cell bytes and retain
physical source row identities and offsets. Page reads use the same snapshot
for predicates, while returning original field values as edit/undo baselines.
The viewer overlays current values for display. Committed cell edits and value
Undo/Redo invalidate pending reads and asynchronously rebuild the match set.
Find/Replace and structural operations still require clearing the filter.
Scans and page reads bind to the session source identity and dialect, checking
both file descriptor and path before adopting results. Filtered export applies
the same cell snapshot and header renames through the bounded rewrite path,
with guarded, create-new publication. Save/Save As writes the whole working
file and clears filtering.

A `FilterQuery` owns the Filters tool's case setting and one or more
`FilterPredicate` values. Each predicate stores a source column, operator,
value, and optional upper bound for inclusive Between. Text predicates support Contains, Equals, Does not equal, and bounded regex matching. Numeric operators are Greater than,
Greater than or equal, Less than, Less than or equal, and Between. Numeric
bounds are validated before starting a worker. Each worker compiles them using
the exact canonical decimal key parser shared with Number sorting before
scanning rows. Blank or invalid bounds and reversed Between bounds reject the
query before scanning.

All inclusion predicates within one source column are alternatives, including
numeric rules. Does not equal predicates within that column all apply, and
every filtered source column must match. The two bounds inside one Between
predicate both apply. The scanner parses each bounded record once, then
evaluates the grouped predicates. Text keeps the query's ASCII-folded or exact
comparison mode; numeric rules ignore case mode and compare exact decimal keys
without floating-point rounding. Blank, missing, and invalid numeric data do
not match a numeric predicate. Invalid numeric data does not fail the scan,
and another text inclusion on the same column can still match it. A missing
filtered column rejects that row. `FilterQuery::single` keeps single-predicate
callers compatible with the same path. Filter to This Value and Filter Out
This Value construct text queries with the current Filters setting.

The sequential worker counts every matching row while retaining only adaptive
match checkpoints under a fixed budget. When the budget fills, the checkpoint
interval grows and existing checkpoints compact; the exact match count is
preserved.

Filtered navigation asks for a bounded match range. Core starts a cancellable
background read from the nearest retained match checkpoint, resumes the same
query, and materializes only the requested rows. Rapid navigation
cancels obsolete work and keeps only the newest requested window. The filter
index owns its query so a caller cannot accidentally read its checkpoints with
different filter semantics. Memory therefore depends on the predicate values,
fixed chunk and index budgets, the 64 MiB maximum record and its decoded fields,
and the requested row count, not on file size or match count.

## Filtered export
Filtered export scans the active indexed CSV once with the same decoded-cell
predicate semantics and sparse edit snapshot as filtered navigation. It copies
unedited matching records and an unrenamed header byte for byte to a buffered
temporary file. If a later record becomes the first output record, a leading
BOM-looking data value is protected so reopening cannot strip it. Edited records
and a renamed header are re-serialized with the
document delimiter and each record's original line ending. Matching rows are
not retained. The worker publishes scanned bytes, parsed records, written rows,
written bytes, elapsed time, and cancellation state.

The temporary file is created beside the destination. A successful worker
flushes and syncs it before publishing the destination without overwriting an
existing path. Cancellation or failure removes the temporary file and never
publishes the destination. The source path itself is rejected as a destination.

## Combining files

The standalone Combine Files workflow runs a two-pass core pipeline. A
`CombineJob<CombinePlan>` checks the explicit header mode, matching delimiters,
decoded headers and every record's width. It retains one bounded record and
read buffer, one reference header and metadata per input; it opens one input
at a time. The plan records source stamps, data-row counts and exact output
size. No output is written by this check.

`CombinePlan::start_write` checks destination space and streams inputs in the
selected order through `ExportTarget`. It omits later headers and encoding
BOMs, adds a line ending to an unterminated record and otherwise copies record
bytes. A final CR that belongs to a field receives a separate CRLF terminator
so parsing the result retains that data byte; other unterminated records get LF.
The shared target checks all input stamps immediately before no-clobber
publication, after output flush and sync. Dropped/cancelled/failed jobs remove
staging. Metadata grows with the number of selected files; record memory stays
bounded independently of their total size. The GUI keeps this job outside the
active `Document`, so its edits and history are preserved. See
[ADR 0006](adr/0006-combine-files.md).

## Sorting

Date/time sorting uses explicit fixed formats and compact 12-byte chronological
keys: signed whole seconds (with a sign flip for byte ordering) followed by
nanoseconds. Gregorian calendar validation accepts years 0001–9999. Date-only
and timezone-free timestamps use clock values; RFC 3339 offsets normalize to
UTC without consulting locale or the machine timezone. Blank keys are empty.
Invalid values produce a format-specific data-row/column error before private
publication. Equal keys retain source ordinals in both directions. The existing
external run/merge budgets, source guards, progress, cancellation, storage review,
completed-index handoff, and structural history apply unchanged. Original cell
spelling is preserved. See [the date/time decision](adr/0008-date-time-sorting.md).

Quarry's core sort engine supports 1 to 16 selected numbered columns ([ADR 0010](adr/0010-multi-column-sorting.md))
using stable, ASCII case-insensitive text ordering by default. Column-based
levels support **Text** (with **Match case** switching to raw bytes; the GPUI
desktop dialog applies one shared **Match case** setting across Text levels),
**Number** (exact canonical decimal byte keys), **Natural** (prefix-orderable
ASCII digit-run keys so `v1.9 < v1.10`), **Date / time**, and—in the core engine
and CLI—**Character count** and **Word count**. Whole-row **Shuffle** and
**Reverse** must be used alone as a single-level plan without a sort direction.
**Number** builds exact,
canonical decimal byte keys once per row. The key encodes sign, decimal order,
and significant digits so the same lexicographic run sort and merge compare
numbers without floating-point rounding or expanding scientific exponents.
Equivalent values share a key, including signed zero. Numeric keys add at most
10 bytes to the decoded field. The parser accepts signed dot decimals and
scientific notation with exponents from -1,000,000 to 1,000,000, trims ASCII
whitespace, and reports invalid nonblank values with their data row and column.
The header remains fixed, missing ragged fields compare as empty values, and
keys equal under the selected mode keep their current row order. Blank numeric
keys sort before numbers ascending and after numbers descending.

Character count and Word count validate UTF-8 and encode their counts as
fixed-width big-endian keys. Characters are Unicode scalar values; words use
Unicode whitespace boundaries. Shuffle hashes a seed and each current data-row
ordinal into a fixed-width key using the standard library's DefaultHasher.
The desktop obtains a fresh seed for each operation from RandomState; the
validation CLI can supply a seed to repeat a shuffle within the same build.
Reverse keys use the complemented data-row ordinal. These two modes ignore
column values and only accept ascending key order internally, so the ordinary
merge machinery shuffles or reverses whole rows while keeping the header fixed.

The core worker generates 16 MiB in-memory runs, spills owner-only framed run
files, and uses multipass merging into a private sorted working CSV. Merge
fan-in is capped at 32 and derived from the observed maximum key width while
reserving one pending key and one pending record within a 256 MiB payload
budget plus 30 bytes for numeric key overhead. Fan-in can fall to two for
very wide keys.
Heap entries retain keys and record lengths; only the selected record body is
loaded during each merge step.
The worker applies sparse edits before key comparison and output, keeps a UTF-8
BOM at the file boundary, preserves the header, and treats an absent ragged key
as empty. Before publication, a bounded dual fingerprint verifies the effective
record multiset and exact adjacent-key comparisons verify increasing source
ordinals for every stable tie.

The desktop waits for structural indexing to finish so the data-row count is
known. It combines the current file size, a two-byte-per-row fidelity cushion,
and conservative upper bounds for committed and active sparse edits. For a single non-Natural sort key, the allowance is four times the effective
byte bound plus 68 bytes per data row; single-key Natural plans use `6×`
effective bytes plus 52 bytes per data row; multi-column non-Natural plans use
`6×` effective bytes plus `48 + 44K` bytes per data row (`K` = sort level
count); and multi-column Natural plans use `8×` effective bytes plus `48 + 44K`
bytes per data row—covering two generations of framed runs, duplicated keys
(including numeric and NUL-escaped Natural encoding overhead), and the guarded
output. Scan progress switches to an active
merge phase instead of displaying 100 percent before the worker is done.

Run directories are owner-only, run files and the working CSV are owner-only,
and guarded publication checks the source before exposing the result. The
worker polls cancellation while scanning, seeding and merging runs, and before
final flush and sync. Cancellation, failure, or a source conflict removes every
unpublished run and staging file. Reopening the completed CSV lets navigation,
search, filtering, Save, Save As, Discard, and one-level Undo/Redo continue
through existing physical-row paths. A separate lazy row-order index remains
deferred until a later feature proves it is needed;
[issue #79](https://github.com/danchamorro/quarry/issues/79) records that condition.

The [out-of-core benchmarks](benchmarks/2026-11-22-phase3-out-of-core-benchmarks.md) report sort operation time, whole-command time including verification, output parity, and peak memory on the public datasets.

## Duplicate analysis and removal

`DuplicateSpec` defines a tuple of selected decoded fields. Each field is
length-framed to distinguish concatenation and embedded-byte ambiguities.
ASCII-insensitive matching folds ASCII letters only; sensitive matching keeps
the original bytes. Missing fields use the same empty key as blank fields.
Whitespace and numeric spelling are significant. The combined framed key is
limited to 64 MiB, including eight length bytes per selected column.

Duplicate analysis reuses the external-sort run writer, scanner, merge heap,
source guards, cancellation, and owner-only workspace. It sorts matching keys
with current row ordinals as stable ties, retains the first record per key,
then externally sorts survivors by ordinal to restore their relative order.
Unedited retained records keep their raw bytes; sparse edits are materialized
before matching and output. The UTF-8 BOM and header remain at the file boundary.
No hash set of every key or list of every duplicate row is retained in RAM.

The completed private candidate is a preview, not the active document. The
desktop holds it as a structural operation and shows its extra-row count,
blocking edits and replacement until explicit removal or cancellation. Removal
prepares and indexes the candidate and rechecks both active and original source
stamps before consuming history. It then enters the existing working-copy,
Undo/Redo, Save, Save As, and Discard path. A dismissed or abandoned candidate,
no duplicates, or failure cleans up unpublished output and preserves the prior
document. [ADR 0004](adr/0004-bounded-duplicate-removal.md) records the keep-first decision. The [out-of-core report](benchmarks/2026-11-22-phase3-out-of-core-benchmarks.md) measures the parallel implementation against the single-threaded baseline.

## Document editing and persistence

Editing occurs directly in the grid. The last opened or saved file remains
immutable until Save. Sparse value changes use stable row and column identities
within the active indexed CSV. Cancelling an inline edit does not change
document state, and restoring the current underlying value removes that sparse
entry. A confirmed structural operation consumes the active CSV plus those
sparse edits into a new private working CSV. Quarry then reopens the result,
rebuilds offset-dependent indexes, clears the absorbed sparse overlay, and uses
the new schema as the ordinary editable document. View-only hide and reorder
actions do not alter that document schema. Explicit Move and Delete Selected
Columns actions do.

The first data-cell slice edits only existing valid UTF-8 fields. It accepts
multiline input, but does not create a missing field in a ragged row or replace
invalid UTF-8 with lossy text. The numbered row gutter stores normal, range, and
additive selection as compact physical-record ranges. **Delete Selected Rows**
streams those ranges through the private working-copy path, preserves the
header and unselected records, applies sparse edits to retained records, and
keeps Save, Save As, Discard, Undo, and Redo behavior. Filtering clears row
selection, and row selection plus deletion remain unavailable while filtered.
Row and column insertion are implemented via the guarded rewrite path; see
[Row and column insertion](#row-and-column-insertion) and
[ADR 0009](adr/0009-row-column-insertion.md).

A document is dirty while effective cell or header edits exist, or while its
active CSV is a materialized working copy that differs from the last opened or
saved file. Open, reopen, format changes, and application close must not
silently discard dirty state. Every write path must consume the complete
working copy or remain unavailable while the document is dirty. Discard removes
all sparse edits and private working copies, then restores the last opened or
saved file.

Committed cell and header edits retain their target identity and before/after
values in the active indexed version's delta history. Repeated changes to one
target are separate entries. Undo and Redo replay through the same sparse
overlay update path without recording a new edit. Committing the effective
value again is a no-op, while restoring the underlying CSV value removes the
sparse entry and remains undoable. A new effective edit clears Redo; cancelled
or unchanged edits do not. Oldest entries are evicted to enforce the count and
payload limits. An individual edit exceeding the payload budget clears that
version's history and is not retained. Structural Undo remains blocked if
untracked later sparse edits remain after reaching this history boundary.

One-level structural Undo and Redo move between adjacent indexed CSV versions
and reopen the chosen version as the current indexed grid. Snapshots retain
their sparse overlay and delta history. Undo consumes later individual edits,
then crosses the structural boundary, then exposes earlier individual edits.
Redo restores those earlier individual edits before crossing the boundary.
The toolbar and Command/Ctrl shortcuts share these commands. Focused text
fields keep native text Undo/Redo, and committed-history commands are disabled
during inline editing, conflicting jobs, or source conflict. Active filters
allow value history but block crossing a structural history boundary.

Successful Save or Save As reopening, Discard, and opening or reopening a
document reset both histories. Failed or cancelled operations preserve history
while the current document remains usable. This does not change the existing
post-publication Save reload-failure behavior described below.

Save and Save As use a streaming rewrite rather than in-place record mutation.
Save As publishes a selected destination and leaves the previous source
unchanged. Save creates temporary output beside the current regular file,
preserves its standard permissions, flushes and syncs the temporary file,
checks for external source changes when Save starts and immediately
before replacement, then atomically replaces the source. If a change is
detected, Quarry invalidates offset-backed navigation and requires discarding
the unsaved edits plus reopening the source. Final-path symbolic links are
rejected with guidance to use Save As. Cancellation observed before publication
or a write failure removes temporary output without Quarry replacing the source
or clobbering an existing destination.

The source guard compares the open file and its current path, retaining checks
for identity, size, modification time, and read-only state, plus Unix permission
bits and ownership. On macOS, a valid,
equal data-generation count allows a change to ctime alone, such as an
extended-attribute update. The generation count never substitutes for identity,
size, or modification-time checks. If the count is unavailable, invalid, or
changed, a ctime change is still rejected conservatively. Other Unix platforms
retain their ctime checks.

The rewrite scans the active CSV once with the same quote-aware scanner used by
the other streaming workers and applies any current sparse value edits. It can
copy records without sparse edits byte for byte. Edited records are serialized
with the document delimiter plus that record's original CRLF, LF, or absent
final line ending. An edit targeting a missing row or column, a parse failure,
or serialized output above the limit fails before publication. Save targets the
logical current file only after validating both the original source stamp and
the active working snapshot stamp. Save As publishes a new file and leaves the
previous logical source unchanged.

## Selected-column cleanup

Cleanup shares the guarded streaming save worker and private working-copy
handoff. A selected-column request carries sorted physical column identities and
one operation: Unicode Trim, Collapse repeated spaces, Uppercase, Lowercase or
Fill Empty Cells. Collapse replaces runs of U+0020 with one U+0020, retaining
other whitespace and requiring no allocation for unchanged fields. Missing
fields stay absent; the header is never cleaned. Pending cell values are applied
before transformation.

The cleanup job reports changed cells, not literal replacement occurrences.
A zero-change cleanup discards its private output and preserves the previous
document and history. Ordinary Save As with a cleanup transformation still
creates the requested output. Cancellation and source checks use the existing
worker/publication contract.

The dialog previews at most eight existing cells from twenty loaded rows, with
a 32 KiB input budget and a 4 KiB per-value preview limit. It calls the same
value transformation used by Apply, without scanning the file or decoding
truncated values. The preview is explicitly a sample; output counts come from the
full operation.

Input and output records remain bounded by the existing record limit. Unicode
case conversion has a temporary allocation bounded by three times the input
record limit and validates the output limit before serialization. The conservative
storage estimate includes case expansion or a fill value for every targeted field
in every record. This may overestimate sparse fill operations and never treats
available memory as proportional to file size.

## Column transformations

The desktop calls the multi-column operation **Combine Columns…**, while
`quarry-core` represents that operation as `ColumnTransformation::Join`. This
section uses Combine for the user-facing operation and Join only for the engine
variant.

The desktop's **Move Selected Columns…** and **Delete Selected Columns** actions
both map to `ColumnTransformation::Arrange`. The variant carries the known
source width and the unique source-column indexes to retain in final order.
Move emits every known column in the requested order; Delete omits the selected
known columns. Fields beyond the known source width are appended unchanged so
later ragged data is never discarded because the viewer has not discovered it.

The numbered grid headers own structural selection. The context menu for one
selected column offers **Split Columns…**; selecting at least two columns also
offers **Combine Columns…**. Each command opens a compact modal prefilled from
the current selection. Split requires a non-empty literal separator, while
Combine accepts an optional literal separator. The dialog asks only for the
separator and confirmation. Cancel closes it without changing the document.
The same context menu offers **Move Selected Columns…** and **Delete Selected
Columns**. Move opens a compact modal with a labelled one-based destination
field and Move/Cancel buttons. Delete checks that at least one known column
will remain, then starts after any required storage review (for allowances of
at least 256 MiB).

Split first scans the current data plus sparse edits to derive the maximum
number of separated parts, then replaces the selected column using that derived
schema. The original header stays on the first result, additional headers are
blank and editable, and following columns move to their new one-based document
positions. Rows with fewer parts receive empty fields. If no value contains the
separator, Split reports that nothing can be split and does not materialize a
new generation. Combine reads the selected columns in document order, combines
them with the separator, inserts the result at the leftmost selected position,
and removes the selected originals. The result keeps the leftmost selected
current header. Missing selected fields in ragged rows are empty, and the
resulting header remains editable.

Move removes the selected known columns, keeps them in ascending current
document order as one block, and inserts that block at the requested first
output position. Every unselected known column retains its relative order. The
destination range is 1 through `known columns - selected columns + 1`. An
identity move returns before reserving a working generation so Undo/Redo
history is unchanged. Delete removes only the explicitly selected known
columns and selects the nearest survivor after materialization. Hidden state
and view order are never consulted by either operation.

Storage review precedes materialization when the allowance is at least 256 MiB.
Split performs its analysis pass first. Each Split, Combine, Move Selected
Columns, or Delete Selected Columns operation then streams the current document
into a newly reserved private working CSV.
Only that one operation is evaluated during the stream. After the worker
succeeds, Quarry opens and indexes the result as the normal editable grid. The
user can edit the result or apply another structural command, which repeats the
same process from the current working CSV. Every shown working-document column
is horizontally reachable; the viewport paints at most 64 at a time, and the
desktop uses the core
65,536-column structural trust limit.

The grid exposes column selection state and context actions through AccessKit.
The modals bind visible labels to their input fields, provide named confirmation
and Cancel buttons, announce background status changes, and expose the cancel
action while a worker is active. Reopening a materialized result preserves an
affected surviving column selection in the ordinary grid.

Save streams the current working CSV plus any newer sparse edits and atomically
replaces the logical current regular file. Save As publishes and opens a new
file without changing the previous source. Discard restores the last opened or
saved file. Structural column operations cannot start from an active filtered
view.

Rename-based Save preserves standard permission bits and macOS ACLs but does not
explicitly preserve ownership, extended attributes or resource forks, or hard-link
identity; other hard links retain the old contents. The final source-stamp check
narrows, but does not eliminate, the race before replacement.

After a successful Save or Save As publication, Quarry opens the published file
as the current source and rebuilds offset-dependent indexes before clearing
dirty state. If an in-place Save succeeds but reloading fails, Quarry removes
the stale document from use and asks the user to reopen it. This is required
because even a header rename can shift every later byte offset. Unchanged
records remain byte-preserving where possible; edited records are serialized
with the document dialect.

## macOS packaging and application identity

The internal `quarry-gpui` release binary is packaged as the customer-facing
`/Applications/Quarry.app`. The stable bundle identifier is
`io.github.danchamorro.quarry`, and the bundle executable is `Quarry`.
`packaging/macos/Info.plist`, `assets/quarry-logo-v3.png`, and
`scripts/macos-app.sh` are the versioned packaging inputs.

The package command performs a locked release build, injects the Cargo version,
full-history commit-count build number, full commit, source status, and
architecture, converts the checked-in logo to `Quarry.icns`, applies an ad-hoc
signature, and strictly verifies the candidate. The CI macOS job runs the same
command. Matching payload hashes are expected only from the same checkout,
pinned Rust 1.100.0 toolchain, and macOS SDK; the workflow does not pin the
runner-provided SDK. The package and install commands share a per-user native
file lock, and the packager rejects a checkout that changes while Cargo is
building.

The desktop app holds a shared per-user installation lock for its process lifetime,
while installation holds the exclusive form through replacement and rollback.
This prevents a participating app from starting during a bundle swap. Process
name checks remain as a migration guard for legacy builds that predate the
cooperative lock.

Installation copies the verified candidate beside the final destination,
verifies it again, then swaps it into the canonical path. When a prior installed
app exists, it remains available for in-operation restoration and a verified
zip archive is retained under `~/Library/Application Support/Quarry/Backups`.
The installed plist and signed executable must exactly match the candidate.
After success, the installer removes any legacy app and staged candidate so
LaunchServices has one active application with the canonical identity.

Build artifacts under `target` are not acceptance-test applications. Packaged
interaction checks launch `/Applications/Quarry.app`.

Official releases cross the distribution boundary: `./scripts/macos-app.sh
release --tag <tag>` builds from a clean `main`, signs the app with a Developer
ID identity (`--options runtime --timestamp`), submits it to Apple notarization
through the Keychain `quarry-notary` profile (or CI Apple API key credentials),
staples and Gatekeeper-validates the `.app`, and writes a verified `.zip`, a
signed/notarized/stapled `.dmg`, `SHA256SUMS-macos-arm64.txt`, and
`release-manifest.json` under `target/release-artifacts/<tag>/`. Pushing a `v*`
tag runs `.github/workflows/release.yml`, which creates a Draft GitHub Release
from `CHANGELOG.md` and attaches the signed macOS payloads when the `release`
environment secrets are configured. Local source builds keep the ad-hoc
signature and make no trusted-publisher claim.

## Linux packaging and desktop integration

Linux ships the same GPUI application as a versioned tarball per architecture
(`x86_64`, `arm64`) plus a `SHA256SUMS-linux-<arch>.txt` file.
`./scripts/linux-app.sh` provides `package`, `install [--prefix DIR]`,
`uninstall [--prefix DIR]`, `release [--tag TAG]`, and `self-test`;
`./scripts/linux-app.sh install` is the developer path that builds and installs
into `~/.local`.

`packaging/linux/install.sh` is the user-facing installer inside a bundle. It
verifies bundle architecture parity, runs `ldd` on both binaries, and refuses to
overwrite files it does not own before writing, with `--prefix` selecting a
system-wide destination. It installs `bin/quarry-gpui`, `bin/quarry`,
`applications/dev.quarry.gpui.desktop`, the hicolor app icon, and
`doc/quarry/` (licenses, third-party notices, ownership manifest, and
`uninstall.sh`). `packaging/linux/uninstall.sh` removes only manifest-listed
files and preserves `~/.config/quarry`. `.github/workflows/release.yml` builds
both architecture tarballs and self-tests extraction, installation, and
uninstall before upload.

## UI selection
[ADR 0013](adr/0013-adopt-gpui-desktop-frontend.md) adopts GPUI (`apps/quarry-gpui`)
as Quarry's v1.0 desktop frontend over `crates/quarry-workbench` and
`crates/quarry-core`, superseding the historical [ADR 0003](adr/0003-select-egui-ui.md)
egui/AppKit bake-off (`apps/quarry-egui` was retired on 2026-11-24;
`apps/quarry-appkit` remains frozen in the workspace as a historical comparator).

The [design guide](DESIGN.md) defines the desktop app's visual system: theme
tokens, typography, window structure, shared components, and native menus.

## Benchmarking
Generate deterministic 1 GB, 10 GB, 25 GB, and 50 GB datasets locally,
including multiline quoted fields, wide tables, and long fields. Use separate
malformed-record fixtures for parser correctness.

Track time-to-first-rows, memory, index/search/filter/export/save throughput,
scroll frame time, cache behavior, cancellation latency, and exact edited-output
validation.

The [benchmark guide](BENCHMARK_DATASETS.md) describes the public datasets and how to check output against the frozen digests. The [50 GB capability suite](benchmarks/2026-08-22-50gb-capability-suite.md) records an earlier run on a different fixture. Use each report’s revision and workload when quoting a result.

Delete Selected Rows uses the same guarded private rewrite boundary with direct
record skipping. Its [Phase 8A release validation](benchmarks/2026-09-04-delete-selected-rows.md)
records complete 1 GB and 12 GB runs below 4 MiB peak RSS, unchanged source
hashes, and successful destination reopen checks.

## Architecture rule
**If a feature only works because the entire file fits in RAM, it is not a finished Quarry feature.**

## Row and column insertion

[ADR 0009](adr/0009-row-column-insertion.md) defines physical insertion boundaries.
Row insertion uses the guarded save worker with a fixed read chunk, one bounded
record for pending value edits and one reusable blank row. Untouched source
records stream directly, including records above the rewrite limit. A cancellable count pass validates the boundary;
the copy pass retains original bytes except pending edits and any separator
needed before appended rows. Column insertion is a normal bounded field
transformation and pads short records without dropping late fields. Neither
keeps inserted rows in memory. Existing temporary-storage, source guards,
publication, working-copy history and save boundaries apply.

## File inspection and recovery

Inspection is a separate bounded job over the existing encoding-aware record
scanner. It does not change ordinary opening/indexing into a full validation
pass. A report retains source identity, delimiter, header interpretation,
encoding and a snapshot of effective sparse edits. Reports distinguish complete,
stopped and cancelled coverage, retain at most 1,000 detailed findings, and read
at most 8 KiB for an on-demand source preview.

The scanner certifies complete logical record boundaries. Quoting ambiguity
stops inspection; no newline-based resynchronization is attempted. Text is
checked across all supported encodings. Uneven widths are informational and
relative to the first logical record; no global schema or full-column discovery
is inferred. Native and decoded record bounds are enforced, and field
materialization has an explicit bounded count. Oversized records are framed
without accumulating the entire record.

Known locations distinguish logical records, data rows, physical lines and
encoded source offsets. Edits have no invented source byte positions. Typed
encoding errors retain their native offsets, while generic operation diagnostics
do not reinterpret generated or record-relative offsets as original-file bytes.

Recovery uses the report's effective edit snapshot and explicitly selected
complete data records. The writer de-duplicates selections, rejects header
removal and stale sources, and preserves untouched retained bytes, native
encoding, BOM and record endings. Output is staged through the existing guarded
ExportTarget, fully inspected before publication, then atomically created without
overwriting another path. Cancellation or failed validation drops staging output.

Each desktop tab owns its report and workers. Inspection snapshots share the
session and edit Arcs for cheap freshness comparisons; owned edit values are
materialized only when a job starts. Edits, working-copy replacement, format
changes and source changes invalidate actions and late results. Viewport movement
and switching tabs retain valid reports. Recovery participates in the shared
writer reservation and close/cancellation policy.

Record-local codec failures carry their logical record in a wrapper before they
reach an operation reporter. Their local byte offsets are not presented as
original-file positions. Errors from native stream framing retain their known
absolute source offsets. Recovery treats an edit outside the source record shape
as blocking, including edits aimed at a nonexistent record.

## Pinned columns, frozen header band, semantic tinting, and Focus Mode

- **Pinned columns (`0..=8`):** Stored as non-dirty `ColumnView` metadata keyed
  by physical source column. `ColumnView::refresh()` orders pinned columns first
  in `visible`, auto-unpins any column that is hidden, and remaps pins across
  structural column arrangements (**Move Selected Columns** and **Delete Selected
  Columns**) identically to visibility and order. The grid enforces a 64-column
  frame paint budget (`P` pinned + at most `64 - P` scrolling columns) and
  centers wide horizontal jumps across scrolling columns only.
- **Frozen header band (`0..=16`):** Tied directly to `OpenOptions.header_offset_rows`
  plus the optional column header row (`header_offset_rows + has_header <= 16`).
  Preamble rows (`0..header_offset_rows`) are parsed at open time, rendered in a
  horizontally synchronized frozen band above the `DataTable`, and excluded from
  sort, filter, duplicate detection, search, replace, and data-row edits (no
  unbounded arbitrary data-row freezing). Editing a preamble cell increments
  `header_revision`, participates in Undo/Redo and dirty tracking, and persists
  atomically through Save and Export alongside column header renames.
- **Semantic value tinting:** Opt-in persisted View toggle (off by default).
  Classification runs strictly on visible viewport cells, is bounded to at most
  64 raw bytes per cell, reuses `quarry_core::classify_date_time`, and caches
  results by `(row, column, generation)`. Tinting modifies foreground text color
  only (using non-amber WCAG AA tokens verified `>= 4.5:1` on `canvas`, `zebra`,
  and `selection` across Light, Dark, and Omarchy), never altering cell alignment
  or layout. Accessible cell labels distinguish absent/ragged fields, empty
  strings, and literal `NULL` strings.
- **Focus Mode:** Window-local toggle (**View → Focus Mode**, checked menu item,
  `Cmd+Shift+Enter` / `Ctrl+Shift+Enter` / `F11`) that hides non-grid chrome
  (including Find/Query bars and the Cell Inspector drawer on entry) and compacts
  the column header row to `26 px`, devoting `>= 95%` of drawable content height
  to data rows even at the minimum `860 × 540` window size when
  `header_offset_rows == 0` (explicit user-invoked overlays such as the Command
  Palette and critical operation-error banners remain outside steady-state Focus
  Mode chrome), while providing a zero-layout-height keyboard-focusable **Exit
  Focus** control.
