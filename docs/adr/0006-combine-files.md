# ADR 0006: Validate matching files before streaming a new combined file

## Status

Accepted for the implementation of [issue #54](https://github.com/danchamorro/quarry/issues/54).
Amended for Combine Files v2 ([issue #270](https://github.com/danchamorro/quarry/issues/270)):
bounded folder/glob expansion, opt-in header-aligned union schema mode, and an
optional source-file provenance column.

## Context

Users need to combine any selected set of equally shaped files into one file.
They define file order and expect all rows to survive. Compatibility errors
can occur near the end of an input much larger than RAM. The open document may
also contain unsaved edits that should not be implicitly included or lost.

## Decision

Use a standalone Combine Files dialog and an engine pipeline with an explicit
check followed by an explicit new-file write. The check scans every record,
compares the delimiter, exact decoded header names/order and record widths,
and records counts, exact output size and source stamps. Header mode applies
to every input and is selected explicitly. Reject empty files, repeated paths,
ragged widths and malformed records. Header-only inputs are valid.

The writer opens one file at a time and retains a fixed read buffer and one
record, bounded by the existing 64 MiB record limit. It copies raw records,
keeps the first header once, removes later encoding BOMs and terminates a final
record lacking LF. A list of input identities grows with file count, not row
count. Recheck all input identities at publication through the existing atomic
output target. Capacity checks and unpublished-output cleanup use the same
storage and RAII machinery as other writers.

The active document is not an implicit input. Only selected saved files are
read. Open the completed result explicitly through the existing unsaved-work
guard. No cross-file Undo history is introduced; normal editing history begins
when the result is opened.

## Alternatives

- Appending to the current document requires ambiguous handling of its
  unsaved values, view order and structural history. It does not match the
  agreed selection-to-new-file workflow.
- Writing during the compatibility check avoids a second read but can spend
  substantial disk space before discovering an incompatible final input and
  cannot present a fully checked summary before the user commits to writing.
- Loading all inputs or records into memory violates the large-file budget.
- Re-serializing every field adds copying and can change valid formatting
  unnecessarily. Matching delimiters permit raw-record copying.

## Consequences

Successful combination reads the input data twice. This buys complete
validation before writing and exact storage estimates. Input mutations after
validation require a recheck. In strict mode, header names are case- and
whitespace-sensitive and raw record bytes are preserved; there is no automatic
mapping, deduplication or width repair. Very large individual records retain
the existing limits. Performance and native validation evidence is recorded
separately from this decision.

## Amendment: Combine Files v2 (issue #270)

Real-world multi-file workflows frequently combine folders of numbered shards
(`part1.csv` … `part12.csv`) whose schemas evolved over time (added, removed,
or reordered columns, or mixed delimiters) and need a provenance column
identifying which input file produced each row.

### Strict default preserved

- **Strict** (`CombineSchemaMode::Strict`) remains the default mode. Without a
  source-file column, strict mode keeps the original byte-preserving raw-record
  copy path and continues to be the only mode that permits headerless files.
- All outputs remain streaming two-pass pipelines bounded by the 64 MiB record
  limit and `MAX_TRANSFORMATION_COLUMNS`, freezing reviewed file order and
  identities before Pass 2 and revalidating every input at atomic publication
  through `ExportTarget::new_combined`.

### Bounded folder/glob expansion

- Folder/glob expansion runs **once** under the chosen root and freezes the
  resulting file list before Pass 2.
- Default traversal is non-recursive (`max_depth = 0`) with opt-in bounded
  recursion (`max_depth <= 16`). Hard caps reject runaway trees
  (`100,000` examined entries and `10,000` matched input files).
- Dotfiles (including `.DS_Store`), AppleDouble metadata files (`._*`),
  symlinked directories (including symlink loops), and non-regular files are
  excluded and reported in the bounded exclusion list.
- Compressed matches (`.gz`, `.zst`, or compressed magic bytes) are excluded
  and explicitly surfaced as `"excluded: compressed"`.
- Symlinked regular files are resolved to canonical paths; duplicate canonical
  paths or duplicate file identities (`(dev, ino)` hardlinks) are rejected.
- An output destination that aliases a matched input or would match the
  expansion under the same root is rejected.
- Matched files are sorted in deterministic natural order (`part2 < part10`)
  over Unicode NFC-normalized names with a raw-byte tie-break, so macOS NFD
  and Linux NFC filesystems produce the same order.

### Opt-in `AlignByHeader` union mode

- `AlignByHeader` requires a header row in every input file (headerless files
  are rejected) and enforces per-file row-width consistency (ragged rows are
  rejected, naming the file and 1-based bad row number).
- Duplicate headers within a single file are rejected.
- Header matching defaults to exact decoded bytes after BOM stripping, with an
  opt-in normalized mode (`HeaderMatchMode::Normalized`: trim leading/trailing
  whitespace + Unicode case-folding) whose header mappings are explicitly
  surfaced in the drift report.
- Output columns use first-seen union order across the selected file order,
  bounded by `MAX_TRANSFORMATION_COLUMNS`. Missing columns for any input file
  are emitted as empty cells.
- Mixed delimiters across inputs are permitted in `AlignByHeader` mode (each
  input uses its detected/requested delimiter; output uses the requested
  delimiter or the first file's delimiter). Because fields are reordered or
  padded, records are re-serialized rather than byte-copied, and Pass 1
  computes the exact encoded output byte size for storage verification.
- A bounded schema-drift report (capped at `200` per-file items with a
  truncation counter) records added/missing/reordered columns, mixed
  delimiters, and normalized header mappings before Pass 2 writes anything.

### Optional `_source_file` provenance column

- Opt-in (`_source_file` by default, user-customizable column name). Adding
  the column enables re-serialization in Pass 2 so every data row includes its
  provenance label.
- Labels default to input basenames; if two inputs share a basename, all
  inputs automatically switch to `/`-separated paths relative to the selected
  folder root or common ancestor directory.
- If the chosen source column name collides with any input header (under the
  active header-matching mode), validation rejects it explicitly and directs
  the user to rename or disable the column.
