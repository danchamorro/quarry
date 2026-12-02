# Quarry User Guide

This guide explains how to open, inspect, edit, filter, reshape, sort, slice, bookmark, and save
delimited files in the Quarry desktop app on **macOS** and **Linux / Omarchy**.

This guide follows `main`. For a downloaded build, use the matching release tag in GitHub’s branch selector.

## Contents

- [Getting started](#getting-started)
- [Use the CLI](#use-the-cli)
- [Version and feedback](#version-and-feedback)
- [How to](#how-to)
  - [Choose a theme](#choose-a-theme)
  - [Wrap long cells (Adaptive Word Wrap)](#wrap-long-cells-adaptive-word-wrap)
  - [Work with tabs and multiple windows](#work-with-tabs-and-multiple-windows)
  - [Pause indexing and read the Live Resource HUD](#pause-indexing-and-read-the-live-resource-hud)
  - [Open a section of a huge file](#open-a-section-of-a-huge-file)
  - [Bookmark rows for quick navigation](#bookmark-rows-for-quick-navigation)
  - [Watch a growing file with Live Watch Mode](#watch-a-growing-file-with-live-watch-mode)
  - [Open compressed files](#open-compressed-files)
  - [Combine files](#combine-files)
  - [Join files](#join-files)
  - [Navigate the grid](#navigate-the-grid)
  - [Keyboard navigation, Vim motions, and the Command Palette](#keyboard-navigation-vim-motions-command-palette-and-column-jump)
  - [Cell Inspector and hover previews](#cell-inspector-and-hover-previews)
  - [Use grid context menus](#use-grid-context-menus)
  - [Inspect whitespace](#inspect-whitespace)
  - [Select and copy data](#select-and-copy-data)
  - [Add rows and columns](#add-rows-and-columns)
  - [Delete rows](#delete-rows)
  - [Find and remove duplicates](#find-and-remove-duplicates)
  - [Edit cells and headers](#edit-cells-and-headers)
  - [Undo and redo changes](#undo-and-redo-changes)
  - [Find and replace text](#find-and-replace-text)
  - [Filter rows](#filter-rows)
  - [Export filtered rows](#export-filtered-rows)
  - [Select columns](#select-columns)
  - [Clean up columns](#clean-up-columns)
  - [Split columns](#split-columns)
  - [Combine columns](#combine-columns)
  - [Move or delete columns](#move-or-delete-columns)
  - [Sort rows](#sort-rows)
  - [Manage the visible columns](#manage-the-visible-columns)
  - [Temporary storage, index cache, and free space](#temporary-storage-index-cache-and-free-space)
  - [Save, Save As, and discard](#save-save-as-and-discard)
- [Case matching](#case-matching)
  - [Bounded regular expressions](#bounded-regular-expressions)
  - [Filter expressions in the Query Bar and CLI](#filter-expressions-query-bar--cli---where)
- [Mouse and keyboard reference](#mouse-and-keyboard-reference)
- [Troubleshooting](#troubleshooting)
- [Inspecting file issues and creating recovery copies](#inspecting-file-issues-and-creating-recovery-copies)

## Getting started

### 1. Install and open Quarry

Follow [Build from Source](../README.md#build-from-source) in the README, or use
[Download & Install](../README.md#download--install) for a prebuilt release.
For macOS packaging, updates, and rollback, see the [macOS packaging guide](MACOS_PACKAGING.md).
For Linux and Omarchy Wayland/Hyprland builds and theme sync, see the [Linux & Omarchy guide](LINUX_AND_OMARCHY.md).

### 2. Open a file

Quarry supports comma, tab, pipe, and semicolon-delimited files. It also opens
gzip-compressed (`.gz`) files read-only; see
[Open compressed files](#open-compressed-files). Open a file in any of these ways:

- Choose **File → Open…** (Command+O on macOS, Ctrl+O on Linux).
- Double-click a CSV in Finder on macOS after associating its file type with Quarry.
- Pass one or more file paths on the command line (for example, `quarry-gpui data.csv`).

Each file opens in a tab. Selecting multiple files in **Open…** opens all of them.
Opening the same file again focuses its existing tab and preserves its state.

Quarry detects the delimiter and header row automatically. If the result is
wrong, open **Format**, choose the correct delimiter, header, and encoding settings, then
click **Reopen**. You must save or discard unsaved changes before
reopening the file with different settings.

### Character encodings

Quarry supports UTF-8, UTF-16 LE, UTF-16 BE, Windows-1252, and ISO-8859-1
(Latin-1). **Auto** recognizes Unicode byte-order marks (BOMs); without a BOM,
it uses UTF-8. It does not guess legacy encodings.

If accented characters look wrong, choose the encoding in **Format** and
click **Reopen**. For a file that cannot open with Auto, use
**File → Open with Encoding**. UTF-16 without a BOM needs an explicit
little-endian or big-endian choice. The Format panel shows the resolved encoding.

**Save**, **Save As…**, working changes, and filtered exports retain the source
encoding and its BOM policy, including a BOM-only file when a headerless filtered export has no matches. Untouched records retain their original bytes.
If a character cannot be represented in that encoding, the save fails without
replacing the source or publishing a partial copy. Choose **Save As UTF-8…**
to save all current changes in a Unicode copy instead. This option is also
available for an unchanged non-UTF-8 file.

Malformed UTF-16 and undefined Windows-1252 bytes produce errors rather than
replacement characters. Existing invalid UTF-8 bytes remain read-only.
UTF-32 and other legacy encodings are not supported.

The CLI accepts **--encoding** on file commands: **auto**, **utf-8**,
**utf-16le**, **utf-16be**, **windows-1252**, or **iso-8859-1**. For example:

    quarry convert-utf8 legacy.csv --encoding windows-1252 --output unicode.csv

### 3. Understand the grid

- The top menu bar (`Quarry`, `File`, `Edit`, `Data`, `View`, `Window`) holds
  every command and its platform shortcut (the native system menu bar on macOS,
  or an in-window menu bar on Linux).
- The tab strip switches between open documents and includes **Move to Window**
  and **+ Window** controls. An accent dot marks unsaved changes.
- The toolbar provides quick access to the active file or section badge,
  **Format**, **Row** jump + **Go**, **Undo** / **Redo**, **Columns**,
  **Filters**, **Bookmarks**, **Find**, **Sort**, **Duplicates**, **Clean**,
  **Query**, **Inspect**, **Watch**, **Wrap**, **Whitespace**, and save actions.
- The numbered column ruler identifies one-based file columns. View-only hiding
  and reordering preserve those column numbers.
- The row below the ruler contains column headers when the file has a header row.
- The `#` gutter on the left shows one-based data-row numbers (excluding the
  header) and marks bookmarked rows with an accent dot.
- Text cells align left and numeric cells align right using tabular figures (`tnum`).
- Quarry supports **System**, **Light**, **Dark**, **Omarchy**, and local **Custom** TOML themes via **View → Theme**.
- The footer shows row counts, file or section size, column counts, and encoding
  on the left, and the indexing state plus **Live Resource HUD** (memory, free
  disk, and tab counts) on the right.
- Warnings and errors appear in a dismissible strip; ordinary status updates
  stay in the footer.

Quarry displays the first rows before the complete file index is ready. You can
start reading, editing, bookmarking, and filtering immediately. Find actions and
Sort become available after indexing finishes.

### 4. Make a safe first edit

1. Double-click a cell (or select it and press Enter or F2).
2. Change its value and use **Apply edit**.
3. Confirm the unsaved indicator on the tab and in the footer.
4. Choose **File → Save As…** (or click **Save As…**) and select a new filename.

This creates an edited copy and preserves the original file.

## Use the CLI

The Linux archive installs the desktop launcher and a separate `quarry` command. On macOS, build the CLI using the [source instructions](../README.md#build-from-source). Use the path to that binary in place of `quarry` if it is outside your shell’s search path.

For a quick preview or literal search, run:

```sh
quarry open orders.csv --rows 10 --no-wait
quarry search orders.csv --query "pending"
```

On `main`, a header named `total` can be used directly in a numeric filter. Give the export a new filename. The original file stays intact.

```sh
quarry export orders.csv --header first-row --where 'total >= 100' --output large-orders.csv
```

Run `quarry --help` for the commands and flags in your installed version. See [filter expressions](#filter-expressions-query-bar--cli---where) for quoting header names, matching text, and combining rules.

## Version and feedback

Choose **Quarry → About Quarry** to view Quarry's version, build metadata, and
open-source license details. Unpackaged source builds show the Cargo version.

Quarry collects zero telemetry and stays offline by default. On official
packaged builds, Quarry asks once on the second launch whether you want to check
for updates automatically; you can also trigger **Quarry → Check for Updates…**
or configure automatic checks and beta releases anytime in **Quarry → Update
Settings…** (or via the Command Palette). When enabled or triggered manually,
Quarry fetches only signed static feeds from `https://updates.quarrycsv.com/`
(Sparkle 2 with EdDSA + Developer ID verification and unsaved-edit protection on
macOS; Ed25519-verified `latest.json` update notifications on Linux).

To report a bug or request a feature, open an issue on
[GitHub Issues](https://github.com/danchamorro/quarry/issues). Include your
Quarry version/commit, OS and architecture (plus Wayland/Hyprland details on
Linux/Omarchy), reproduction steps, and expected vs. actual results. Use a small
synthetic example and never upload private data.

## How to

### Choose a theme

Open **View → Theme** and choose:

- **System:** follows your macOS or Linux system appearance automatically.
- **Light:** warm paper neutrals with brand amber selection and focus accents.
- **Dark:** WCAG AA slate dark palette with brand amber accents.
- **Omarchy:** live local theme sync on Omarchy Linux (automatically reloads
  when you switch Omarchy themes; falls back to Dark if no Omarchy theme is
  present).
- **Custom Themes…** (also in Command Palette as `Theme: Custom Themes…`): load,
  import, and switch local lowercase `.toml` themes from
  `$XDG_CONFIG_HOME/quarry/themes/` (when `XDG_CONFIG_HOME` is an absolute path)
  or `~/.config/quarry/themes/` on macOS and Linux, or `%APPDATA%\quarry\themes\`
  on Windows. Use **Create Sample Theme** to write `tokyo-night.toml`,
  **Import .toml…** to validate and copy an external file without overwriting
  existing themes, or **Reload** after editing a `.toml` file on disk. Every
  custom theme is checked for valid UTF-8, `<= 64 KiB` size, non-symlink
  containment, and WCAG AA contrast (`>= 4.5:1`) across all text, control, and
  semantic roles: a rejected import keeps your current theme and reports the
  error, while an invalid or low-contrast selected custom theme displays a
  warning and falls back to **Light**.

Example minimal custom theme (save as `my-theme.toml` inside the **Themes folder** shown in the **Custom Themes** dialog):

```toml
name = "My Custom Theme"
appearance = "dark" # optional: "light" or "dark"

[colors]
canvas = "#1a1b26" # required (alias: background)
text = "#c0caf5"   # required (alias: foreground)
accent = "#7aa2f7" # optional; omitted roles are derived with >= 4.5:1 contrast
```

Your choice is saved locally and restored on next launch.

### Wrap long cells (Adaptive Word Wrap)

Toggle view-only 2-line cell wrapping with **View → Word Wrap**, the toolbar
**Wrap** button, or **Option+Z** (macOS) / **Alt+Z** (Linux) while the grid has
focus:

- Wrapped rows expand uniformly to show up to **2 lines** per cell with a
  trailing ellipsis when text overflows, while preserving Quarry's row-based
  scrolling and keeping your top visible row anchored on toggle. Full cell
  values remain intact in Copy and inline cell editing.
- Wrapping is strictly view-only and never marks a document dirty. Per-cell
  (`4 KiB`) and per-frame (`128 KiB`) layout budgets keep navigation responsive
  even on multi-megabyte single-line fields.
- **Adaptive 300 MB auto-disable:** When Word Wrap is enabled globally, files
  (or sections) larger than **300 MB** automatically scale back to single-line
  rows (**Wrap: Auto-off**). Click **Wrap: Auto-off** to override word wrap on
  for that tab, or adjust the threshold (in MB, or `0` to disable auto-scale-back)
  under **File → Temporary Storage…**.

### Work with tabs and multiple windows

Use **File → Open…** (Command+O on macOS, Ctrl+O on Linux), Finder on macOS, or
CLI paths to open files in separate tabs. Click a tab, or use
**Command+Shift+] / Command+Shift+[** on macOS (**Ctrl+Tab / Ctrl+Shift+Tab** on
Linux), to switch tabs. Choose **Window → New Window** (Command+N / Ctrl+N) to
open another window, or **Window → Move Tab to New Window** (or **Move to Window**
in the tab bar) to detach the active tab into its own window.

Each tab keeps its edits, Undo/Redo, bookmarks, selection, visible columns, row
position, search, filters, and background progress. Menus, copying, and save
shortcuts act on the active tab in the focused window.

Click a tab's **×**, choose **File → Close Tab**, or press Command+W / Ctrl+W to
close it. Unsaved changes offer Save, Save As, Keep Editing, or Discard. Active
file operations finish before the tab closes; you can keep editing or cancel the
operation. Quitting reviews every modified document across all windows.
Cancelling any quit prompt retains all tabs and their edits.

Quarry runs in a single process and supports **up to 200 open tabs** across
multiple windows while keeping at most **two simultaneous file-writing
operations** running at once. Clean idle tabs automatically transition to a
dormant state so open file descriptors stay strictly below 128 and RAM stays
bounded; clicking a dormant tab rehydrates it automatically. Save As and export
cannot overwrite a file currently open or being written in another tab.

### Pause indexing and read the Live Resource HUD

When you open a multi-gigabyte file, Quarry shows the first rows immediately and
indexes the rest in the background:

- Choose **Data → Pause / Resume Indexing** (or use the indexing controls in the
  status bar) to pause background indexing without holding background worker
  threads, then resume whenever you are ready.
- While indexing is paused, you can still inspect, bookmark, and edit already
  indexed rows. Find and Filter scans note when they reach the current partial
  index frontier.
- The **Live Resource HUD** in the bottom-right status bar reports live process
  memory (`phys_footprint` on macOS, `VmRSS` on Linux), free disk space on the
  active volume, and open vs. active tab counts without blocking the UI thread.

### Open a section of a huge file

For multi-gigabyte to multi-terabyte files where you only need a slice of the
file right away, choose **File → Open Section…** (Command+Shift+O on macOS,
Ctrl+Shift+O on Linux):

1. Pick the file and enter a **From** offset and **Size** (or **To** offset) in
   `Bytes`, `KiB`, `MiB`, `GiB`, or `TiB`. Quarry computes all offsets in
   checked 64-bit integer arithmetic (verified on a 20 TiB sparse file).
2. Quarry snaps boundaries outward to newline boundaries so ordinary rows are
   aligned cleanly. However, complete logical record boundaries are guaranteed
   only for **`Verified`** sections: if an interior offset lands inside a quoted
   multiline field, `Speculative` alignment can treat an embedded newline as a
   row start. Verify boundaries before relying on boundary rows or exporting
   them via **Save As…**.
3. Inspect the section trust badge in the toolbar:
   - **`Verified`:** Record boundaries from byte 0 to the section start are
     proven (for example, sections starting at byte 0 or verified via a full
     boundary scan). Both **Save** (Guarded Section Splice-Save) and **Save As…**
     (Save Section As New File) are enabled.
   - **`Speculative`:** Opened directly at an interior offset without scanning
     from byte 0. You can browse, filter, bookmark, edit, and **Save As…** (Save
     Section As New File), while in-place splice-save stays blocked until the
     boundary is verified.
4. To upgrade a `Speculative` section to `Verified`, choose **Data → Verify
   Section Boundary**. Verification runs in the background and can be paused or
   cancelled cleanly. If verification shifts the section boundaries while you
   have unsaved edits, saving back to the parent file is blocked; save your
   draft with **Save Section As New**, or reopen the section at the verified
   boundaries.
5. Choosing **Save** on a `Verified` section performs a **Guarded Section
   Splice-Save**, assembling `prefix + edited section + suffix` in private
   staging (using APFS copy-on-write on macOS or Linux `FICLONE` when supported,
   with a bounded streaming fallback) and atomically replacing the source only
   after confirming the source file did not change externally.

### Bookmark rows for quick navigation

Mark rows of interest while inspecting large datasets without modifying the file:

- **Toggle a bookmark:** Press **Command+B** (macOS) or **Ctrl+B** (Linux),
  use **Add Bookmark** or **Remove Bookmark** from the row-number context menu, choose **Edit → Toggle Bookmark**,
  or click **Toggle Row** inside the **Bookmarks** popover.
- **Jump between bookmarks:** Press **Command+] / Command+[** on macOS
  (**Ctrl+] / Ctrl+[** on Linux), use **Edit → Next Bookmark / Previous Bookmark**,
  or click any entry in the toolbar's **Bookmarks** popover (`View → Bookmarks…`).
- **Clear bookmarks:** Choose **Edit → Clear Bookmarks** or click **Clear All**
  in the **Bookmarks** popover.

Bookmarks are session-only (up to **10,000** per document) and never alter saved
file bytes. They stay attached across cell edits, filtering, and tab dormancy,
shift deterministically when you insert or delete rows, and clear cleanly with a
notice (restorable via Undo) when a full-file Sort or Duplicate removal reorders
or removes rows.

### Watch a growing file with Live Watch Mode

Point Quarry at an actively appended CSV or TSV file (such as an ETL export or
log stream) and watch new rows appear without losing your scroll position:

- **Start or stop Live Watch:** Click **Watch** in the toolbar, choose
  **Data → Live Watch**, or press **Command+Shift+L** (macOS) /
  **Ctrl+Shift+L** (Linux). Live Watch is opt-in and available on clean,
  uncompressed whole files once initial indexing finishes (compressed `.csv.gz`
  files and bounded sections cannot enter Live Watch).
- **Read-only while watching:** Editing, Undo/Redo, Save, Save As, and
  structural transforms stay disabled until you stop Live Watch. Stopping Live
  Watch cleanly transitions the tab back to normal editable mode (reconciling
  the final EOF state and refreshing any enabled sidecar cache once).
- **Tail-follow and scroll preservation:** Live Watch starts following the tail
  automatically. Scroll up at any time to inspect earlier rows—tail-follow
  pauses automatically while Quarry keeps reading new rows in the background
  with zero scroll jump. Click **Follow Tail** in the watch banner (or scroll
  back to the bottom) to resume following live output.
- **Incremental filters and provisional tail:** Any active filter evaluates
  only newly appended rows instead of rescanning the file. An unterminated
  trailing line stays provisional (capped at the 64 MiB record limit) until its
  newline arrives, safely carrying partial UTF-8 sequences, odd UTF-16 bytes,
  surrogate pairs, quoted fields, and split `CRLF` endings across writes.
- **Rotation, truncation, and rewrite detection:** Quarry uses native OS
  notifications (`kqueue` on macOS, `inotify` on Linux) and bounded polling on
  network volumes, checking the file size, path identity, and committed tail
  seam (`4 KiB`) on every growth event. Rename rotation drains remaining bytes
  from the old file handle, stops Live Watch, and offers **Open New File**;
  truncation or `copytruncate` / seam overwrites stop Live Watch and offer
  **Reload from Disk**. *(Note: an append-only tail watcher cannot detect a
  silent in-place overwrite strictly earlier than the 4 KiB tail seam that
  keeps total file size unchanged; stop Live Watch and reload if you need
  full-file re-verification.)*

### Open compressed files

Quarry opens gzip-compressed delimited files, such as `sales.csv.gz`, read-only.
Open them like any other file via **File → Open…**, **File → Open with Encoding**,
Finder on macOS, or CLI arguments.

1. Quarry shows the first rows as a preview. When prompted, choose **Decompress Full File** to expand and index the data in private temporary storage, or **Preview Only** to keep just the initial rows.
2. After full decompression, you can navigate the file, find values, filter rows, and export matches. Check free space on the scratch volume if decompression fails.
3. To edit the data, choose **Save As…**. Quarry suggests the name without `.gz`
   (`sales.csv`) and writes an uncompressed copy, which then opens as an
   ordinary, editable document. **Save As UTF-8…** also converts the encoding.

A compressed document never changes. Save, cell and header editing, Replace,
inserting or deleting rows and columns, column tools, sorting, duplicates, Undo,
and Discard Changes are unavailable. Quarry writes only uncompressed files, so
it refuses output names that end in `.gz` or `.tgz`. Join Files and Combine Files
need an uncompressed copy.

If a valid gzip file fails to open because its delimited text is malformed,
the error offers **Inspect File…**. Quarry decompresses the file, without
reading it as rows, into a private temporary copy and reports where the text is
malformed. Quarry removes the copy when you inspect another file, close the
tab, or quit. When the malformed text comes after the first rows, the tab keeps
those rows as a preview, and **Inspect File…** or **File → Inspect File & Recovery…**
inspects the whole file the same way. Reloading the same file would fail again.

The temporary copy needs free space equal to the expanded size. It goes in the
folder chosen in **File → Temporary Storage…**, and Quarry removes it when you
close the tab or quit. Decompression counts toward the two simultaneous file
operations. If you cancel, or the file is damaged or the disk fills, Quarry
removes the copy and keeps only the first rows as a preview; choose
**File → Reload from Disk** to try again. Changing the delimiter, header, or
encoding reuses the finished copy instead of decompressing again.

Quarry checks every gzip member's checksum and length, and rejects truncated,
damaged, or trailing data. It does not open Zstandard (`.zst`), bzip2, XZ, ZIP,
or tar archives (`.tar.gz`, `.tgz`). Decompress those first, or recompress the
file with gzip.

In the CLI, `open`, `inspect`, `viewport`, `search`, `filter`, `export`, and
`convert-utf8` read `.gz` files. `--temp-dir DIRECTORY` chooses the folder for
the temporary copy, and `--max-decompressed-bytes` caps its size (for example
`1GB`). `quarry open FILE.gz --no-wait` reads only the first rows and writes no
temporary file. `quarry inspect FILE.gz` also reports malformed text inside a
valid gzip file. The CLI removes the copy when the command ends, fails, or is
interrupted with Ctrl-C.

    quarry convert-utf8 sales.csv.gz --output sales.csv --max-decompressed-bytes 20GB

### Split a file into parts

Open the document and choose **File → Split File…**. To limit each part to a
fixed number of data rows, enter the count in **Rows per part**.
To choose the boundaries yourself, bookmark the first data row of each new
part, then select **Split at bookmarks**. The first part starts at the beginning of
the data. Quoted fields can span several lines and still count as one row.

Use **Headers** to choose which parts start with the column names. **Every file**
is the default. **First file only** puts them in part 1. **No headers** starts
every part with data. If you froze multiple header rows, the choice applies
to the whole header band. Header rows do not count toward **Rows per part**.
If the document has neither column names nor a frozen preamble, the field
shows **No headers**.

To add a footer, enter one record using the document's delimiter and encoding.
Choose **Check Split** to review the part count and output size, then choose
**Split** to create the numbered files together in a new folder. Quarry reserves
folder names beginning with `.quarry-split-` for temporary work. With a filter
active, the split includes hidden rows as well as visible rows. An existing
folder is preserved. Each split
can produce up to 10,000 files. For a speculative section, choose **Data →
Verify Section Boundary** before splitting so that a part cannot start inside
a multiline record.

### Combine files

Use **File → Combine Files…** (also available with no file open) to put the
rows from two or more matching files into one new file.

1. Choose **Add Files…** and select the files. Add more files if needed.
2. Use **Up**, **Down**, and **Remove** to set the output order.
3. Leave **First row is header** checked when every file has a header.
   For headerless files, uncheck it so every first row remains data. Choose the
   delimiter or leave **Auto** to detect it independently in each input.
4. Choose **Check Files**. Quarry scans all records in the background and
   reports the matching file, column and data-row counts. You can cancel.
5. Choose **Choose Output…**, select a new file name, review output size and
   available space, then choose **Combine**.
6. When complete, choose **Open Combined File** to inspect or edit the result.

All files must have the same encoding, delimiter, and number of columns in every record. Choose an explicit encoding in Combine Files for legacy or BOM-less UTF-16 inputs. Convert mixed encodings to UTF-8 first.
For files with headers, the decoded column names must match exactly in the
same order, including case and spaces. Quarry identifies the input and record
when a mismatch or malformed record is found. Empty files and repeated
selection of the same path are rejected; header-only files are allowed.

With headers enabled, the output contains one header and every data row in the
selected file order, including duplicates. Without headers, every row remains
data. Values, quoting and record endings are preserved; an
unterminated record receives a line ending to keep the next file separate
(CRLF when needed to preserve a trailing carriage return in the last field,
otherwise LF). Encoding BOMs from subsequent inputs are omitted.
The 64 MiB record and 65,536-column limits
apply. A missing field is an incompatible row; an explicitly empty field is
preserved.

Combining reads the selected **saved files on disk**. It leaves every input and
the current document unchanged; unsaved edits in an open document are not
included. Save those edits first if they should be combined. The output must
be a new file: an existing destination is never overwritten. Cancellation or
failure removes unpublished output. Changes to an input after the file check
require checking again.

Opening the result creates a tab and retains every other document's unsaved work.
Combining creates a separate
file, so it is not a change in the current document's Undo history. Once opened,
the result supports the usual editing, Undo/Redo, filtering, Save and Save As.

### Join files

Use **File → Join Files…** to match records from two different files and bring
their columns into a new file. For example, match an orders file's customer ID
to a customers file's ID to add the customer's city to each order.

1. Under **Main input** and **Additional input**, use **Browse File…** for a saved file or choose an open tab to include its current edits. For a saved file, set **First row is header** in the join dialog. An open tab uses its existing header setting. To change it, use **Format** in that tab before starting the join.
2. Choose the **Join mode**. **Inner** keeps matching pairs. **Left** also keeps unmatched Main rows, **Right** also keeps unmatched Additional rows, and **Full Outer** keeps unmatched rows from both inputs.
3. Under **Match rows where**, open the **Main** and **Additional** dropdowns and choose a column from each file. Type to filter the list. If order numbers repeat across stores, match the order numbers first, then use **+ Add matching condition** to match the store IDs as well. All conditions must match (up to 16). Select **Require unique keys on this input** if repeated nonempty keys should stop the join.
4. In **Output columns**, select the fields to write and use the arrows to set their order.
5. Choose **Preview** and review the counts and sample rows. Two Main rows and three Additional rows with the same key produce six matching pairs. Review the acknowledgement if keys multiply the result or the scan discovers extra columns.
6. Choose **Choose Output…**, select a new filename, and click **Create Joined File**. When it finishes, choose **Open Joined File** to inspect the result.

Keys match complete text values. Comparison is case-sensitive by default.
**Ignore ASCII case** ignores English-letter case in keys.
Leading zeros, whitespace, non-ASCII case and Unicode normalization differences
remain significant. Matching never cleans or changes the saved values. A missing
or zero-length key component never matches another row, including another empty
key. In the default mode, **001** and **1** are different keys.

Main-retaining and matching-only results follow Main row order, then Additional
row order for multiple matches. The all-rows mode appends Additional-only rows in
their original order. The Additional-retaining mode follows Additional row order,
then Main row order for multiple matches.

Joining uses all current rows, including hidden columns independently of their
display order. Clear filters and wait for selected inputs to become idle first.
Quarry commits a valid editor draft before analysis; an invalid or oversized
draft must be corrected. While analysis, a retained preview or creation owns selected
documents, Quarry reserves them against editing, saving, reloading and closing.
Other documents remain usable. Resetting or closing the preview releases those
reservations after cleanup.

A full scan can find columns beyond those initially shown, including extra
fields in later ragged rows. New columns are included by default and require
renewed review. Missing fields become empty output cells. Automatic headings
identify unnamed columns and disambiguate conflicting names by source and number;
the output includes the selected fields in the displayed order. Select at least one
output column, with at most 65,536 in the result. The 64 MiB serialized-record
limit also applies to the result and its header; narrow the selection or shorten
headings if needed. Header-only inputs are supported. A completely empty file
needs a usable schema before it can be joined.

The result is UTF-8 without a BOM, uses Main's delimiter and LF record separators,
and correctly quotes embedded delimiters, quotes and line breaks. Original field
values are preserved. A separate result does not enter either input's Undo
history. Once opened, it supports normal editing, Undo/Redo, filtering and saving.
If you have reached the 200-tab limit, the saved result remains available on disk until a tab is closed.

Large joins can need substantial temporary space, especially when duplicate keys
multiply rows. Choose a suitable **File → Temporary Storage…** folder before
starting. Analysis scans all data and may take time; phase names and counters
show progress. An idle preview retains private input data but releases its running
operation slot. Joining participates in Quarry's two-operation limit.

Creation rechecks inputs, destination ownership and available space. It creates a
new file and never overwrites an existing destination, input, another document's
working file or an active writer. Changed inputs require renewed analysis.
Cancellation or failure before publication preserves source files and existing
destinations and removes owned unpublished data where the filesystem permits.
After publication, the completed result is retained. If cleanup fails, the
message identifies the remaining folder; review those files before removing
anything. Close and quit wait visibly for active cleanup and retain unsaved-work
reviews.

### Navigate the grid

- Scroll vertically with the mouse, trackpad, or the right-side scrollbar.
- Scroll horizontally to reach every shown column.
- Enter a one-based data-row number in **Row**, then click **Go** or press
  Enter.
- Click the up and down arrows beside **Go** (**Page Up** and **Page Down**),
  or use the keyboard Page Up and Page Down keys.

The number of visible rows follows the available window height. When a filter
is active, direct row jumping is disabled because the grid is showing matches
rather than a continuous source-row range.

### Use grid context menus

Right-click a column header, a row number in the `#` gutter, or a data cell to
open a menu for that part of the grid. **Shift+F10** opens the same menu from the
keyboard, targeting the selected column first, then the selected row, then the
selected cell.

- **Column header:** **Insert Columns Before…**, **Insert Columns After…**,
  **Rename Column Header…**, **Clean Up Columns…**, **Split Selected Column…**,
  **Combine Selected Columns…**, **Move Selected Columns…**, **Delete Selected
  Columns**, **Find Duplicates…**, and **Sort Rows…**. The clicked column becomes
  the selection anchor for these actions.
- **Row number (`#` gutter):** **Add Bookmark** or **Remove Bookmark**, **Insert
  Rows Above…**, **Insert Rows Below…**, **Copy Row**, and **Delete Selected
  Rows**.
- **Data cell:** **Inspect Cell**, **Filter to This Value**, **Filter Out This Value**, **Copy Cell** (or **Copy Range (R×C)** when right-clicking inside an active rectangular range), **Copy as TSV / CSV / JSON / SQL IN (…) / Markdown**, and **Edit Cell…**. The two filter actions replace the current filter with a single rule on the clicked cell's column.

Actions stay disabled while a conflicting operation or a pending split is in
progress, on empty files that cannot take the action, and on documents that
cannot be edited (compressed files and `Speculative` sections), matching the
equivalent menu and toolbar commands.

### Inspect whitespace

Quarry marks leading and trailing whitespace, repeated spaces, tabs, line breaks,
and special Unicode whitespace as soon as you inspect a cell. Ordinary single
spaces between words stay unmarked in the normal view.

Choose **View → Show All Whitespace** to reveal those single spaces too. The
checkbox applies to every document tab and is remembered when Quarry restarts.
Turn it off to return to the subtle normal view.

Spaces appear as muted dots (·). Tabs, carriage returns, line feeds, and
non-breaking spaces appear as [TAB], [CR], [LF], and [NBSP]; other Unicode
whitespace uses its code point, such as [U+202F]. A small triangle at the cell's
upper-right corner remains visible when the relevant whitespace is clipped.
Hover over the cell for counts describing its full value. A hollow circle means
full-value inspection is still running.

These marks only affect the view. Editing, copying, filtering, and saving use
the actual field values. The toggle does not modify the document or add an
Undo entry. Use [Clean up columns](#clean-up-columns) when you want to change
the data itself. Whitespace inspection follows the visible viewport and does
not scan the entire file.

### Select and copy data

- Click a cell to select it.
- Hold **Shift** with **Arrow keys**, **Home/End**, **PageUp/PageDown**, **Command/Ctrl+Arrows**, or **Shift+Click** another cell to select a rectangular range in display space. The status bar shows the active `R×C cells selected` count, and filtering, sorting, or changing visible columns clears the range cleanly.
- Click a row number in the `#` gutter on the left to select the whole displayed row.
- Press **Command+C** on macOS or **Ctrl+C** on Linux (or choose **Edit → Copy Selection**):
  - On a **selected row** (`#` gutter), **Copy Row** serializes every actual source field in the underlying file-column order as UTF-8 TSV, including columns hidden in the current view.
  - On a **rectangular cell range**, **Copy Range** copies only the selected visible rows (including filtered views) in display order × shown columns in display order as TSV, never including hidden columns.
- Choose **Edit → Copy As** (or right-click a cell/range, or open the Command Palette with **Command+K / Ctrl+K**) to Smart Copy the selected cell or range as:
  - **TSV** or **CSV** (verbatim strings; absent ragged fields become empty).
  - **JSON** (array of objects using displayed column headers, or array-of-arrays when headers are absent, empty, or duplicated; strings stay verbatim so `007` and large IDs are never coerced; absent ragged fields become `null`, empty cells `""`, and literal `NULL` `"NULL"`).
  - **SQL IN (…)** (ANSI SQL string literals with single-column `IN ('a', 'b')` or multi-column row tuples `IN (('a', 'b'), ...)`; absent fields become `NULL`, empty cells `''`, literal `NULL` `'NULL'`. Quarry keeps backslashes literal. Check the destination SQL dialect and string settings when pasting values containing backslashes).
  - **Markdown** (pipe table escaping `\` and `|` and converting line breaks to `<br>`).

Large or unbuffered ranges stream on a background worker with a 64 MiB post-escape limit. Invalid UTF-8 or selections exceeding 64 MiB refuse the copy cleanly without overwriting your existing clipboard.

### Add rows and columns

Choose **Data → Insert Rows…** or **Data → Insert Columns…**.

1. Set the position and number to insert. Positions start at 1; the dialog shows
   the position that adds at the end. Row positions count data rows, excluding
   the header. Column positions follow the numbered **file columns**, including
   hidden columns.
2. For a file with headers, optionally name the first new column. Additional
   names start blank and can be renamed with **Edit → Rename Selected Column Header…**.
3. Choose **Insert**. Larger operations first check temporary storage; choose
   **Continue** once the check passes. Counting progress, written bytes and **Cancel** appear in the footer.
4. Edit new cells as usual. Use **Row → Go** to reach rows added farther down
   the file. Choose **Save** to update the source or **Save As…** for a new file.

Insertion includes pending cell and header edits and leaves the saved source
unchanged until Save. **Undo / Redo** reverses or reapplies the insertion using
the existing one-level structural history; **Discard Changes** restores the last
opened or saved file. Cancelled or failed insertion preserves the current document.

Wait for indexing and conflicting operations to finish, and clear filters first.
Rows are inserted in the current physical order, including a prior sort.
After insertion, the grid shows all columns in file order; view-only hiding and
reordering are reset. Inserting columns preserves late extra fields in ragged
rows and pads short records with empty fields to the currently known width.
New rows use that known width; insertion does not discover the maximum width of
a ragged file.

Headerless files gain blank values without a new header. Header-only files
support both operations. To start from an empty file, use **Format… → Header →
No Header**, add a row (which creates one blank column), then add columns.
An empty file cannot retain columns until it contains a record. The existing
64 MiB record and 65,536-column limits apply.

### Delete rows

1. Click a numbered row gutter to select one data row.
2. Shift-click another row number to select a range.
3. Command-click on macOS, or Ctrl-click on Linux, to add or remove
   separate rows.
4. Choose **Data → Delete Selected Rows**.

The row selection remains active while you scroll. Deletion creates an unsaved
working version. The source changes only when you save. Use **Undo** to restore
the previous working version, or **Discard Changes** to return to the last opened
or saved file.

Filtering clears the row selection. Clear an active filter before selecting or
deleting rows so every selected number identifies a physical data row.

### Edit cells and headers

#### Edit a cell

1. Double-click the cell, or select it and press F2 (or choose **Edit → Edit Selected Cell…**).
2. Enter the new value in the editor. Newlines typed here are kept in the value.
3. Choose **Apply edit** to keep the edit, or **Cancel** to discard it.

The source file is not changed until you choose **File → Save** (Command+S on
macOS, Ctrl+S on Linux).

#### Rename a header

1. Select the column in the numbered column ruler.
2. Choose **Edit → Rename Selected Column Header…**.
3. Enter the new name and confirm (or press Escape to cancel).

Header editing is available only when the file has a real, text-decodable
header row.

### Undo and redo changes

Use the toolbar's **Undo** and **Redo** buttons to reverse and reapply committed
cell values and header names one at a time, including replacements in the current cell.
Repeated changes to the same cell remain separate steps. Keeping an unchanged
value or cancelling an editor does not create a step or clear Redo.

On macOS, press Command+Z to undo and Command+Shift+Z to redo. Linux uses Ctrl+Z
and Ctrl+Shift+Z. While typing in a text field, these shortcuts act on that
field's text. Close the cell editor or header rename dialog before using
document Undo or Redo. The commands
are unavailable while a filter or conflicting operation is active, or after a
source-file conflict.

Whole-file operations retain one adjacent working version. For example, after
editing a cell, sorting, and renaming a header, Undo restores the header, then
undoes the sort, then undoes the earlier cell edit. Redo follows the opposite
order. A new effective edit clears Redo. A second whole-file operation replaces
the older adjacent version, so this is not unlimited structural history.

Each retained document version has a limit of 1,000 combined Undo and Redo
entries and 16 MiB of before-and-after text. The oldest entries are dropped
when either limit would be exceeded. If one edit's before-and-after payload
exceeds 16 MiB, it clears that version's history and cannot be undone. History
limits can leave older unsaved values that block structural Undo. Save to keep
those changes or Discard Changes to restore the source; both reset history.
Individual edits store only the changed values, without copying the CSV.

Successful Save or Save As followed by reopening the saved file, Discard
Changes, and opening or reopening a document reset history. Cancellation or
failure keeps the current history while the current document remains open.

### Find and replace text

Find and Replace use literal text, not regular expressions.

1. Click **Find** in the toolbar, or press **Command+F** on macOS or **Ctrl+F** on Linux.
2. Enter the text in **Find in file…**. Leave **Match case** off to ignore ASCII letter case.
3. Click **Next** to reveal the matching cell. Use **Previous** to move back through earlier matches.
4. Expand **Replace**, enter the replacement, and choose **Replace** for the current cell or **Replace All** for the file.

In the current cell, **Replace** changes every non-overlapping occurrence of the matching text, then continues the search. It remains unavailable until Find has
selected a current match. **Replace All** scans the whole file and creates an
unsaved working version. Replace All changes data cells only and leaves the
header unchanged. Use the footer's **Cancel Search** or **Cancel Change** button
to stop a running operation. Use the close button, or Escape while a Find field
has focus, to return to the single toolbar row.

Find actions become available after indexing finishes. Find is disabled while
a filter is active. If the Find strip was already open, it remains visible but
disabled until you clear the filter.

Use the **Filter…** button in the Find bar (or press `/` while the data grid has
focus outside text inputs) to switch directly to the inline Filter Query Bar,
and use the **Find…** button in the Query Bar to switch back to Find.

### Keyboard navigation, Vim motions, Command Palette, and column jump

#### Native arrow cursor and Tab behavior

With focus in the data grid:

- **Arrow keys (`Up`, `Down`, `Left`, `Right`)** move cell by cell across
  visible (including filtered) rows and shown columns without wrapping at edges
  or entering the row-number gutter.
- **`Home` / `End`** (or **`Command+Left` / `Command+Right`** on macOS,
  **`Ctrl+Left` / `Ctrl+Right`** on Linux) jump to the first or last shown
  column in the current row.
- **`Command+Up` / `Command+Down`** on macOS (**`Ctrl+Up` / `Ctrl+Down`** or
  **`Ctrl+Home` / `Ctrl+End`** on Linux) jump to the first or last visible row.
- **`PageUp` / `PageDown`** step by one viewport page of rows.
- **`Enter` or `F2`** opens the cell editor for the selected cell.
- **`/`** opens and focuses the inline Filter Query Bar when the grid is focused
  outside text fields and IME composition.
- **`Tab`** follows an explicit accessibility contract: outside edit mode, `Tab`
  moves focus out of the grid to the next control; inside the cell editor, `Tab`
  commits the edit and moves one cell right (`Shift+Tab` commits and moves one
  cell left).

#### Opt-in Vim motions

Vim motions are **off by default** and persisted when enabled via **View → Vim
Motions** or the Command Palette (**Toggle Vim Motions**). When enabled (indicated
by the `VIM` badge in the status bar), single-key motions work strictly while
the data grid is focused and never fire inside text inputs, during IME
composition, or with system/VoiceOver modifier chords (`Ctrl+Option`):

- `h`, `j`, `k`, `l`: move left, down, up, right
- `0` / `$`: jump to the first or last shown column in the current row
- `gg` / `G`: jump to the first or last visible row (`g` displays a `g…`
  pending-key badge in the status bar and expires after 800 ms)
- `n` / `N`: jump to the next or previous Find match

#### Command Palette (`Command+K` / `Ctrl+K`) and Go to Row / Column (`Command+L` / `Ctrl+L`)

- Press **`Command+K`** on macOS (**`Ctrl+K`** on Linux) or choose **View →
  Command Palette…** to fuzzy-search and run enabled commands for the active
  window and tab.
- Prefix a Command Palette query with **`#`** (for example `#142` or `#amount`)
  to search and jump directly to a 1-based source column by index or header name.
- Press **`Command+L`** on macOS (**`Ctrl+L`** on Linux) or choose **Edit → Go
  to Row / Column…** to jump directly to a visible row (`42` or `row:42`) or a
  1-based source column (`#142` or a column name).
- Duplicate header names display their 1-based `#index` and occurrence count
  (for example `#2: amount` and `#10: amount`). Jumping to a hidden column
  automatically unhides it and centers it horizontally in the grid.

### Cell Inspector and hover previews

- **Hover-to-Peek:** Hover over any truncated or multi-line cell to view a fast,
  bounded preview tooltip (up to 1 KiB and 8 lines) read strictly from
  already-parsed viewport rows with zero extra file I/O. Short single-line cells
  stay uncluttered.
- **Cell Inspector drawer:** Press **`Command+I`** on macOS (**`Ctrl+I`** on
  Linux), click **Inspect** in the toolbar, choose **View → Cell Inspector**,
  right-click a cell and choose **Inspect Cell**, or run **Toggle Cell
  Inspector** from the Command Palette.
- **Format detection & highlighting:** Automatically highlights **JSON**,
  **Java/Python/Rust stack traces**, and **Markdown** (headings, fenced code
  blocks, inline code, lists, and blockquotes) using bounded per-line byte and
  token budgets so multi-megabyte single-line cells stay responsive.
- **JSON Raw / Pretty view:** Valid JSON cells (up to 4 MiB and 256 nesting
  levels) are pretty-printed in the background while preserving duplicate keys
  and exact numeric lexemes (`1.00`, arbitrary-precision integers, large
  exponents). Invalid JSON keeps the raw text visible and displays the exact
  line, column, and byte offset of the syntax error. Click **Parse JSON** to
  validate and format ambiguous cells or top-level JSON values explicitly.
- **Navigation, actions, & focus:** Use `Up`/`Down`/`PageUp`/`PageDown` to
  scroll lines and `Left`/`Right`/`Home`/`End` (or **`◀`** / **`▶`**) to pan
  horizontally across long lines up to the 4 KiB per-line budget. Press
  **`Command+C`** / **`Ctrl+C`** (or click **Copy Raw** / **Copy Pretty**) to
  copy the active view (up to 64 MiB), **Edit…** to open the inline cell
  editor, and **`Escape`** inside the drawer to close it and return focus to
  the data grid.

### Filter rows

#### Build one or more rules

1. Click **Filters** in the toolbar or choose **View → Filters…**.
2. Open the rule's **Column** picker. Search by name or original one-based
   file-column number, then choose a column. Each result shows its number and
   name, including columns hidden or reordered in the grid.
3. Choose a text rule (**Contains**, **Equals**, **Does not equal**, or **Matches regex**) or a
   numeric rule (**Greater than (>)**, **Greater than or equal (>=)**,
   **Less than (<)**, **Less than or equal (<=)**, or **Between (inclusive)**).
4. Enter the text value or numeric bound. Text values preserve spaces and line
   breaks. **Between** places its lower and upper bounds side by side and
   includes both endpoints.
5. Use **Add rule** for another condition.
6. Set **Match case** for text rules as needed, then click **Apply filters**.

Validation appears inside each rule. An empty **Contains** rule shows
**Enter text to match.** and keeps **Apply filters** disabled until text is
entered. Invalid numeric bounds also keep Apply disabled.

Use **Apply filters** to run the rules or **Clear filter** to return to all rows. The Query Bar displays the equivalent expression.

Filter rules work as follows:

- Every filtered column must match.
- Multiple inclusion rules for the same column are alternatives. This includes
  **Equals**, **Contains**, and all numeric rules. For example, State Equals
  `TX` and State Equals `FL` shows both states.
- Use one **Between** rule for a numeric range. Its lower and upper bounds must
  both match. Two separate same-column numeric rules are alternatives, so
  Greater than `100` plus Less than `1000` does not restrict rows to that range.
- Multiple **Does not equal** rules for the same column all apply. For example,
  State Does not equal `TX` and State Does not equal `FL` excludes both states.
- When inclusion and exclusion rules share a column, the value must match an
  inclusion and must not match any exclusion.
- **Contains** requires a value. **Equals** and **Does not equal** can compare
  against an empty cell.

Text filtering is case-insensitive by default. After applying rules, the toolbar
button changes to **Filters (N)…**, where N is the number of active rules. Open
it to inspect the rules, use **Clear filter** to return to all rows, or use the
footer's **Cancel filter** button while a scan is running.

Filters use your current working cell values, including unsaved edits. Once
a scan completes, you can edit cells in the filtered view. Committing an edit
or using Undo/Redo refreshes the matching rows, so a row can disappear when it
no longer matches. Clear the filter to find and edit rows outside the results.
Column transformations that have already produced a working file can be filtered.
Find/Replace and structural changes require clearing the filter first. Save and
Save As write the whole working file and clear the filter.

#### Numeric values and bounds

Numeric rules use the same exact interpretation as **Number** sorting, without
floating-point rounding. For example, `9007199254740993` is greater than
`9007199254740992`, and `2`, `02`, `2.00`, and `2e0` are equal numbers. Enter
`1000`, rather than `1,000`, for a thousand.

Signed dot decimals and scientific notation are accepted, with exponents from
`-1000000` through `1000000`. Leading and trailing ASCII whitespace is ignored.
Currency symbols, grouping separators, locale decimal commas, NaN, infinity,
and other nonnumeric text are not numbers.

Blank, missing, and invalid data values do not match a numeric rule; they do
not stop the scan. A text alternative on the same column can still match a
present blank or invalid value. Filter bounds must be valid, nonblank numbers,
and **Between** requires its lower bound to be no greater than its upper bound.
Quarry reports invalid bounds and disables **Apply filters** until they are
corrected. Editing a draft does not replace an active filter. **Match case** does
not affect numeric rules. Text **Equals** continues comparing literal text,
so use **Between** with equal bounds to match numerically equivalent values.

### Export filtered rows

After a filter finishes:

1. Open **Filters (N)…** and click **Export Filtered Rows…**.
2. Choose a new destination.
3. Wait for the export to finish, or click **Cancel Export** in the footer.

The export contains the header, when present, plus every matching row. It
writes a new file and does not replace the source. Unsaved cell values and
header renames are included. The document stays unsaved after exporting;
use Save separately if you want those changes in the original file.

### Select columns

Column operations begin from the numbered ruler above the header names:

- Click a number to select one column.
- Shift-click another number to select a visible range.
- Command-click on macOS, or Ctrl-click on Linux, to add or remove
  separate columns.
- Once selected, invoke operations from the **Data** menu (**Sort Rows…**, **Find & Remove Duplicates…**, **Clean Selected Columns…**, **Split Selected Column…**, **Combine Selected Columns…**, **Move Selected Columns…**, **Insert Columns…**, **Delete Selected Columns**) or the matching toolbar buttons (**Sort**, **Duplicates**, **Clean**).

Selected columns are highlighted in the ruler and down the grid.

### Clean up columns

Select one or more numbered file columns, then choose **Data → Clean Selected Columns…** or click **Clean** in the toolbar. Clear any active filters first: cleanup applies
to all data rows in the selected columns.

Choose one operation:

- **Trim leading/trailing whitespace** removes surrounding Unicode whitespace,
  including spaces, tabs, non-breaking spaces and line breaks. Internal spacing
  is unchanged.
- **Collapse repeated spaces** replaces each run of two or more ordinary spaces
  with one space: `Los  Angeles` becomes `Los Angeles`. Tabs, line breaks and
  special spaces are unchanged. Runs at the beginning or end become one space;
  use **Trim leading/trailing whitespace** to remove those edge spaces completely.
- **Uppercase** and **Lowercase** use Unicode case conversion without language
  inference or transliteration.
- **Fill Empty Cells** fills existing zero-length fields with the entered value.
  Fields containing only spaces and missing fields in short rows are unchanged.
  To fill whitespace-only fields too, run **Trim leading/trailing whitespace** first.

**Clean** includes pending cell edits and leaves headers, other columns, row
order and each row's field count intact. The footer reports the exact number of
changed cells after completion. The change stays unsaved until Save or Save As;
the current structural Undo/Redo and Discard behavior applies. No changed cells,
cancellation, or failure preserves the prior document and history.

Text cleanup fails explicitly on invalid UTF-8 in selected values. Fill keeps
nonempty values as-is. Output limits and storage review remain enforced, including
for case conversions and fill values that increase the output size.

### Split columns

Use Split to replace one column with multiple columns based on an exact literal
separator.

1. Select exactly one numbered column.
2. Choose **Data → Split Selected Column…**.
3. Enter a non-empty **Separator**, such as `@`, `,`, or `|`.
4. Click **Split**.

Quarry first scans the data to determine the required output width, then
returns the result to the ordinary editable grid. The result is unsaved until
you use **Save** or **Save As…**.

### Combine columns

Use Combine to replace two or more columns with one column.

1. Select at least two numbered columns.
2. Choose **Data → Combine Selected Columns…**.
3. Enter an optional literal **Separator**, such as a space, comma, or hyphen.
4. Click **Combine**.

Values are combined in current document order. A blank separator places the
values directly next to each other. The completed result is an unsaved change.

### Move or delete columns

#### Move columns

1. Select one or more numbered columns.
2. Choose **Data → Move Selected Columns…**.
3. Enter the one-based **Destination position** where the selected block should
   begin.
4. Click **Move**.

#### Delete columns

1. Select one or more numbered columns.
2. Choose **Data → Delete Selected Columns**.

At least one column must remain. Deletion changes the working version until you save.
**Undo** first reverses later cell or header edits,
then restores the previous layout. **Discard Changes** restores the source
layout and removes every unsaved change.

For view-only reordering or hiding, use the **Columns** popover instead.

### Find and remove duplicates

Compare either selected columns or **whole rows**:

1. Optionally select the numbered columns that define a duplicate (use Command-click on macOS / Ctrl-click on Linux to add columns, or Shift-click for a range).
2. Choose **Data → Find & Remove Duplicates…** or click **Duplicates** in the toolbar.
3. Choose whether to compare the selected columns or whole rows, set **Match case** if uppercase and lowercase must match separately, then click **Find duplicates**.
4. Review the extra-row count and the number of unique rows. The first occurrence of each matching group will be kept.
5. Click **Remove Duplicates** to apply the result, or **Cancel** to keep the document unchanged.

Every selected column must match. Values are compared as decoded text bytes,
so quoted and unquoted forms of the same value match. Blank and missing fields
match each other. Spaces are significant and numeric-looking values remain
text, so `1`, `1.0`, and `␠1` differ. Here, `␠` represents one leading space.
Matching ignores ASCII letter case by default; non-ASCII bytes always compare
exactly.

Removal keeps the first occurrence in the current row order, including any
previous Sort, Reverse, or Shuffle. Retained rows keep all their cells and their
relative order. The header stays fixed. Current unsaved cell and header values
are included; duplicates do not require saving first. Clear any active filter
before starting.

Finding duplicates uses temporary disk files and prepares the result before
showing the count. Memory stays bounded as the file grows. Use **Cancel Change**
in the footer during the search. The review blocks editing until you remove or
cancel, so its count cannot become stale. Cancel, no duplicates, and failure
leave the document unchanged and clean up unpublished temporary files.

The applied result is an unsaved working version. **Undo** restores the previous
version and its edits; **Redo** reapplies removal. **Save**, **Save As…**, and
**Discard Changes** follow the usual document workflow. The source file is
unchanged until **Save**.

### Sort rows

Sort whole rows by one column or by several columns in priority order. For
example, sort by **Account** first, then **Date** newest first, then **Amount**
largest first. Each additional level breaks ties from the levels above it.

Text, Number, Natural, Date / time, Character count, and Word count compare column values.
Shuffle and Reverse reorder all data rows and ignore the selected column; they
are used alone.

1. Optionally select a numbered column to prefill the first sort level, then choose **Data → Sort Rows…** or click **Sort** in the toolbar.
2. Choose a type from **Sort as**:
   - **Text** (the default): alphabetical text order, such as `1, 10, 2`.
   - **Number**: exact numeric order, such as `1, 2, 10`.
   - **Natural**: human-friendly alphanumeric order, such as `item2, item10`.
   - **Date / Time**: chronological order using an explicit format, then select
     the matching format.
   - **Reverse Rows**: put the last data row first and the first data row last
     (single-level whole-row mode without a direction).
   - **Shuffle Rows**: randomly reorder all data rows. Each use generates a
     fresh shuffle; equal-looking or duplicate rows remain separate records
     (single-level whole-row mode without a direction).
   - *(CLI only — `quarry-cli`)* **Character count** (Unicode scalar values) and
     **Word count** (nonempty Unicode whitespace-separated groups) are also
     supported via `quarry sort-save-as`.
3. Use **Ascending** / **Descending** for Text, Number, and Natural levels.
   Date / Time offers oldest or newest for dates and earliest or latest for timestamps.
   Reverse Rows and Shuffle Rows operate on the
   current whole-row order and ignore the selected column and direction.
4. For Text levels, leave **Match case** off to ignore ASCII letter case, or
   turn it on for exact case ordering. In the desktop dialog, **Match case**
   applies across all Text levels in the plan.
5. Click **Add sort level** for each tie-breaker. Choose its column, comparison
   type, direction, and date format. Up to 16 distinct columns can be used; a
   duplicate column must be changed or removed before sorting.
6. Review the temporary-disk allowance, then click **Sort**.

Column choices show their file number and name. Review the selected levels and available scratch space before starting. **Cancel** closes the dialog.

Once sorting starts, the status bar moves through **Preparing to sort**,
**Sorting rows**, and **Merging sorted rows**. While reading rows to sort, the
label shows the percentage of the input file read. Quarry reuses the completed
index's row count instead of scanning the file again just to count rows. It
also builds the new row-location index while writing the sorted file, then
checks that the index still belongs to that file before using it. This lets
the sorted grid become ready without a separate indexing pass. If the filesystem
cannot provide the identity checks needed for reuse, Quarry falls back to indexing.
You can cancel during preparation as well as sorting and merging.

Character count and Word count require valid UTF-8 in the selected column.
Invalid text stops the operation with the data row and column identified.
Empty and missing cells count as zero; whitespace-only cells have zero words
but still have characters. Equal counts keep their current row order.

Number compares signed integers and dot decimals exactly, including values too
large for floating-point arithmetic. Scientific notation such as `1.25e3` is
accepted with exponents from -1,000,000 to 1,000,000. Surrounding ASCII whitespace
is ignored when comparing; original cell text is preserved. Empty, whitespace-only,
and missing values sort first ascending and last descending. Other text,
currency symbols, grouping commas, NaN, and infinity stop the sort with an error
identifying the data row and column, leaving the current document unchanged.

Every mode keeps the header fixed and includes unsaved cell values. Rows that
compare equal at every level keep their original order, including equivalent
numbers such as 2, 02, and 2.00. Missing fields sort as empty cells.
Each level keeps the same blank and invalid-value rules described above. An
invalid value at any level stops the whole operation without changing the file. Large sorts can take time
and require substantial temporary disk space. During the merge phase,
**Merging sorted rows…** is a phase indicator rather than an exact completion
percentage.

The sorted grid is an unsaved working version. You can continue editing it,
undo the entire multi-level sort in one step, save it, or discard it.

#### Date and time formats

Choose **Date / time** in **Sort as**, then choose **Date / time format**:

| Format | Example | Interpretation |
|---|---|---|
| YYYY-MM-DD | `2026-03-04` | March 4, 2026 |
| M/D/YYYY | `3/4/2026` or `03/04/2026` | March 4, 2026 |
| D/M/YYYY | `3/4/2026` or `03/04/2026` | April 3, 2026 |
| YYYY-MM-DD HH:MM:SS (no timezone) | `2026-03-04 09:30:00` | Compare clock values without applying a timezone; uppercase `T` may replace the space |
| RFC 3339 (with timezone) | `2026-03-04T09:30:00+02:00` | Compare UTC instants; uppercase `Z` means UTC |

Dates require four-digit Gregorian years **0001–9999**. Slash-separated dates accept
one or two digits for month and day, even when padding varies within a column.
Hyphen-separated dates require two-digit months and days. Timestamps require
two-digit hours, minutes, and seconds. They may
include **1–9 fractional-second digits**, such as `.125` or `.000000001`.
RFC 3339 uses uppercase `T` and `Z`, or a signed `HH:MM` offset within 23:59.
Leap seconds, unknown offset `-00:00`, timezone names, and mixed date formats
are unsupported. Quarry never guesses date order or uses the machine timezone.

Choose **Oldest Date First** or **Newest Date First** for dates, and **Earliest First**
or **Latest First** for timestamps. Blank, missing, or ASCII-whitespace-only cells
come first in oldest or earliest order and last in newest or latest order. Surrounding ASCII
whitespace is ignored when comparing; original cell spelling is preserved. Equal
dates or UTC instants keep their relative order in either direction. Unsaved
cell edits are included.

A nonblank value that does not match the selected format stops the sort and
identifies its one-based data row and column. The current document and source
are preserved. Choose the matching format or correct the value and retry.

For reproducible CLI validation, use `sort-save-as --mode date --date-format`
with `ymd`, `mdy`, `dmy`, `datetime`, or `rfc3339`; the format is required. For
example:

```bash
quarry sort-save-as input.csv dates.csv --column 2 --order asc \
  --mode date --date-format mdy --header first-row
```

### Manage the visible columns

Click **Columns…** to change the view without changing the CSV structure:

- Use **Search columns** to find a known column by name or original number.
- As soon as you open a file, indexing counts columns across all rows in the
  background. The footer shows how many columns have been found so far. Wider
  rows add columns to the grid automatically, even with a filter active. Your
  position, edits, column order, and hidden columns are preserved. A completed
  index confirms the full count. The grid automatically adds columns through
  column 65,536 to bound memory use on extremely wide files.
- Uncheck a column to hide it, or check it to show it.
- Click **Pin** next to any shown column (or right-click a column header → **Pin Column Left**, or use **View → Pin Selected Column Left**) to pin up to **8** columns to the left edge while scrolling wide tables. Hiding a pinned column automatically unpins it, and **Move Selected Columns** / **Delete Selected Columns** remap surviving pins automatically. Click **Unpin All** (or **View → Unpin All Columns**) to clear all pins.
- Use the up and down arrows next to a column to change its displayed position.
- Click **Reset** to restore the default visibility, order, and pins.
- Click **Done** or **Close**, or press **Esc**, to close the window.

The popover keeps each column’s original file number visible as you change the display order.

These choices do not create an unsaved file change, and they do not alter the
order written by **Save**. To keep a reordered layout in a new CSV, choose
**Save As…**; reordering alone enables it without needing a cell or header edit.
The saved copy uses the current column order and includes every column, even
hidden columns. Original file-column numbers stay attached to their columns
after a view reorder. Split, Combine, Move Selected
Columns, and Delete Selected Columns create a newly numbered working document.

Click **Auto-fit columns** at the bottom of the **Columns…** window to fit every
shown column to its header and the cell values already loaded into the grid.
Auto-fit works with any number of shown columns.

For a long value, widen the column, turn on **View → Word Wrap**, or open the **Cell Inspector**. Copying a cell uses its underlying value.

### Freeze header preamble rows

When a CSV begins with report metadata or title rows above the column headers, open the **Format** popover in the toolbar and choose **Header offset** (`0` to `15` preamble rows with a header row, or up to `16` with **No header**), then click **Reopen**:

- Preamble rows stay frozen in a synchronized band (`H1`, `H2`, …) above the column header while you scroll horizontally or vertically.
- Frozen header rows are excluded from **Sort Rows**, **Filters**, **Find & Remove Duplicates**, **Find / Replace**, and data-row operations.
- Double-click any cell in the frozen preamble band to edit it. Edits count as header edits, support **Undo / Redo**, mark the tab unsaved, and persist on **Save** and **Save As…**.

### Semantic value tinting and Focus Mode

- **Semantic Value Tinting:** Off by default. Enable it via **View → Semantic Value Tinting**, the toolbar **Tint** button, or the Command Palette (persisted across launches). Numbers, booleans, ISO/date/time timestamps, and literal `NULL` strings receive subtle, high-contrast foreground colors without shifting column alignment. Screen-reader labels distinguish absent cells, empty cells, and literal `NULL` values.
- **Focus Mode:** Press `Command+Shift+Enter` (macOS), `Ctrl+Shift+Enter` (Linux), or `F11` — or choose **View → Focus Mode** or the toolbar **Focus** button — to hide the menu bar, tab bar, toolbar, banners, and status bar so `>= 95%` of the window height is devoted to grid data. Press the shortcut again, click the floating **Exit Focus** button in the top-right corner, or uncheck **View → Focus Mode** to exit.

### Temporary storage, index cache, and free space

Choose **File → Temporary Storage…** to select a persisted scratch folder on a
drive with enough free space, or to clear Quarry's local persistent sidecar
index cache. Click **Choose Folder…** to select a writable directory. **Reset to Default** restores the platform default.

Quarry also maintains an optional local **persistent sidecar index cache** under
owner-only permissions (`0700`/`0600`) to reopen large unchanged files in
milliseconds. The cache stores only structural row/byte offsets, file identity,
and content hashes—never filenames, headers, or cell values—and can be cleared
in one click from **File → Temporary Storage…**.

Temporary data must stay private. If Quarry reports that the folder cannot
keep temporary data private, choose another folder or use **Reset to Default**.

New working versions, sort runs, and duplicate-search runs use the chosen
folder. Changing the folder does not move or delete the current working version
or its Undo/Redo files. Keep their original drive connected. Quarry removes
versions when they become obsolete, and cleans up remaining private working
files on Save, Save As, Discard, document replacement, or normal shutdown.

Large rewrites may need space for both new output and temporary runs. Existing working copies and their Undo versions can still occupy space on the original volume. If the storage check fails, reconnect the drive, free space, or choose another scratch folder and retry. Available space can change while a job runs.

**Save**, **Save As**, and filtered export stage their output beside the
destination, even when a different working folder is selected. This keeps
publication atomic. To use another destination volume, cancel and choose a
new **Save As** or export path. The original file and required Undo versions
remain available if a capacity check or a later write fails. Cancelled or failed
operations remove unpublished output; they never publish a partial file.

The CLI supports `--temp-dir DIRECTORY` for `sort-save-as` and `duplicates`.
This places scratch runs in the selected existing folder; count-only duplicates
also puts its private candidate there. Explicit output stays on its destination
volume. CLI edit, transformation, Save As, and export commands also check the
destination folder's capacity. The developer fixture generator is excluded.

### Save, Save As, and discard

Use the **File** menu (or the **Save** / **Save As…** buttons on the right of
the toolbar) to manage saving and discarding edits. An accent dot on the
document's tab and the unsaved indicator in the footer identify unsaved work.

On macOS and Linux, newly created CSV copies, exports, and recovery files are
readable and writable only by your account (`0600`). Saving over an existing
file preserves that file's permissions. Unfinished output stays private until it
is published.

**Reload from Disk** rereads the current path with the applied format.
**Reopen** in the Format menu applies a confirmed delimiter or
header or encoding change instead.

- **Save** safely replaces the current file after the complete write succeeds.
- **Save As…** writes to a new unused path, preserves the previous source, and
  opens the saved copy after success. It applies the column order set in
  **Columns…**, includes hidden columns and all rows (even when a filter is
  active), and includes any cell, header, or structural edits. Reordering
  columns alone is enough to enable it. Use **Export Filtered Rows…** to save
  only matching rows instead.
- **Save As UTF-8…** creates a Unicode copy of a non-UTF-8 file, including current changes, without changing the source.
- **Discard Changes** restores the last opened or saved file and removes all
  unsaved cell, header, Replace All, Split, Combine, Move Selected Columns,
  Delete Selected Columns, Delete Selected Rows, duplicate removal, and Sort changes.
- **Undo** and **Redo** reverse individual committed edits and move between
  adjacent whole-file working versions. See [Undo and redo changes](#undo-and-redo-changes)
  for history limits and reset behavior.

If you close a modified file, Quarry offers **Keep Editing**, **Save and
Close**, **Save As and Close…**, and **Discard Changes and Close**.

Quarry refuses to overwrite an existing Save As destination. It also detects
when the source changes outside Quarry and asks you to discard changes and
reopen it instead of overwriting the external update.

## Case matching

Find and Replace, text filters, Text sorting, and Find Duplicates each have an
independent **Match case** setting:

- Off, the default in the desktop app: literal Find/Replace, literal text
  filters, Text sorting, and Find Duplicates treat ASCII uppercase and lowercase
  letters as equivalent (**ASCII case folding**).
- On: ASCII letter case is compared exactly.

In the CLI, `quarry search`, `quarry filter`, and `quarry export` are
case-sensitive by default and accept `--ignore-case` to enable case-insensitive
matching.

<a id="bounded-regular-expressions-cli--core"></a>

### Bounded regular expressions

Choose **Matches regex** in the desktop Filters popover or use `=~` in the Query Bar. Desktop Find and Replace use literal text. Bounded regular
expressions are available in the CLI via `quarry search --regex --query PATTERN`,
`quarry filter --operator regex --value PATTERN`, and
`quarry export --operator regex --value PATTERN` (combinable with `--and` and
`--ignore-case`):

- **Per-field evaluation:** Patterns match against unquoted, decoded field
  values (after any unsaved cell overlays in core). Anchors `^` and `$` match
  the start and end of each field (not embedded line breaks inside a multiline
  quoted cell, unless you opt in with inline `(?m)`).
- **Unicode mode & case folding:** Regex patterns run with Unicode mode enabled
  (supporting classes such as `\p{L}` and `\d`). When case-insensitive matching
  is enabled (`--ignore-case`), **regex matching uses Unicode simple case
  folding** (for example, `café` matches `CAFÉ`), whereas literal matching
  continues to use **ASCII case folding**.
- **Encodings:** UTF-16 LE, UTF-16 BE, Windows-1252, and ISO-8859-1 (Latin-1)
  records are decoded to UTF-8 bytes before matching. UTF-8 files are matched
  directly on raw field bytes without lossy UTF-8 replacement.
- **Safety bounds:** To guarantee linear-time matching and prevent pathological
  patterns from exhausting memory or stack depth, patterns are validated before
  scanning with explicit limits: 4,096-byte maximum pattern length, 2 MiB
  compiled program limit, 2 MiB DFA cache limit, syntax nesting limit of 64,
  and at most 16 regex predicates per compound filter query. Empty, malformed,
  or oversized patterns fail immediately with a clear error.

### Filter expressions (Query Bar & CLI `--where`)

In the desktop app, open the inline **Query Bar** with the toolbar **Query** button, **View → Query Bar**, or `Command+Shift+F` (macOS) / `Ctrl+Shift+F` (Linux). In the CLI, `quarry filter` and `quarry export` accept `--where EXPR` (mutually exclusive with `--column`/`--operator`/`--value`/`--and`) to express any representable filter query in one readable string:

```sh
quarry export orders.csv --output filtered.csv \
  --where 'state == "TX" OR state == "FL" AND [order total] BETWEEN 10 AND 100 AND code =~ /^ERR-\d+$/'
```

- **Desktop Query Bar & two-way rule sync:** Expressions applied in the Query Bar stay in sync with the **Filters** popover rule builder (which also supports **Matches regex**) and with right-click **Filter to This Value** / **Filter Out This Value**. Press `Enter` (or click **Apply**) to run a filter, or toggle **Live** for debounced as-you-type filtering (enabled by default for files up to 10 MiB and defaulting to Enter-to-apply above 10 MiB). Invalid or unrepresentable syntax shows an inline diagnostic with the byte position without disturbing the active filter, and submitting a new query supersedes any in-flight scan cleanly without rendering stale rows. Press `Escape` to close the Query Bar and return focus to the grid.

- **Exact grammar:** Expressions represent a conjunction (`AND`) of per-column
  groups, where `OR` combines alternative inclusion rules on the **same column**
  and `!=` excludes exact text values on that column. Cross-column `OR`,
  parentheses, `NOT`, `!=` inside `OR`, and unrepresentable same-column `AND`
  (such as `amount > 1 AND amount < 5`) are rejected explicitly with a byte
  position and reason. Inclusive range pairs (`amount >= 10 AND amount <= 100`)
  fold automatically into `amount BETWEEN 10 AND 100`.
- **Column references:** Use bare header names (`state`), bracketed names for
  headers containing spaces, punctuation, or keywords (`[order total]`, `[and]`,
  escape a literal `]` as `]]`), or 1-based `#N` column indices (`#1`, `#142`).
  Duplicate/ambiguous header names are rejected explicitly (never "first match
  wins") with the matching `#N` indices.
- **Exact text vs. numeric comparisons:** Text operators (`==`, `!=`,
  `CONTAINS`, and `=~` / `regex`) require double-quoted strings (`"..."`,
  supporting `\"`, `\\`, `\n`, `\r`, `\t`, and `\xHH`; `=~` also accepts
  `/pattern/` literals). Numeric operators (`>`, `>=`, `<`, `<=`, and
  `BETWEEN lower AND upper`) require unquoted numbers (`100`, `-12.5`, `1e3`)
  and never coerce quoted strings. Pass `--ignore-case` to enable
  case-insensitive matching (ASCII case folding for literal text operators,
  Unicode simple case folding for `=~`).

The duplicate dialog starts with **Match case** off each time. Search inside the
**Columns** popover is always case-insensitive. Split matches its separator
exactly, while Combine inserts its separator literally. Neither has a case
setting.

## Mouse and keyboard reference

| Action | macOS | Linux / Omarchy |
|---|---|---|
| New window | `Command+N` | `Ctrl+N` |
| Open files in tabs | `Command+O` | `Ctrl+O` |
| Open section of a huge file | `Command+Shift+O` | `Ctrl+Shift+O` |
| Switch document tabs | `Command+Shift+]` / `Command+Shift+[` | `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| Close tab / Close window | `Command+W` / `Command+Shift+W` | `Ctrl+W` / `Ctrl+Shift+W` |
| Save / Save As… | `Command+S` / `Command+Shift+S` | `Ctrl+S` / `Ctrl+Shift+S` |
| Reload from Disk | `Command+R` | `Ctrl+R` |
| Quit Quarry | `Command+Q` | `Ctrl+Q` |
| Jump to a data row | Enter in **Row**, or click **Go** | Enter in **Row**, or click **Go** |
| Edit selected cell | Double-click, `F2`, or **Edit → Edit Selected Cell…** | Double-click, `F2`, or **Edit → Edit Selected Cell…** |
| Keep / cancel a cell edit | **Apply edit** / **Cancel** in the editor dialog | **Apply edit** / **Cancel** in the editor dialog |
| Rename selected column header | **Edit → Rename Selected Column Header…** | **Edit → Rename Selected Column Header…** |
| Undo / Redo | `Command+Z` / `Command+Shift+Z` | `Ctrl+Z` / `Ctrl+Shift+Z` |
| Find a command | `Command+K` | `Ctrl+K` |
| Go to row or column | `Command+L` | `Ctrl+L` |
| Open Cell Inspector | `Command+I` | `Ctrl+I` |
| Select a rectangular cell range | `Shift+Arrow` or `Shift+Click` | `Shift+Arrow` or `Shift+Click` |
| Copy selected cell, range, or row | `Command+C` | `Ctrl+C` |
| Find / Find Next / Find Previous | `Command+F` / `Command+G` / `Command+Shift+G` | `Ctrl+F` / `Ctrl+G` / `Ctrl+Shift+G` |
| Toggle Query Bar | `Command+Shift+F` | `Ctrl+Shift+F` |
| Replace… | `Command+Option+F` | `Ctrl+H` |
| Toggle row bookmark | `Command+B` | `Ctrl+B` |
| Next / Previous row bookmark | `Command+]` / `Command+[` | `Ctrl+]` / `Ctrl+[` |
| Open the grid context menu | `Shift+F10` or right-click | `Shift+F10` or right-click |
| Start / stop Live Watch Mode | `Command+Shift+L` | `Ctrl+Shift+L` |
| Toggle adaptive word wrap | `Option+Z` (grid focused) | `Alt+Z` (grid focused) |
| Toggle Focus Mode | `Command+Shift+Enter` or `F11` | `Ctrl+Shift+Enter` or `F11` |
| Move by one page | `Page Up` / `Page Down` | `Page Up` / `Page Down` |
| Select a row or column range | `Shift+Click` row/column numbers | `Shift+Click` row/column numbers |
| Add or remove selected rows/columns | `Command+Click` row/column numbers | `Ctrl+Click` row/column numbers |

### Customize keybindings

You can customize desktop shortcuts in a single local TOML file without leaving Quarry's offline guarantee:

- **macOS / Linux:** `$XDG_CONFIG_HOME/quarry/keymap.toml` (when `XDG_CONFIG_HOME` is an absolute path), otherwise `~/.config/quarry/keymap.toml`.
- **Windows:** `%APPDATA%\quarry\keymap.toml`.

Open **View → Keybindings…** (or run **Keybindings: Customize Keymap…** from the Command Palette) to inspect every customizable action, its TOML key, and its active shortcut:

1. Click **Create Sample Keymap** to generate a commented starter `keymap.toml` (existing files are never overwritten), or click **Copy Path** to open it directly in your editor.
2. Add overrides under `[bindings]`, then click **Reload** (or restart Quarry). Both keyboard shortcuts, native menu key equivalents, and Command Palette shortcut hints update immediately.

```toml
[bindings]
# `primary` resolves to Cmd on macOS and Ctrl on Linux/Windows.
command_palette = "primary-p"
toggle_word_wrap = "alt-w"
toggle_focus_mode = ["primary-shift-enter", "f11"]
# Use "" or [] to unbind an action (for example before reusing its chord).
go_to_row_or_column = ""
```

**Safety & recovery rules:**

- Quarry reads `keymap.toml` with strict non-symlink containment and a `64 KiB` size cap.
- `Quit Quarry` (`Command+Q` / `Ctrl+Q`) and OS-reserved shortcuts (`Command+H`, `Command+M`, `Command+Tab`, `Command+Space`, `Alt+F4`, `Alt+Tab`, `Ctrl+Alt+Delete`, etc.) cannot be reassigned.
- Unmodified printable keys are rejected so typing in the grid and inputs is never hijacked; function keys `F1`–`F12` may be bound without modifiers.
- If `keymap.toml` has a syntax error, unknown action, OS-reserved chord, or two active actions sharing the same chord, Quarry safely falls back to platform defaults and displays an actionable warning banner and dialog diagnostic.

## Troubleshooting

| Problem | What to do |
|---|---|
| The delimiter or header is wrong | Open **Format**, choose the correct delimiter and header, then click **Reopen**. Save or discard changes first. |
| Find or Sort is unavailable | Wait for indexing to finish (or resume paused indexing via **Data → Pause / Resume Indexing**). Sort also needs the temporary-disk estimate. |
| Cell editing is unavailable | Wait for the current operation to finish. Missing and invalidly encoded cells cannot be edited. For legacy files, select the correct encoding in Format. |
| Undo or Redo is unavailable | Commit or cancel the inline editor and wait for conflicting operations to finish. Clear filters before structural Undo/Redo. There may be no retained history in that direction. |
| Filtering is unavailable | Cancel or finish any active search, filter, export, save, or structural change. |
| A column operation is unavailable | Clear the filter, finish the active operation, and check that the required number of columns is selected in the numbered ruler. |
| **Delete Selected Rows** is unavailable | Clear the filter, finish the active operation, and select at least one numbered data row in the `#` gutter, then choose **Data → Delete Selected Rows**. |
| **Find & Remove Duplicates…** is unavailable | Clear the filter and finish the active operation. Accept or cancel an existing duplicate preview before editing. |
| In-place **Save** is disabled on a section | The section is `Speculative`. Choose **Data → Verify Section Boundary** to prove record boundaries for splice-save, or use **Save As…** to write the section to a new file. |
| A filter returns no rows | Check the original column number, value or numeric bounds, **Match case** for text rules, and same-column rule logic. Numeric rules skip blank, missing, and invalid values. |
| A numeric filter bound is rejected | Enter a nonblank dot decimal or scientific number without currency or grouping separators. Between needs two valid bounds in ascending order. |
| Find is disabled | A filter is active. Open **Filters (N)…** and clear it. |
| **Replace** is disabled | Use **Find Next** or **Find Previous** to establish the current matching cell first. |
| Quarry says the source changed | Review unsaved edits before discarding them. Choose **File → Reload from Disk** when you are ready to use the external version. |
| Save As will not use a path | Choose a destination that does not already exist. |
| A storage check fails | Reconnect the drive, choose an existing writable folder in **File → Temporary Storage…**, or free space and retry the operation. For Save/export, choose another destination. |
| A long operation is running | Read its progress or phase in the footer. Use the matching Cancel button there if needed. |
| A long operation appears stuck during sort | Check whether the status says **Merging sorted rows…**. This is a separate merge phase and can take substantial time on very large files. |

Cancelled or failed full-file operations do not publish a partial output file.

## Inspecting file issues and creating recovery copies

Choose **File → Inspect File & Recovery…**. Inspect the current document, including unsaved cell and header edits, or use **Choose File…** to examine a saved file. The **Inspect** button starts the scan.

The report distinguishes record structure, text encoding, uneven row lengths,
and resource limits. Uneven rows are supported and are informational. Valid
quoted multiline values and empty fields are not errors. Each finding shows
known record, data-row, column and physical-line information; source byte offsets
are zero-based and include an encoding signature when present. Locations for
unsaved values do not invent positions in the original file.

**Complete** means the configured inspection reached the end. **Stopped** and
**Cancelled** are partial: the remaining data has not been checked. Inspection
stops if quoting or an incomplete encoded code unit makes subsequent record
boundaries uncertain. Invalid UTF-16 characters with intact two-byte alignment
are reported within their complete records; later records are still inspected. At
most 1,000 detailed findings and 8 KiB of source context per preview are retained.
The total count and coverage remain visible when detailed results are limited.
Inspection uses the existing 64 MiB record limit and 65,536-field structural
operation limit; a limit finding does not mean the data was silently truncated.

Select a finding and use **Jump to Row** when the inspector can locate it in an open document. Use the delimiter, header, and encoding controls to inspect a saved file with a different format. Run **Inspect** again after changing input or settings.

To make a recovery copy, select the eligible records you want to omit. Multiple findings on a single record represent one removal. Choose **Create Recovery Copy…** and a new destination. After validation succeeds, use **Open Recovery Copy** to inspect the result.

The original document and its unsaved changes remain intact. Retained records
keep their values, encoding, signature and line endings under the normal save
rules. Headers and records with uncertain boundaries cannot be omitted. A
recovery copy is not published if retained data still has a blocking problem,
the source changes, validation fails, or you cancel. An existing destination is
never overwritten. Quarry does not guess quote repairs, replace invalid bytes,
or normalize uneven rows automatically.

For terminal use:

```sh
quarry inspect input.csv --encoding utf8 --header first-row --details
quarry inspect input.csv --header first-row --omit-findings 2,5 --output recovered.csv
```

Finding numbers refer to the report produced by that invocation. The second
command explicitly requests a new recovery file and prints the number of unique
records removed. A partial inspection or unresolved blocking issue returns an
error. **--details** includes the bounded source preview.
