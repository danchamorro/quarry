# Quarry User Guide

This guide explains how to open, inspect, edit, filter, query, reshape, sort, slice, split, bookmark, watch, save and convert delimited files in the Quarry desktop app and `quarry` CLI on **macOS** and **Linux / Omarchy**.

This guide covers all user-facing features shipped through **v0.2.0-beta.10** (and `main`). For an earlier downloaded build, use the matching release tag in GitHub’s branch selector.

## Contents

- [Getting started](#getting-started)
  - [1. Install and open Quarry](#1-install-and-open-quarry)
    - [Linux virtual machines on Apple silicon](#linux-virtual-machines-on-apple-silicon)
  - [2. Open a file](#2-open-a-file)
  - [Character encodings](#character-encodings)
  - [Save format settings as a profile](#save-format-settings-as-a-profile)
  - [3. Understand the grid](#3-understand-the-grid)
  - [4. Make a safe first edit](#4-make-a-safe-first-edit)
- [Opening, slicing, and watching files](#opening-slicing-and-watching-files)
  - [Work with tabs and multiple windows](#work-with-tabs-and-multiple-windows)
    - [Use the keyboard in dialogs and results](#use-the-keyboard-in-dialogs-and-results)
  - [Pause indexing and read the Live Resource HUD](#pause-indexing-and-read-the-live-resource-hud)
  - [Open a section of a huge file](#open-a-section-of-a-huge-file)
  - [Watch a growing file with Live Watch Mode](#watch-a-growing-file-with-live-watch-mode)
  - [Open compressed files](#open-compressed-files)
  - [Split a file into parts](#split-a-file-into-parts)
  - [Combine files](#combine-files)
  - [Join files](#join-files)
- [Navigating, inspecting, and copying data](#navigating-inspecting-and-copying-data)
  - [Navigate the grid](#navigate-the-grid)
  - [Keyboard navigation, Vim motions, Command Palette, and Go to Row / Column](#keyboard-navigation-vim-motions-command-palette-and-go-to-row--column)
  - [Bookmark rows for quick navigation](#bookmark-rows-for-quick-navigation)
  - [Cell Inspector (Pretty JSON, stack traces, Markdown) and Hover-to-Peek](#cell-inspector-pretty-json-stack-traces-markdown-and-hover-to-peek)
  - [Use grid context menus](#use-grid-context-menus)
  - [Select cells and Smart Copy (TSV, CSV, JSON, SQL IN, Markdown)](#select-cells-and-smart-copy-tsv-csv-json-sql-in-markdown)
  - [Inspect whitespace](#inspect-whitespace)
- [Searching, filtering, and querying](#searching-filtering-and-querying)
  - [Find and replace text](#find-and-replace-text)
    - [Find and Replace during Live Watch](#find-and-replace-during-live-watch)
  - [Filter rows](#filter-rows)
  - [Filter expressions (Query Bar & CLI `--where`)](#filter-expressions-query-bar--cli---where)
  - [Bounded regular expressions](#bounded-regular-expressions)
  - [Case matching](#case-matching)
  - [Export filtered rows](#export-filtered-rows)
- [Convert CSV to JSON or JSON Lines](#convert-csv-to-json-or-json-lines)
  - [Match an API example](#match-an-api-example)
  - [Choose individual keys or a whole JSON cell](#choose-individual-keys-or-a-whole-json-cell)
  - [Choose rows, keys and values](#choose-rows-keys-and-values)
  - [Keep numbers and IDs intact](#keep-numbers-and-ids-intact)
  - [Check, save and repeat](#check-save-and-repeat)
  - [Convert from the terminal](#convert-from-the-terminal)
  - [Bind keys with dots or equals signs](#bind-keys-with-dots-or-equals-signs)
- [Editing and reshaping data](#editing-and-reshaping-data)
  - [Edit cells and headers](#edit-cells-and-headers)
  - [Undo and redo changes](#undo-and-redo-changes)
  - [Add rows and columns](#add-rows-and-columns)
  - [Delete rows](#delete-rows)
  - [Select columns](#select-columns)
  - [Clean up columns](#clean-up-columns)
  - [Split columns](#split-columns)
  - [Combine columns](#combine-columns)
  - [Move or delete columns](#move-or-delete-columns)
  - [Find and remove duplicates](#find-and-remove-duplicates)
  - [Sort rows](#sort-rows)
- [Viewing, themes, and customization](#viewing-themes-and-customization)
  - [Manage visible and pinned columns](#manage-visible-and-pinned-columns)
  - [Freeze header preamble rows](#freeze-header-preamble-rows)
  - [Wrap long cells (Adaptive Word Wrap)](#wrap-long-cells-adaptive-word-wrap)
  - [Semantic value tinting and Focus Mode](#semantic-value-tinting-and-focus-mode)
  - [Choose a theme (System, Light, Dark, Omarchy, Custom TOML)](#choose-a-theme-system-light-dark-omarchy-custom-toml)
  - [Customize keybindings (`keymap.toml`)](#customize-keybindings-keymaptoml)
- [Saving, storage, recovery, and updates](#saving-storage-recovery-and-updates)
  - [Save, Save As, and discard](#save-save-as-and-discard)
  - [Temporary storage, index cache, and free space](#temporary-storage-index-cache-and-free-space)
  - [Inspecting file issues and creating recovery copies](#inspecting-file-issues-and-creating-recovery-copies)
    - [Reading scan results](#reading-scan-results)
    - [Creating a recovery copy](#creating-a-recovery-copy)
  - [In-app updates (opt-in, zero telemetry)](#in-app-updates-opt-in-zero-telemetry)
  - [Version and feedback](#version-and-feedback)
- [Use the CLI](#use-the-cli)
- [Mouse and keyboard reference](#mouse-and-keyboard-reference)
- [Troubleshooting](#troubleshooting)

---

## Getting started

### 1. Install and open Quarry

Follow [Download & Install](../README.md#download--install) to install via the official macOS Homebrew tap (`brew install --cask danchamorro/quarry/quarry`), a prebuilt macOS `.dmg`, a Debian/Ubuntu `.deb`, or a Linux/Omarchy `.tar.gz` archive, or follow [Build from Source](../README.md#build-from-source) in the README.

- For macOS packaging, updates, and rollback, see the [macOS packaging guide](MACOS_PACKAGING.md).
- For Linux `.deb` packages, Wayland/Hyprland builds, GNOME titlebar controls, and Omarchy theme sync, see the [Linux & Omarchy guide](LINUX_AND_OMARCHY.md).

#### Linux virtual machines on Apple silicon

Open Quarry from the desktop as usual. Some versions of the Mesa Venus graphics driver can hang before the first window appears. On affected guests, builds after beta.11 automatically skip that driver and can use accelerated OpenGL. This leaves the system graphics settings unchanged. See [Linux graphics and startup](LINUX_AND_OMARCHY.md#graphics-in-apple-silicon-virtual-machines) for details.

### 2. Open a file

Quarry detects comma, tab, pipe, and semicolon delimiters, and reads files with any other single ASCII character except quotes and line breaks as the delimiter once you choose it. It also opens gzip (`.gz`) and Zstandard (`.zst`) compressed files read-only; see [Open compressed files](#open-compressed-files). Open a file in any of these ways:

- Choose **File → Open…** (`Command+O` on macOS, `Ctrl+O` on Linux), or click **Open file…** on the welcome screen (which also offers **Open Section…**, **Combine Files…**, and **Join Files…**).
- Drag and drop one or more files onto any Quarry window.
- Double-click a CSV in Finder on macOS after associating its file type with Quarry.
- Pass one or more file paths on the command line (for example, `quarry-gpui data.csv`).

Each file opens in a tab. Selecting multiple files in **Open…** opens all of them. Opening the same file again focuses its existing tab and preserves its state.

Quarry detects the delimiter and header row automatically. If the result is wrong, open **Format** in the toolbar, choose the correct delimiter, header, header offset, and encoding settings, then click **Reopen**. For a delimiter that is not listed, choose **Other…** and type the character, or `\x` and two hex digits for a control character such as `\x01`. You must save or discard unsaved changes (and stop Live Watch if active) before reopening with different settings.

### Character encodings

Quarry supports **UTF-8**, **UTF-16 LE**, **UTF-16 BE**, **Windows-1252**, and **ISO-8859-1** (Latin-1). **Auto** recognizes Unicode byte-order marks (BOMs); without a BOM, it uses UTF-8. Only you can choose another encoding; Quarry never switches by itself.

When the first part of a file is not valid UTF-8, or looks like UTF-16 without a BOM, a bar above the grid says **Suggested from sample** and names the encodings that fit:

1. Click **Preview and reopen…**. **Format** opens and shows part of one real cell as it reads now and as it would read.
2. If the text looks right, check that **Encoding** has the suggested value and click **Reopen**. When Windows-1252 and ISO-8859-1 read the sample the same way, choose one of them first.
3. Click **Dismiss** to hide the bar. The suggestion stays available in **Format**.

The suggestion compares only the bytes read for the first rows, up to 1 MiB. It cannot tell Windows-1252 from similar encodings that Quarry does not read, such as Windows-1250 for Polish or Czech, so check the preview. A UTF-16 file with quoted cells may not open at all with Auto; the error then names the encoding to use. There is no suggestion for damaged UTF-8, for data that fits none of the supported encodings, or for a file section.

If a later part of the file does not fit the encoding you chose, Quarry stops there without replacing any text. The message names the record, and offers **Go back to** your previous choice and **Inspect…** for the exact byte.

If accented characters look wrong without a suggestion, choose the encoding in **Format** and click **Reopen**. For a file that cannot open with Auto, use **File → Open with Encoding** (**UTF-8…**, **UTF-16 LE…**, **UTF-16 BE…**, **Windows-1252…**, or **ISO-8859-1…**). UTF-16 without a BOM needs an explicit little-endian or big-endian choice. The Format popover shows the resolved encoding.

**Save**, **Save As…**, working changes, and filtered exports retain the source encoding and its BOM policy, including a BOM-only file when a headerless filtered export has no matches. Untouched records retain their original bytes. If a character cannot be represented in that encoding, the save fails without replacing the source or publishing a partial copy. Choose **File → Save As UTF-8…** to save all current changes in a Unicode copy instead. This option is also available for an unchanged non-UTF-8 file.

Malformed UTF-16 and undefined Windows-1252 bytes produce errors rather than replacement characters. Existing invalid UTF-8 bytes remain read-only. UTF-32 and other legacy encodings are not supported.

Commands that read one file print the same suggestion as a note on standard error and continue with UTF-8. Scripts need `--encoding` to change how a file is read. The CLI accepts `--encoding` on file commands: `auto`, `utf-8` (`utf8`), `utf-16le` (`utf16le`), `utf-16be` (`utf16be`), `windows-1252` (`windows1252`, `cp1252`), or `iso-8859-1` (`latin1`). For example:

```sh
quarry convert-utf8 legacy.csv --encoding windows-1252 --output unicode.csv
```

### Save format settings as a profile

When files from the same source need the same corrections every time, save them once:

1. Open **Format**, set the delimiter, header, header offset, and encoding, then click **Save as Profile…**.
2. Type a name and click **Save**. Names use up to 64 letters, digits, spaces, hyphens, or underscores. `Automatic` and `Custom settings` are reserved. For a name that is already taken, the button reads **Replace**.
3. For the next file, open **Format**, choose the name under **Profile**, and click **Reopen**.

Choosing a profile only fills in the settings, so you can check or change them before you click **Reopen**. **Custom settings** means that the settings match no saved profile, and **Automatic** sets them all back to **Auto**. **Delete…** removes the selected profile and leaves your open files as they are. Quarry never picks a profile by itself, even when a file has the same name.

Profiles are small text files, one per profile, in `$XDG_CONFIG_HOME/quarry/formats/` or `~/.config/quarry/formats/` on macOS and Linux (`%APPDATA%\quarry\formats\` on Windows). You can write them by hand or copy them to another computer. This is `Bank export.toml`:

```toml
version = 1
delimiter = ";"
header = "first-row"
header_offset = 2
encoding = "windows1252"
```

| Setting | Values |
|---|---|
| `version` | `1`, required |
| `delimiter` | `"auto"`, `"tab"`, or one ASCII character other than a quote or line break |
| `header` | `"auto"`, `"first-row"`, or `"none"` |
| `header_offset` | Preamble rows before the header: `0` to `15` with a header row, otherwise up to `16` |
| `encoding` | `"auto"`, `"utf8"`, `"utf16le"`, `"utf16be"`, `"windows1252"`, or `"latin1"` |

Delimiter, header, and encoding are detected automatically when you leave them out. Quarry does not detect preamble rows: without `header_offset` it assumes there are none. Quarry refuses a profile with an unknown setting or value and names the file and line, so a typing error cannot open a file the wrong way. A profile holds no file paths. It must be a regular file of at most 64 KiB, not a symbolic link.

Quarry reads only `"` as the quote character, with a quote inside a field written twice. A profile that sets `quote` or `escape` to anything else is refused.

In the terminal, `--format-profile` works in every command that reads a delimited file:

```sh
quarry format-profile save "Bank export" --delimiter ';' --header first-row --header-offset 2 --encoding windows1252
quarry open bank-may.csv --format-profile "Bank export"
quarry convert bank-may.csv --format-profile "Bank export" --to ndjson --output -
quarry open bank-old.csv --format-profile "Bank export" --header-offset 0
```

An option on the command line takes priority over the profile, one setting at a time. An explicit `auto` turns that setting of the profile off, except in `combine`, which has no automatic header mode and asks for `--header first-row` or `none`. `--profile` in `quarry convert` is unrelated: it holds JSON mapping rules.

### 3. Understand the grid

- **Menu bar:** `Quarry`, `File`, `Edit`, `Data`, `View`, and `Window` hold every command and its platform shortcut (the native system menu bar on macOS; on Linux, an in-window menu bar that integrates window drag, double-click maximize/restore, right-click window menu, and Minimize/Maximize/Close buttons on client-decorated Wayland desktops such as Ubuntu GNOME while staying compact without duplicate buttons on server-decorated desktops such as Hyprland/Omarchy).
- **Tab strip:** Switches between open documents and includes **Move to Window** and **+ Window** controls. An accent dot marks unsaved changes.
- **Toolbar:** Provides quick access to the active file button, **Format**, **Row** jump + **Go**, **Undo**, **Redo**, **Columns**, **Filters**, **Query**, **Inspect**, **Bookmarks**, **Find**, **Sort**, **Duplicates**, **Clean**, **Whitespace**, **Tint**, **Wrap**, **Focus**, **Watch**, **Save**, and **Save As…**.
- **Column ruler & headers:** The numbered ruler identifies one-based file columns. View-only hiding, pinning, and reordering preserve those column numbers. Below the ruler sit any frozen header preamble rows (`H1`, `H2`, …) and the column headers when the file has a header row.
- **Row gutter (`#`):** Shows one-based data-row numbers (excluding the header and frozen preamble) and marks bookmarked rows with an accent dot.
- **Data grid:** Text cells align left and numeric cells align right using tabular figures (`tnum`). Full horizontal and vertical grid lines separate cells, with a stronger divider after left-pinned columns.
- **Footer / status bar:** Shows row counts, visible row range, active selection counts (`R×C cells selected`), file or section size, column counts, and encoding on the left; and indexing status (with inline **Pause**/**Resume** and **Cancel** buttons), save cancellation, the **Live Resource HUD** (memory, free disk space, and tab counts), and the `VIM` / `g…` badges on the right.
- **Banners:** Warnings, errors, Live Watch controls, section boundary notices, duplicate previews, and Linux update notifications appear in dedicated dismissible/actionable banners above the grid; ordinary status updates stay in the footer.

Quarry displays the first rows before the complete file index is ready. You can start reading, editing, bookmarking, and filtering immediately. Sort becomes available after indexing finishes; Find becomes available once indexing finishes or while indexing is paused (searching up to the indexed prefix).

### 4. Make a safe first edit

1. Double-click a cell (or select it and press `Enter` or `F2`).
2. Change its value and click **Apply edit**.
3. Confirm the unsaved indicator on the tab and in the footer.
4. Choose **File → Save As…** (or click **Save As…**) and select a new filename.

This creates an edited copy and preserves the original file.

---

## Opening, slicing, and watching files

### Work with tabs and multiple windows

Use **File → Open…** (`Command+O` on macOS, `Ctrl+O` on Linux), drag-and-drop, Finder on macOS, or CLI paths to open files in separate tabs. Click a tab, or use **`Command+Shift+]` / `Command+Shift+[`** on macOS (**`Ctrl+Tab` / `Ctrl+Shift+Tab`** on Linux), to switch tabs. Choose **Window → New Window** (`Command+N` / `Ctrl+N`) to open another window, or **Window → Move Tab to New Window** (or **Move to Window** in the tab bar) to detach the active tab into its own window.

Each tab keeps its edits, Undo/Redo history, bookmarks, selection, visible and pinned columns, row position, search, filters, Query Bar draft, and background progress. Menus, copying, and save shortcuts act on the active tab in the focused window.

Click a tab’s **×**, choose **File → Close Tab**, or press `Command+W` / `Ctrl+W` to close it. Unsaved changes prompt with **Keep Editing**, **Discard**, and **Save** (or **Save As…** for a speculative section). Active file operations finish before the tab closes; you can keep editing or cancel the operation. Quitting (`Command+Q` / `Ctrl+Q`) reviews every modified document across all windows. Cancelling any quit prompt retains all tabs and their edits.

Quarry runs in a single process and is verified with **200 open tabs** across multiple windows while keeping at most **two simultaneous file-writing operations** running at once. Clean idle tabs automatically transition to a dormant state so open file descriptors stay strictly below 128 and RAM stays bounded; clicking a dormant tab rehydrates it automatically. **Save As…** and export cannot overwrite a file currently open or being written in another tab.

#### Use the keyboard in dialogs and results

Press `Escape` to dismiss a file tool or settings dialog as soon as it opens from a menu. If you choose **Edit → Edit Selected Cell…** or **Rename Selected Column Header…**, you can type immediately. Press `Escape` to cancel the edit.

When you click **Open Combined File**, **Open Joined File** or **Open Recovery Copy**, you can use the arrow keys in the new grid right away, even if you started on the welcome screen. Press `Enter` to edit the selected cell.

### Pause indexing and read the Live Resource HUD

When you open a multi-gigabyte file, Quarry shows the first rows immediately and indexes the rest in the background:

- Choose **Data → Pause / Resume Indexing**, use the Command Palette (**Pause / Resume Indexing**), or click **Pause** / **Resume** in the status bar to pause background indexing without holding worker threads, then resume whenever you are ready. You can also click **Cancel** in the status bar to stop indexing at the current frontier (choose **File → Reload from Disk** later to re-index).
- While indexing is paused, you can still inspect, bookmark, and edit already indexed rows. Find and Filter scans note when they reach the current partial index frontier.
- The **Live Resource HUD** in the bottom-right status bar reports live process memory (`phys_footprint` on macOS, `VmRSS` on Linux), free disk space on the active document and temporary-storage volumes (highlighted as a warning when low), and open vs. active tab counts without blocking the UI thread.

### Open a section of a huge file

For multi-gigabyte to multi-terabyte files where you only need a slice of the file right away, choose **File → Open Section…** (`Command+Shift+O` on macOS, `Ctrl+Shift+O` on Linux):

1. Click **Browse…** to pick the file (if a document is already active, the modal pre-populates its path and format settings, including preamble rows), and adjust **Encoding**, **Delimiter**, and **Header** if needed.
2. Enter a **From** offset and **Size** (or **To** offset) in `Bytes`, `KiB`, `MiB`, `GiB`, or `TiB`, or use the **Coarse position** controls (`-1%`, `+1%`, `0%`, `25%`, `50%`, `75%`). The typed **From**, **To**, and **Size** fields use exact checked 64-bit integer arithmetic (safe above 2^53 and verified on a 20 TiB sparse file), while the coarse percentage controls compute approximate floating-point fractions—enter exact byte boundaries directly in **From** or **To** when precision matters.
3. Leave **No quoted fields (quote = None)** unchecked for normal CSVs with quoting. Only check it if you know the file contains no quoted fields and want Quarry to snap boundaries outward on encoding-aligned line endings immediately as **`Verified`** (global row numbers remain unknown until you run **Verify Boundary**).
4. Click **Open Section**. With quoting enabled, Quarry snaps boundaries outward to newline boundaries so ordinary rows align cleanly. However, complete logical record boundaries are guaranteed only for **`Verified`** sections: if an interior offset lands inside a quoted multiline field, `Speculative` alignment can treat an embedded newline as a row start. Verify boundaries before relying on boundary rows or exporting them via **Save As…**.
5. Inspect the displayed trust status in the section banner above the grid (starting at byte 0 does not automatically guarantee `Verified` when the range exceeds the 16 MiB synchronous checkpoint scan limit without a parent index, whereas a nearby validated parent checkpoint can verify an interior section immediately):
   - **`Verified`:** Record boundaries are proven from byte 0 (via a synchronous scan within 16 MiB, a validated parent checkpoint, a background boundary verification scan, or quote-free mode). Both **Save** (Guarded Section Splice-Save) and **Save As…** (Save Section As New File) are enabled, along with section-scoped cell edits, **Insert Rows…**, **Delete Selected Rows**, **Replace All**, **Undo / Redo**, and **Split File…**. *(If you reordered columns in **Columns**, click **Reset** in **Columns** before in-place **Save**, or use **Save As…**.)*
   - **`Speculative`:** Opened without a verified boundary scan. You can browse, filter, bookmark, edit cells, and **Save As…** (Save Section As New File), while in-place splice-save and **Split File…** stay blocked until the boundary is verified.
6. To upgrade a `Speculative` section to `Verified`, choose **Data → Verify Section Boundary** or click **Verify Boundary** in the section banner. Verification runs in the background and can be paused, resumed, or cancelled cleanly. If verification shifts the section boundaries while you have unsaved edits, saving back to the parent file is blocked; use **Save Section As New…** to preserve your draft, or **Reopen Verified** to reload the section at the verified boundaries.
7. Choosing **Save** (`Command+S` / `Ctrl+S`) on a `Verified` section performs a **Guarded Section Splice-Save**, assembling `prefix + edited section + suffix` in private staging (using APFS copy-on-write on macOS or Linux `FICLONE` when supported, with a bounded streaming fallback) and atomically replacing the source only after confirming the source file did not change externally. Open sibling tabs pointing at the parent file receive a reload notice automatically.

Whole-file schema operations—header edits, column insert/delete/move/split/combine, **Sort Rows…**, **Find & Remove Duplicates…**, and **Join Files…**—cannot be splice-saved into a parent file; use **Save Section As New…** (or open the full file) instead.

### Watch a growing file with Live Watch Mode

Point Quarry at an actively appended CSV or TSV file (such as an ETL export or log stream) and watch new rows appear without losing your scroll position:

- **Start or stop Live Watch:** Click **Watch** in the toolbar (which changes to **Watching**), choose **Data → Live Watch**, run **Toggle Live Watch** from the Command Palette, or press **`Command+Shift+L`** (macOS) / **`Ctrl+Shift+L`** (Linux). Live Watch is opt-in and available on clean, uncompressed whole files once initial indexing finishes (compressed `.gz`/`.zst` files, dirty tabs, and bounded sections cannot enter Live Watch).
- While watching, you can select and copy data. Quarry disables [Find and Replace](#find-and-replace-during-live-watch), edits, Undo/Redo, format changes, saving, exporting, reloading, **Split File…** and structural changes such as **Sort**, **Duplicates** and **Clean** on the watched tab.
- Click **Stop Watch** or press `Command+Shift+L` / `Ctrl+Shift+L` to edit the watched file again. Quarry checks the end of the file and refreshes any enabled sidecar index cache once.
- **Tail-follow and scroll preservation:** Live Watch starts following the tail automatically. Scroll up at any time to inspect earlier rows—tail-follow pauses automatically while Quarry keeps reading new rows in the background with zero scroll jump. Click **Follow Tail** in the watch banner (or scroll back to the bottom) to resume following live output.
- **Incremental filters and provisional tail:** Any active filter evaluates only newly appended rows instead of rescanning the file. An unterminated trailing line stays provisional (capped at the 64 MiB record limit) until its newline arrives, safely carrying partial UTF-8 sequences, odd UTF-16 bytes, surrogate pairs, quoted fields, and split `CRLF` endings across writes.
- **Rotation, truncation, and rewrite detection:** Quarry uses native OS notifications (`kqueue` on macOS, `inotify` on Linux) and bounded polling on network volumes, checking the file size, path identity, and committed tail seam (`4 KiB`) on every growth event. Rename rotation drains remaining bytes from the old file handle, stops Live Watch, and offers **Open New File**; truncation or `copytruncate` / seam overwrites stop Live Watch and offer **Reload from Disk**. *(Note: an append-only tail watcher cannot detect a silent in-place overwrite strictly earlier than the 4 KiB tail seam that keeps total file size unchanged; stop Live Watch and reload if you need full-file re-verification.)*

### Open compressed files

Quarry opens gzip-compressed (`.gz`) and Zstandard-compressed (`.zst`, `.zstd`) delimited files, such as `sales.csv.gz` or `sales.csv.zst`, read-only. Open them like any other file via **File → Open…**, **File → Open with Encoding**, drag-and-drop, Finder on macOS, or CLI arguments.

1. Quarry shows the first rows as a preview. When prompted, choose **Decompress Full File** to expand and index the data in private temporary storage, or **Preview Only** to keep just the initial rows.
2. After full decompression, you can navigate the file, inspect cells, find values, filter rows, and export matches. Check free space on the scratch volume if decompression fails.
3. To edit the data, choose **Save As…**. Quarry suggests the name without `.gz`, `.zst`, or `.zstd` (`sales.csv`) and writes an uncompressed copy, which then opens as an ordinary, editable document. **Save As UTF-8…** also converts the encoding.

A compressed document never changes. Save, cell and header editing, Replace, inserting or deleting rows and columns, column tools, sorting, duplicates, **Split File…**, Live Watch, Undo, and Discard Changes are unavailable. Quarry writes only uncompressed files, so it refuses output names that end in `.gz`, `.tgz`, `.zst`, `.zstd`, or `.tzst`. **Combine Files…** and **Join Files…** need an uncompressed copy.

If a valid `.gz` or `.zst` file fails to open because its delimited text is malformed, the error banner offers **Inspect…**. Quarry decompresses the file, without reading it as rows, into a private temporary copy and reports where the text is malformed. Quarry removes the copy when you inspect another file, close the tab, or quit. When the malformed text comes after the first rows, the tab keeps those rows as a preview, and **Inspect…** or **File → Inspect File & Recovery…** inspects the whole file the same way.

The temporary copy needs free space equal to the expanded size. It goes in the folder chosen in **File → Temporary Storage…**, and Quarry removes it when you close the tab or quit. Decompression counts toward the two simultaneous file operations. If you cancel, or the file is damaged or the disk fills, Quarry removes the copy and keeps only the first rows as a preview; choose **File → Reload from Disk** to try again. Changing the delimiter, header, or encoding reuses the finished copy instead of decompressing again.

Quarry verifies every gzip member’s CRC-32 checksum and length, and strictly validates every Zstandard frame (RFC 8878 §3.1: concatenated data frames, bounded skippable frames, declared `Frame_Content_Size`, any present xxHash64 content checksum, and a `128 MiB` maximum decompression window). Truncated, damaged, legacy Zstandard (v0.1–v0.7), external-dictionary, or trailing data is rejected. Because Zstandard content checksums are optional in RFC 8878, Quarry accepts valid checksum-free `.zst` frames by default and displays **Integrity: structural only (no checksum)** in the status bar (and CLI summaries). Enable **Require Zstandard (.zst) content checksums when opening** in **File → Temporary Storage…** (or pass `--require-checksum` in the CLI) to reject checksum-free `.zst` frames. Quarry does not open bzip2, XZ, ZIP, or tar archives (`.tar.gz`, `.tgz`, `.tar.zst`, `.tzst`). Decompress or extract those first.

In the CLI, `open`, `inspect`, `viewport`, `search`, `filter`, `export`, `convert`, `suggest-date-format`, and `convert-utf8` read `.gz` and `.zst` files. `--temp-dir DIRECTORY` chooses the folder for the temporary copy, `--max-decompressed-bytes` caps its size (for example `1GB`), and `--require-checksum` rejects checksum-free Zstandard frames. `quarry open FILE.zst --no-wait` reads only the first rows and writes no temporary file. The CLI removes the temporary copy when the command ends, fails, or is interrupted with `Ctrl+C`.

```sh
quarry convert-utf8 sales.csv.zst --output sales.csv --max-decompressed-bytes 20GB --require-checksum
```

### Split a file into parts

Open a document or a `Verified` section and choose **File → Split File…**. You can also run **Split File…** from the Command Palette. Press `Escape` to dismiss the dialog before starting a split.

1. **Choose how to split:**
   - **Rows per part** (default: `1000`): enter a positive number of data rows per output file (quoted multiline fields count as one row).
   - **Split at bookmarks:** check **Split at bookmarks** after bookmarking the first data row of each new part. The first part starts at the beginning of the data. This option requires completed indexing and resolved bookmark offsets.
2. **Choose Headers:** select **Every file** (default), **First file only**, or **No headers**. If you froze multiple header preamble rows, the choice applies to the whole header band. Header rows do not count toward **Rows per part**. If the document has neither column names nor a frozen preamble, the field stays fixed to **No headers**.
3. **Optional Footer:** enter a single-line record (no embedded CR/LF line breaks) using the document’s delimiter and encoding to append at the end of every part.
4. **Choose output folder:** adjust **New folder name** (defaults to `<stem>_parts`, so `orders.csv` suggests `orders_parts`) and click **Choose Location…** if you want a different parent directory. Existing folders are never overwritten, and folder names beginning with `.quarry-split-` are reserved for temporary staging.
5. **Check & Split:** click **Check Split** to scan the document in the background and preview the exact data-row count, part count, filename range, and required output bytes. Click **Change Settings** to revise options, or click **Split** to write all numbered parts together and publish the new folder atomically. Use **Cancel Job** at any time during checking or writing to abort cleanly without leaving partial output.

**Important behavior:**

- Unsaved cell and header edits are included in the split output; the open document and original source file stay unchanged.
- With a filter active, the split still includes all data rows in the document (hidden rows as well as visible rows).
- Each split can produce up to **10,000 files**.
- For a `Speculative` section, run **Data → Verify Section Boundary** before splitting so no part can start inside a multiline record.
- **Split File…** is disabled while Live Watch is active, on compressed `.gz`/`.zst` files, or while another conflicting file operation or inline edit is open.

### Combine files

Use **File → Combine Files…** (also available with no file open on the welcome screen, or via `quarry combine` on the CLI) to stack rows from two or more files into one new file.

1. Add inputs in either of two ways:
   - Click **+ Add Files…** to pick individual files, or
   - Set **Folder glob** (default `*.csv`) and **Recursion** depth (default **Current folder (0)**, up to **16 subfolders**) and click **+ Add Folder…** to expand a directory once into a frozen, naturally sorted list (`part2.csv` before `part10.csv`, normalized over Unicode NFC so macOS and Linux sort identically).
2. Use **↑**, **↓**, **×**, **Sort Naturally**, or **Clear** to review and freeze the exact input order.
3. Choose the **Schema mode**:
   - **Strict (exact schema)** *(default)*: preserves raw record bytes (when **Add source column** is off) across files with identical delimiters, column counts, and exact header names/order. Headerless files (**First row is header** unchecked) are allowed in Strict mode only.
   - **Align by header (union)**: aligns files whose columns were added, removed, or reordered into first-seen union column order (missing cells become empty) and allows mixed delimiters across inputs. Every input must have a header row, non-duplicate headers within each file, and consistent per-file row widths (ragged rows are rejected with file and 1-based row number). Choose **Exact header match** (default, after BOM stripping) or **Trim & ignore case** to normalize whitespace/case and display every normalized mapping in the drift report. Output records are re-serialized rather than byte-copied.
4. Optionally check **Add source column** (default `_source_file`, customizable) to append the originating file label to every row. Enabling the source column re-serializes output records (including in Strict mode) so the extra field can be appended safely. Labels default to filenames and automatically switch to `/`-separated relative paths if two inputs share a basename. If the chosen column name collides with an input header, Quarry stops and asks you to rename or disable it.
5. Choose the delimiter (**Auto** detects each input independently) and encoding, then click **Check Files**. Quarry scans all records in the background and displays the file/column/row/size summary plus the **Folder expansion exclusions** and **Schema drift report** (bounded to 200 per-file items). Click **Cancel Job** to stop early.
6. Click **Choose Output…**, select a new file name (outside a matching folder-expansion glob), review output size and available space, then click **Combine**.
7. Click **Open Combined File** to close the dialog and work with the result in a new tab. Your original tabs stay open.

**Folder expansion safety rules:** Folder expansion runs once under the chosen root, examining at most 100,000 entries and selecting at most 10,000 files. Dotfiles (including `.DS_Store`), AppleDouble (`._*`) metadata files, symlinked directories (including symlink loops), non-regular files, and compressed files (`.gz`, `.zst`, or compressed magic bytes, flagged as `excluded: compressed`) are skipped and surfaced in the exclusion report. Symlinked regular files are resolved, duplicate canonical paths or hardlink `(dev, ino)` identities are rejected, and destinations that alias an input or match the active folder glob are rejected.

All inputs must share the same encoding; choose an explicit encoding in Combine Files for legacy or BOM-less UTF-16 inputs, or convert mixed encodings to UTF-8 first. Empty files and duplicate inputs are rejected; header-only files are allowed. The 64 MiB record and 65,536-column limits apply.

Combining reads the selected **saved files on disk**. It leaves every input and the current document unchanged; unsaved edits in an open document are not included. Save those edits first if they should be combined. The output must be a new file: an existing destination is never overwritten. Cancellation or failure removes unpublished output. Changes to an input after the file check require checking again.

Opening the result creates a tab and retains every other document’s unsaved work. Because combining creates a separate file, it is not part of the current document’s Undo history.

### Join files

Use **File → Join Files…** to match records from two different files and bring their columns into a new file (for example, matching an orders file’s customer ID to a customers file’s ID to add the customer’s city to each order).

1. Under **Main input** and **Additional input**, click **Browse File…** for a saved file or pick an open tab under **Use open tab:** to include its current edits. For a saved file, set **First row is header** in the join dialog. An open tab uses its existing header setting; change it via **Format** in that tab before starting the join.
2. Choose the **Join mode**: **Inner** keeps matching pairs; **Left** also keeps unmatched Main rows; **Right** also keeps unmatched Additional rows; **Full Outer** keeps unmatched rows from both inputs.
3. Under **Match rows where**, open the searchable **Main** and **Additional** dropdowns and choose a column from each file (type to filter by name or number). Use **+ Add matching condition** to add composite key pairs (all conditions must match, up to 16). Check **Require unique keys** if repeated nonempty keys should stop the join.
4. In **Output columns**, check the fields to write and use **↑** / **↓** to set their order. Before running full analysis, an **Early preview** displays your selected output column headers and sample values from the first rows only (without provisional match rates).
5. Click **Preview** to run full analysis and review the grouped **Main** and **Additional** match summaries, exact per-side match rates (`<0.1%` and `>99.9%` are shown instead of rounded `0%` / `100%` unless exact, and `—` / `No input rows` for empty inputs), and the horizontally scrollable sample output table with column headers (joins wider than 64 columns also provide **‹ Prev cols** / **Next cols ›** controls to inspect every selected column). When analysis confirms zero matches, Quarry highlights the result and explains what the selected join mode will write (kept rows with empty opposite columns for **Left** / **Right**, all unmatched rows from both inputs for **Full Outer**, or an empty output for **Inner**). Two Main rows and three Additional rows with the same key produce six matching pairs. Check the acknowledgement box if many-to-many keys expand the output or if the full scan discovers extra columns beyond the initial headers.
6. Click **Choose Output…**, select a new filename, and click **Create Joined File**. When it finishes, click **Open Joined File** to close the dialog and work with the result in a new tab.

Keys match complete text values. Comparison is case-sensitive by default; check **Ignore ASCII case** to ignore English-letter case in keys. Leading zeros, whitespace, non-ASCII case, and Unicode normalization differences remain significant, and matching never modifies saved values. A missing or zero-length key component never matches another row (including another empty key). In the default mode, `001` and `1` are different keys.

Main-retaining and matching-only results follow Main row order, then Additional row order for multiple matches. **Full Outer** appends Additional-only rows in their original order. **Right** follows Additional row order, then Main row order for multiple matches.

Joining uses all current rows, including hidden columns independently of their display order. Clear filters and wait for selected inputs to become idle first. While analysis, a retained preview, or creation owns selected documents, Quarry reserves them against editing, saving, reloading, and closing while other documents remain usable. Clicking **Reset** or closing the dialog releases those reservations after cleanup.

A full scan can find columns beyond those initially shown, including extra fields in later ragged rows. New columns are included by default and require renewed review. Missing fields become empty output cells. Automatic headings identify unnamed columns and disambiguate conflicting names by source and number. Select at least one output column (at most 65,536 in the result). The 64 MiB serialized-record limit applies to the result and its header. Header-only inputs are supported; a completely empty file needs a usable schema before it can be joined.

The result is UTF-8 without a BOM, uses Main’s delimiter and `LF` record separators, and correctly quotes embedded delimiters, quotes, and line breaks. Large joins use Quarry’s multi-threaded partitioned hash-join engine (with automatic external sort-merge fallback for skewed keys) and can need substantial temporary disk space; choose a suitable **File → Temporary Storage…** folder beforehand. Creation never overwrites an existing destination, input, or active writer, and cancellation or failure cleans up unpublished temporary data.

---

## Navigating, inspecting, and copying data

### Navigate the grid

- Scroll vertically with the mouse, trackpad, or the right-side scrollbar.
- Scroll horizontally with trackpad gestures, the bottom scrollbar, or **Shift+scroll**.
- Enter a one-based data-row number in the toolbar’s **Row** field, then click **Go** or press `Enter` (or use **`Command+L`** / **`Ctrl+L`** for quick keyboard jumps). The **Row** field fits up to 10-digit row numbers at its baseline width and expands automatically for larger row counts or typed values so the full number remains visible while typing.
- Press `Page Up` and `Page Down` to move one viewport page at a time.

The number of visible rows follows the available window height. When a filter is active, the toolbar’s direct physical row jump is disabled because the grid is showing matches rather than a continuous source-row range (use `Command+L` / `Ctrl+L` to jump to a visible match row instead).

### Keyboard navigation, Vim motions, Command Palette, and Go to Row / Column

#### Native arrow cursor and Tab behavior

With focus in the data grid:

- **Arrow keys (`Up`, `Down`, `Left`, `Right`)** move cell by cell across visible (including filtered) rows and shown columns without wrapping at edges or entering the row-number gutter.
- **`Home` / `End`** (or **`Command+Left` / `Command+Right`** on macOS, **`Ctrl+Left` / `Ctrl+Right`** on Linux) jump to the first or last shown column in the current row.
- **`Command+Up` / `Command+Down`** on macOS (**`Ctrl+Up` / `Ctrl+Down`** or **`Ctrl+Home` / `Ctrl+End`** on Linux) jump to the first or last visible row.
- **`Page Up` / `Page Down`** step by one viewport page of rows.
- **`Enter` or `F2`** opens the cell editor for the selected cell.
- **`/`** opens and focuses the inline Filter Query Bar when the grid is focused outside text fields and IME composition.
- **`Tab`** follows an explicit accessibility contract: outside edit mode, `Tab` moves focus out of the grid to the next control; inside the cell editor, `Tab` commits the edit and moves one cell right (`Shift+Tab` commits and moves one cell left, wrapping cleanly across row ends).

#### Opt-in Vim motions

Vim motions are **off by default** and persisted when enabled via **View → Vim Motions** or the Command Palette (**Toggle Vim Motions**). When enabled (indicated by the `VIM` badge in the status bar), single-key motions work strictly while the data grid is focused and never fire inside text inputs, during IME composition, or with system/VoiceOver modifier chords (`Ctrl+Option`):

- `h`, `j`, `k`, `l`: move left, down, up, right
- `0` / `$`: jump to the first or last shown column in the current row
- `gg` / `G`: jump to the first or last visible row (`g` displays a `g…` pending-key badge in the status bar and expires after 800 ms)
- `n` / `N`: jump to the next or previous Find match

#### Command Palette (`Command+K` / `Ctrl+K`) and Go to Row / Column (`Command+L` / `Ctrl+L`)

- Press **`Command+K`** on macOS (**`Ctrl+K`** on Linux) or choose **View → Command Palette…** to fuzzy-search and run enabled commands for the active window and tab.
- Prefix a Command Palette query with **`#`** (for example `#142` or `#amount`) to search and jump directly to a 1-based source column by index or header name.
- Press **`Command+L`** on macOS (**`Ctrl+L`** on Linux) or choose **Edit → Go to Row / Column…** to jump directly to:
  - A 1-based visible row: enter `42` (offers visible row 42 first, then column `#42`), or force a row jump with `row:42`, `r:42`, or `:42`.
  - A 1-based source column: enter `#142` or type part of a column header name.
- Duplicate header names display their 1-based `#index` and occurrence count (for example `#2: amount` and `#10: amount`). Jumping to a hidden column automatically unhides it and centers it horizontally in the grid.

### Bookmark rows for quick navigation

Mark rows of interest while inspecting large datasets (or preparing boundaries for **File → Split File…**) without modifying the file:

- **Toggle a bookmark:** Press **`Command+B`** (macOS) or **`Ctrl+B`** (Linux), right-click a row number in the `#` gutter and choose **Add Bookmark** / **Remove Bookmark**, choose **Edit → Toggle Bookmark**, or click **Toggle Row** inside the **Bookmarks** popover.
- **Jump between bookmarks:** Press **`Command+]` / `Command+[`** on macOS (**`Ctrl+]` / `Ctrl+[`** on Linux), use **Edit → Next Bookmark / Previous Bookmark**, or click **Prev** / **Next** or any listed row inside the toolbar’s **Bookmarks** popover (**View → Bookmarks…**).
- **Remove or clear bookmarks:** Click **×** next to a bookmark in the popover, choose **Edit → Clear Bookmarks**, or click **Clear All**.

Bookmarks are session-only (up to **10,000** per document) and never alter saved file bytes. They stay attached across cell edits, filtering, saves, and tab dormancy, shift deterministically when you insert or delete rows, and clear cleanly with a notice (restorable via Undo) when a full-file Sort or Duplicate removal reorders or removes rows.

### Cell Inspector (Pretty JSON, stack traces, Markdown) and Hover-to-Peek

Inspect long, multiline, or structured cell payloads without widening columns or stalling scrolling:

- **Hover-to-Peek:** Hover over any truncated or multiline cell to view a fast, bounded preview tooltip (up to 1 KiB, 8 lines, and 120 characters per line) read strictly from already-parsed viewport rows with zero extra file I/O. Short single-line cells stay uncluttered.
- **Open the Cell Inspector drawer:** Press **`Command+I`** on macOS (**`Ctrl+I`** on Linux), click **Inspect** in the toolbar, choose **View → Cell Inspector**, right-click a cell and choose **Inspect Cell**, or run **Toggle Cell Inspector** from the Command Palette.
- **Automatic format detection & syntax highlighting:** Automatically detects and highlights **JSON**, **Java/Python/Rust stack traces**, and **Markdown** (headings, fenced code blocks, inline code, lists, and blockquotes) using bounded per-line byte (`4 KiB`) and token (`256` tokens/line) budgets so multi-megabyte single-line cells stay responsive. Up to 1,000,000 lines are indexed per cell on a background thread.
- **Pretty JSON preview & error diagnostics:** Valid JSON cells (up to **4 MiB** input, **16 MiB** formatted output, and **256** nesting levels) are pretty-printed in the background while preserving duplicate keys and exact numeric lexemes (`1.00`, arbitrary-precision integers, large exponents). Switch between **`Raw`** and **`Pretty JSON`** in the drawer’s action strip. Your choice stays in effect as you move between cells until you close the drawer. With **`Pretty JSON`** chosen, cells that can’t be pretty-printed (invalid JSON, plain text, or JSON over the limits above) show **`Raw`**, and the next cell that can shows **`Pretty JSON`** again. Invalid JSON keeps the raw text visible and displays the exact line, column, and byte offset of the syntax error. For cells that are not auto-detected as JSON (such as top-level JSON primitives or ambiguous text), click **`Parse JSON`** to validate and format explicitly.
- **Navigation, Copy, & Edit:** Inside the drawer, use `Up`/`Down`/`Page Up`/`Page Down` (and `Command/Ctrl+Up`/`Down` for top/bottom) to scroll lines, and `Left`/`Right`/`Home`/`End` (or **`◀`** / **`▶`**) to pan horizontally across long lines up to the 4 KiB per-line preview budget. Press **`Command+C`** / **`Ctrl+C`** or click **`Copy`** to copy the active view (raw text or formatted JSON, up to 64 MiB). Click **`Edit…`** to open the inline cell editor (cells up to **1 MiB** can be edited inline; larger cells stay inspectable and copyable). Press **`Escape`** inside the drawer to close it and return focus to the data grid.

### Use grid context menus

Right-click a column header, a row number in the `#` gutter, or a data cell to open a context menu for that part of the grid. **`Shift+F10`** opens the same menu from the keyboard, targeting the selected column first, then the selected row, then the selected cell.

- **Column header:** **Insert Columns Before…**, **Insert Columns After…**, **Rename Column Header…**, **Pin Column Left** (or **Unpin Column**), **Unpin All Columns**, **Clean Up Columns…**, **Split Selected Column…**, **Combine Selected Columns…**, **Move Selected Columns…**, **Delete Selected Columns**, **Find Duplicates…**, and **Sort Rows…**. The clicked column becomes the selection anchor for these actions.
- **Row number (`#` gutter):** **Add Bookmark** or **Remove Bookmark**, **Insert Rows Above…**, **Insert Rows Below…**, **Copy Row**, and **Delete Selected Rows**.
- **Data cell:** **Inspect Cell**, **Filter to This Value**, **Filter Out This Value**, **Copy Cell** (or **Copy Range (R×C cells)** when right-clicking inside an active rectangular range), **Copy as TSV** (for single-cell clicks), **Copy as CSV**, **Copy as JSON**, **Export Selection to JSON…**, **Copy as SQL IN (…)**, **Copy as Markdown**, and **Edit Cell…**. The two quick-filter actions replace the current filter with a single rule on the clicked cell’s column.

Actions stay disabled while a conflicting operation or a pending split confirmation is in progress, on empty files that cannot take the action, and on documents that cannot be edited (compressed files, Live Watch tabs, or `Speculative` sections for disallowed actions), matching the equivalent menu and toolbar commands.

### Select cells and Smart Copy (TSV, CSV, JSON, SQL IN, Markdown)

- Click a cell to select it.
- Hold **Shift** with **Arrow keys**, **Home/End**, **Page Up/Page Down**, **Command/Ctrl+Arrows**, or **Shift+Click** another cell to select a rectangular range in display space. The status bar shows the active `R×C cells selected` count. Filtering, sorting, reloading, or changing visible columns clears the range cleanly.
- Click a row number in the `#` gutter on the left to select the whole displayed row.
- Press **`Command+C`** on macOS or **`Ctrl+C`** on Linux (or choose **Edit → Copy Selection**):
  - On a **selected row** (`#` gutter), **Copy Row** serializes every actual source field in the underlying file-column order as UTF-8 TSV, including columns hidden in the current view.
  - On a **rectangular cell range**, **Copy Range** copies only the selected visible rows (including filtered views) in display order × shown columns in display order as TSV, never including hidden columns.
- Choose **Edit → Copy As** (or right-click a cell/range, or open the Command Palette with `Command+K` / `Ctrl+K`) to Smart Copy the selected cell or range as:
  - **TSV** or **CSV:** verbatim strings; absent ragged fields become empty.
  - **JSON:** array of objects using displayed column headers (or array-of-arrays when headers are absent, empty, or duplicated); values stay verbatim strings so `007` and large IDs are never coerced; absent ragged fields become `null`, empty cells `""`, and literal `NULL` `"NULL"`.
  - **SQL IN (…):** ANSI SQL string literals with single-column `IN ('a', 'b')` or multi-column row tuples `IN (('a', 'b'), ...)`; absent fields become `NULL`, empty cells `''`, and literal `NULL` `'NULL'`. Quarry keeps backslashes literal—check your destination SQL dialect and string settings when pasting values containing backslashes.
  - **Markdown:** pipe table escaping `\` and `|` and converting line breaks to `<br>`.

Large or unbuffered ranges stream on a cancellable background worker with a **64 MiB** post-escape limit. Invalid UTF-8 or selections exceeding 64 MiB refuse the copy cleanly without overwriting your existing clipboard.

Choose [Export Selection to JSON…](#convert-csv-to-json-or-json-lines) to rename keys, set types, preview the result, or write a larger selection to a file.

### Inspect whitespace

Quarry marks leading and trailing whitespace, repeated spaces, tabs, line breaks, and special Unicode whitespace in the grid automatically. Ordinary single spaces between words stay unmarked in the normal view.

Choose **View → Show All Whitespace** or click **Whitespace** in the toolbar to reveal those single spaces too. The setting applies to every document tab and is remembered when Quarry restarts.

Spaces appear as muted dots (`·`). Tabs, carriage returns, line feeds, and non-breaking spaces appear as `[TAB]`, `[CR]`, `[LF]`, and `[NBSP]`; other Unicode whitespace uses its code point, such as `[U+202F]`. A small triangle at the cell’s upper-right corner remains visible when relevant whitespace is clipped. Hover over the cell for counts describing its full value; a hollow circle means full-value inspection is still running.

These marks only affect the view—editing, copying, filtering, and saving use the actual field values, and toggling whitespace does not modify the document or add an Undo entry. Use [Clean up columns](#clean-up-columns) when you want to change the data itself.

---

## Searching, filtering, and querying

### Find and replace text

Find and Replace use literal text, not regular expressions. (For regex filtering, use the **Query Bar** or **Filters** popover; for CLI regex search, use `quarry search --regex`.)

1. Click **Find** in the toolbar, choose **Edit → Find…**, or press **`Command+F`** (macOS) / **`Ctrl+F`** (Linux).
2. Enter the text in **Find in file…**. Leave **Match case** off to ignore ASCII letter case.
3. Click **Next** (or press `Enter`, or `Command+G` / `Ctrl+G`) to jump to the next matching cell. Click **Previous** (or press `Shift+Enter`, or `Command+Shift+G` / `Ctrl+Shift+G`) to move back through earlier matches.
4. Click **▸ Replace** (or press `Command+Option+F` on macOS / `Ctrl+H` on Linux), enter the replacement in **Replace with…**, and choose **Replace** (or press `Enter` in the Replace box) for the current cell, or **Replace All** for the whole file.

In the current cell, **Replace** changes every non-overlapping occurrence of the matching text and continues the search; it stays unavailable until Find has selected a current match. **Replace All** scans the whole file on a background worker and creates an unsaved working version, changing data cells only and leaving the header and frozen preamble unchanged. Click **Cancel Search** in the Find bar to stop an active search, or click **Cancel** in the progress banner to stop **Replace All**. Click **×** (or press `Escape` while a Find/Replace field has focus) to close the Find bar.

Find can search the whole file after indexing finishes or the indexed rows while indexing is paused. Clear any active filter before searching. Click **Filter…** in the Find bar or press `/` in the grid to open the **Query Bar**. Click **Find…** there to return to Find.

#### Find and Replace during Live Watch

Starting Live Watch or switching to a watched tab closes the Find bar. **Find**, **Find Next**, **Find Previous** and **Replace** stay disabled on that tab until you click **Stop Watch**. You can search another tab while the watch continues.

### Filter rows

#### Build one or more rules

1. Click **Filters** in the toolbar or choose **View → Filters…** (or click **Rules…** from the Query Bar).
2. Open the rule’s **Column** picker. Search by name or original one-based file-column number, then choose a column. Each result shows its number and name, including columns hidden or reordered in the grid.
3. Choose a text condition (**Contains**, **Equals**, **Does not equal**, or **Matches regex**) or a numeric condition (**Greater than**, **At least**, **Less than**, **At most**, or **Between (inclusive)**).
4. Enter the text value or numeric bound. Text values preserve spaces and line breaks. **Between (inclusive)** shows a second upper-bound field and includes both endpoints.
5. Click **+ Add rule** for another condition, or **×** to remove a rule.
6. Set **Match case** for text rules as needed, then click **Apply filters**.

Validation appears inside the popover and keeps **Apply filters** disabled until invalid rules (such as an empty **Contains** rule or invalid numeric bounds) are fixed. Click **Clear filter** to return to all rows. The **Query Bar** stays synchronized with the equivalent filter expression.

Filter rules combine as follows:

- Every filtered column must match (`AND` across columns).
- Multiple inclusion rules on the **same column** are alternatives (`OR`). This includes **Equals**, **Contains**, **Matches regex**, and all numeric rules. For example, `State Equals TX` and `State Equals FL` shows both states.
- Use one **Between (inclusive)** rule for a numeric range. Two separate same-column numeric rules are alternatives, so `Greater than 100` plus `Less than 1000` does not restrict rows to that range.
- Multiple **Does not equal** rules on the same column all apply. For example, `State Does not equal TX` and `State Does not equal FL` excludes both states.
- When inclusion and exclusion rules share a column, a value must match an inclusion rule and must not match any exclusion rule.
- **Contains** requires a value. **Equals** and **Does not equal** can compare against an empty cell.

Text filtering is case-insensitive by default. After applying rules, the toolbar button changes to **Filters (N)…**, where `N` is the number of active rules. While a filter scan is running, click **Cancel** in the progress banner, Filters popover, or Query Bar to stop it.

Filters evaluate your current working cell values, including unsaved edits. Once a scan completes, you can edit cells in the filtered view; committing an edit or using Undo/Redo refreshes matching rows, so a row can disappear if it no longer matches. Find/Replace and structural transforms require clearing the filter first. **Save** and **Save As…** write the whole working file and clear the filter.

#### Numeric values and bounds

Numeric rules use the same exact interpretation as **Number** sorting, without floating-point rounding. For example, `9007199254740993` is greater than `9007199254740992`, and `2`, `02`, `2.00`, and `2e0` are equal numbers. Enter `1000`, rather than `1,000`, for a thousand.

Signed dot decimals and scientific notation are accepted, with exponents from `-1000000` through `1000000`. Leading and trailing ASCII whitespace is ignored. Currency symbols, grouping separators, locale decimal commas, `NaN`, infinity, and other nonnumeric text are not numbers.

Blank, missing, and nonnumeric data values do not match a numeric rule and do not stop the scan. A text alternative on the same column can still match a present blank or nonnumeric value. Filter bounds must be valid, nonblank numbers, and **Between (inclusive)** requires its lower bound to be no greater than its upper bound. **Match case** does not affect numeric rules. Text **Equals** compares literal text, so use **Between (inclusive)** with equal bounds to match numerically equivalent spellings.

### Filter expressions (Query Bar & CLI `--where`)

In the desktop app, open the inline **Query Bar** with the toolbar **Query** button, **View → Query Bar**, **`Command+Shift+F`** (macOS) / **`Ctrl+Shift+F`** (Linux), or by pressing **`/`** while the data grid has focus. In the CLI, `quarry filter` and `quarry export` accept `--where EXPR` (mutually exclusive with `--column`/`--operator`/`--value`/`--and`) to express any representable filter query in one readable string:

```sh
quarry export orders.csv --output filtered.csv \
  --where 'state == "TX" OR state == "FL" AND [order total] BETWEEN 10 AND 100 AND code =~ /^ERR-\d+$/'
```

- **Desktop Query Bar & two-way rule sync:** Expressions applied in the Query Bar stay in sync with the **Filters** popover rule builder (**Rules…**) and with right-click **Filter to This Value** / **Filter Out This Value**. Each tab retains its own draft. Press `Enter` (or click **Apply**) to run a filter, click **Clear** to remove it, or toggle **Live** for debounced (180 ms) as-you-type filtering (**Live** defaults on for files up to 10 MiB and defaults to Enter-to-apply above 10 MiB). Invalid or unrepresentable syntax shows an inline diagnostic with the byte position without disturbing the active filter, and submitting a new query supersedes any in-flight scan cleanly without rendering stale rows. Press `Escape` to close the Query Bar and return focus to the grid.
- **Exact grammar:** Expressions represent a conjunction (`AND`) of per-column groups, where `OR` combines alternative inclusion rules on the **same column** and `!=` excludes exact text values on that column. Cross-column `OR`, parentheses, `NOT`, `!=` inside `OR`, and unrepresentable same-column `AND` (such as `amount > 1 AND amount < 5`) are rejected explicitly with a byte position and reason. Inclusive range pairs (`amount >= 10 AND amount <= 100`) fold automatically into `amount BETWEEN 10 AND 100`.
- **Column references:** Use bare header names (`state`), bracketed names for headers containing spaces, punctuation, or keywords (`[order total]`, `[and]`; escape a literal `]` as `]]`), or 1-based `#N` column indices (`#1`, `#142`). Duplicate/ambiguous header names are rejected explicitly (never “first match wins”) with the matching `#N` indices.
- **Exact text vs. numeric comparisons:** Text operators (`==`, `!=`, `CONTAINS`, and `=~` / `regex`) require double-quoted strings (`"..."`, supporting `\"`, `\\`, `\n`, `\r`, `\t`, and `\xHH`; `=~` also accepts `/pattern/` literals). Numeric operators (`>`, `>=`, `<`, `<=`, and `BETWEEN lower AND upper`) require unquoted numbers (`100`, `-12.5`, `1e3`) and never coerce quoted strings. Toggle **Match case** in the Query Bar (or pass `--ignore-case` in the CLI) to control case sensitivity.

<a id="bounded-regular-expressions-cli--core"></a>

### Bounded regular expressions

Choose **Matches regex** in the desktop **Filters** popover or use `=~` in the **Query Bar**. Desktop Find and Replace use literal text. Bounded regular expressions are also available in the CLI via `quarry search --regex --query PATTERN`, `quarry filter` / `quarry export` with `--operator regex --value PATTERN` (combinable with `--and`), or `quarry filter` / `quarry export` with `--where 'col =~ /PATTERN/'` (combine multiple predicates using `AND` / `OR` inside `--where`, not `--and`). All of these accept `--ignore-case`:

- **Per-field evaluation:** Patterns match against unquoted, decoded field values (including unsaved cell edits in the desktop app). Anchors `^` and `$` match the start and end of each field—not embedded line breaks inside a multiline quoted cell, unless you opt in with inline `(?m)`.
- **Unicode mode & case folding:** Regex patterns run with Unicode mode enabled (supporting classes such as `\p{L}` and `\d`). When case-insensitive matching is active, **regex matching uses Unicode simple case folding** (for example, `café` matches `CAFÉ`), whereas literal matching uses **ASCII case folding**.
- **Encodings:** UTF-16 LE, UTF-16 BE, Windows-1252, and ISO-8859-1 (Latin-1) records are decoded to UTF-8 bytes before matching. UTF-8 files are matched directly on raw field bytes without lossy UTF-8 replacement.
- **Safety bounds:** To guarantee linear-time matching and prevent pathological patterns from exhausting memory or stack depth, patterns are validated before scanning with explicit limits: **4,096-byte** maximum pattern length, **2 MiB** compiled program limit, **2 MiB** DFA cache limit, syntax nesting limit of **64**, and at most **16** regex predicates per compound filter query. Empty, malformed, or oversized patterns fail immediately with a clear error.

### Case matching

Find and Replace, Filters / Query Bar, Text sorting, and Find Duplicates each have an independent **Match case** setting in the desktop app:

- **Off (desktop default):** Literal Find/Replace, literal text filters, Text sorting, and Find Duplicates treat ASCII uppercase and lowercase letters as equivalent (**ASCII case folding**). Regex filters use **Unicode simple case folding**.
- **On:** Case is compared exactly.

In **Join Files…**, key matching is **case-sensitive by default** (check **Ignore ASCII case** to fold ASCII letters). Search inside the **Columns** popover is always case-insensitive. **Split Selected Column…** matches its separator literally, and **Combine Selected Columns…** inserts its separator literally.

In the CLI:
- `quarry search`, `quarry filter`, `quarry export`, and `quarry convert --where` are **case-sensitive by default** and accept `--ignore-case`.
- `quarry sort-save-as` is **case-sensitive by default** and accepts `--ignore-case` for `text` and `natural` sort modes only.
- `quarry duplicates` is **case-insensitive (ASCII) by default** and accepts `--match-case`.
- `quarry replace-all-save-as` matches literals case-sensitively.

### Export filtered rows

After a filter finishes over the **complete** file index (when indexing is paused, a filter only scans the indexed prefix—resume indexing and rerun the filter over the full file before exporting; Live Watch also blocks export):

1. Open **Filters (N)…** and click **Export Filtered…**, choose **File → Export Filtered…**, or run **Export Filtered Rows…** from the Command Palette.
2. Choose a new destination filename.
3. Wait for the export to finish, or click **Cancel** in the progress banner or Filters popover.

The export contains the header (and any frozen preamble rows), when present, plus every matching row. It writes a new file and does not replace the source. Unsaved cell values and header renames are included. The document stays unsaved after exporting; use **Save** separately if you want those changes in the original file.

---

## Convert CSV to JSON or JSON Lines

Choose **File → Export to JSON…** or search for **Export to JSON** with `Command+K` on macOS or `Ctrl+K` on Linux. For a rectangle, right-click inside it and choose **Export Selection to JSON…**. Press **Esc** to close the dialog. If a filter or scroll makes that selection unavailable, Quarry asks you to select the cells again. Wait for indexing and any filter to finish. On a compressed file, choose **Decompress Full File** first. Verify a speculative section boundary or stop Live Watch before exporting.

### Match an API example

Suppose you have this CSV in `orders.csv`. The leading zeros matter, and the last column is for internal use.

```csv
order_id,customer_name,ship_city,amount,paid,tags,private_note
00042,Ada,Oslo,19.95,true,fragile|gift,internal
00043,Noor,Lima,9.50,false,local|rush,internal
```

1. Copy one example record from the API documentation, such as the object below. Open **Match example → Paste JSON**. You can also save this example as `order-example.json` and use **Open JSON file…**.

   ```json
   {
     "orderId": "EXAMPLE",
     "customer": {"name": "Example", "address": {"city": "Example"}},
     "payment": {"amount": 0, "paid": false},
     "tags": ["example"]
   }
   ```

2. Quarry matches included headers and current JSON keys to the example. It tries full paths and then individual names, allowing spelling differences such as `order_id` and `orderId`. **Show unmatched** jumps to the first field that needs a choice. For `customer.address.city`, choose `ship_city`.
3. Check the **Type** column. The example supplies names, order and type hints. Only the CSV supplies data. **Apply mapping** includes just the matched columns. **Back** keeps the previous mapping.
4. Check the preview, choose **Check all** and then **Export…**. The first record now looks like this.

   ```json
   {
     "orderId": "00042",
     "customer": {"name": "Ada", "address": {"city": "Oslo"}},
     "payment": {"amount": 19.95, "paid": true},
     "tags": ["fragile", "gift"]
   }
   ```

Use one nonempty object or an array containing one object, up to 256 KiB. Each target field needs a distinct source column. An array of strings suggests **List**. Quarry keeps a valid custom separator or starts with `|`. An example `null` defaults to **String**. One input row produces one record.

### Choose individual keys or a whole JSON cell

Suppose the CSV contains a `customer` cell with `{"name":"Ada","privateNote":"internal"}` and a separate `customer.name` column. With `{"customer":{"name":""}}` as the example, Quarry uses the name column. If only some requested keys match, it asks you to choose a source for the rest.

**JSON** in the Type column means the entire cell will be copied, including extra keys on rows beyond the preview. Quarry can suggest this when no child matches and the cell already contains JSON. To request the whole cell intentionally, use `{"customer":{}}` as the example. Review the source and type before applying. **Check all** validates JSON syntax. It does not restrict keys to those in the example.

### Choose rows, keys and values

- **Scope** defaults to the filtered or current view when it differs from the whole file. It respects visible column order and includes committed cell edits and header renames, even before saving. **Whole file** uses all columns in file order and ignores the filter. **Selection** follows the selected cells. **Open section** stays within the verified section. Frozen preamble rows and the header are never data rows.
- **Output** offers an array of objects, an array of arrays, or a single object **Keyed by ID**. Headerless inputs start with arrays. If the first preview row contains your column names, close the dialog, choose **Format → Header → First row is header** and click **Reopen**. Map IDs remain text and must be present, nonblank and unique. You can uncheck the ID field to omit its copy inside each record. JSON supports compact output or 1–8 spaces of indentation. **JSON Lines** writes one compact record per line and excludes keyed maps. The desktop starts with JSON Lines for inputs at least 256 MiB when the scope exceeds 100 rows.
- **Fields** lets you search, include, reorder, rename and type columns. Search for `private_`, for example, then choose **Exclude** to remove every match across all pages. Clear the search to see the remaining fields. Click a value or key in the preview to find its field. Choose **Key style** for `camelCase` or `snake_case`. Select **Nest keys by separator** to turn `user.address.city` into a nested object. Otherwise dots stay literal. Use **Repair blank or duplicate keys** to assign distinct names, including missing parts of paths such as `.id` or `user..name`. Switching to **Arrays** discards an invalid nesting separator. **Skip unnamed** excludes columns whose source headers are blank or missing. This can happen when a preamble or later row has extra cells. Review the unchecked fields before exporting. Resolve a conflict like `user` and `user.name` by renaming one key.
- **Suggest types…** examines up to 1,000 rows of the included String fields. If suggestions are unavailable, check that at least one included field uses **String** and that the scope has data. Excluded columns keep their types when you toggle **Detect numbers and booleans**. Review the proposed rules and apply only the ones you want to enforce on later rows. **Detect numbers and booleans** uses **Auto** per cell instead. Strings are the default, so identifiers like `007` and long account numbers stay intact. Set a field explicitly to **String** to keep it as text.
- **Boolean** accepts `true` and `false` regardless of case. **JSON** validates an embedded JSON value and writes it directly. **List** splits on a literal separator and preserves empty items. If you exclude a list column, you can export the other fields without finishing its separator. **Null** always produces `null`.
- **Values** distinguishes an empty cell (default `""`) from a missing cell in a short row (default `null`). Object fields can also be omitted. Array positions always stay fixed. Enter each exact, case-sensitive null marker such as `N/A` and press Enter or **Add**. Without a marker, `NULL` stays text in string fields.

### Keep numbers and IDs intact

Choose **String** for IDs and exact decimals that your receiving application might round. **Integer** and **Number** preserve the original digits of valid numbers. A value like `1e400` would become infinity in many JSON readers. **Auto** keeps such values as text. **Number**, **Integer** and embedded **JSON** flag them during validation.

For JavaScript, turn on **Values → Protect JavaScript integers** or use `--safe-integers`. Auto then keeps integers beyond ±9,007,199,254,740,991 as strings. Numeric and embedded JSON fields report an error for those integers.

### Check, save and repeat

In narrow windows, **Preview & code** and **Edit mapping** switch between the two panels. Applying suggested types or an example brings you back to **Fields**. In a short window, scroll through the settings above the export buttons.

When you rename a key during a search, **Include** and **Exclude** count only current matches. Press Enter or leave the field to finish editing. If the key and source name no longer match, the row leaves the results. If **Copy** and **Export…** are disabled, choose **Check all** to locate missing fields or conflicting keys.

**Preview** shows up to 100 records within 256 KiB. **Copy sample** copies just those records. The estimate comes from the sample. **Check all** validates every row in the chosen scope and reports the exact output size on success. When a typed value fails, **Issues** shows the first problem for each of up to 20 columns. Use **Edit field** or copy the issue report. Data row numbers start at 1 before filtering.

**Copy JSON** or **Copy JSONL** copies the entire result up to 64 MiB. **Export…** validates as it writes and publishes a new UTF-8 file only after success. Choose a fresh name. **Cancel job** stops a running conversion. Export leaves the source and any unsaved edits in place.

**Save preset…** writes the mapping, value rules and expected headers to a local `.quarry-json.json` file. It omits sample rows and source paths. **Load preset…** checks the input column count, header spelling and order. If columns have moved, review the proposed matches and preview before choosing **Match by name**. New columns stay unchecked. A missing required field, duplicate name or blank header blocks a remap. Choose your scope and filter separately. Only share a preset if its header names, output keys and null markers are safe to share.

**TypeScript** and **Schema** describe the mapping, including optional and nullable fields. For JSON Lines they describe one record. **CLI** generates a shell command for a view that can be reproduced from disk. It uses the full input path, so you can paste it in a different directory. Save unsaved edits first. For a section, save it as a new file and open the copy. Review the command before sharing it, since it may contain paths and filter values.

### Convert from the terminal

These commands use the same `orders.csv` and `order-example.json` shown above. Run them in a fresh directory. The first command checks every row and saves the mapping.

```sh
quarry convert orders.csv --header first-row --pretty \
  --example order-example.json --bind customer.address.city=ship_city \
  --check --save-profile orders.quarry-json.json

quarry convert orders.csv --header first-row --profile orders.quarry-json.json --output orders.json
quarry convert orders.csv --header first-row --profile orders.quarry-json.json --schema > orders.schema.json
quarry convert orders.csv --header first-row --profile orders.quarry-json.json --typescript > orders.ts
quarry convert - --header first-row --profile orders.quarry-json.json --to ndjson --output - < orders.csv
```

To write the rules directly, use the header or a one-based position such as `'#3'`. With headers, `2` means the column named `2`. If that name disappears, the command fails. Quote names such as `'#'` and `'#Order'` so the shell passes them through. A hash followed only by digits always selects a position. If a column named `#2` is first, use `'#1'` to select it. Headerless files also accept bare numbers as positions. This command previews just three fields.

```sh
quarry convert orders.csv --header first-row --columns order_id,amount,tags \
  --rename order_id=orderId --type amount=number --split 'tags=|' --preview 2
```

- Both `--bind` and `--bind-path` require `--example FILE`. Use `--bind customer.name=display_name` for a nested key or `--bind customer=payload` for a whole JSON cell. Choose the parent or its children. You can bind several fields, but each path and source column can only be bound once.
- Use `--where` to filter, then `--offset` and `--limit` to select a range. An offset past the last match produces `[]`, `{}` for a keyed map or zero lines for JSON Lines.
- For a filename starting with a dash, put all options first and use `--` before the name, as in `quarry convert --check -- -orders.csv`. Both `quarry convert -h` and `quarry convert orders.csv --help` show the available options.
- Use `--skip-unnamed` to exclude columns with missing or blank source headers, or `--repair-keys` to include them with generated names.
- `--infer-types` proposes and enforces fixed column types. It keeps identifiers such as `customerIDNumber` as text. `--auto-types` decides per cell.
- With `--profile`, headers must match in order. Add `--match-headers` to accept reordered, unique, nonblank names with exactly the same spelling. New columns stay excluded, and missing unused columns are allowed. Use `--check --save-profile next-week.quarry-json.json` to validate and save the revised layout.
- The preset sets the format unless you pass `--to`. If a JSON preset conflicts with a `.ndjson` or `.jsonl` destination, choose `--to ndjson` for compact records or `--to json` to keep the JSON document. Without a preset, these extensions select JSON Lines. Other output names and stdout default to JSON.
- The CLI writes compact JSON by default. Use `--pretty` or `--indent 2` to match the desktop’s two-space indentation. Run `quarry convert --help` for all options.
- Give `--output` a path or `-` for standard output. If the output or preset filename starts with a dash, include the directory, as in `--output ./--check` or `--save-profile ./--progress`.

For standard input (`-`), Quarry makes a private temporary copy so it can index the entire input. Use `--max-input-bytes` to cap that copy, `--max-decompressed-bytes` to cap expansion, and `--temp-dir` to choose scratch storage. `--progress` writes to standard error. If the reader stops draining that stream, Quarry may skip messages so cancellation and cleanup can finish. Press `Ctrl+C` to interrupt. A pipe can contain partial output after a late error. Use a new output file for all-or-nothing publication.

### Bind keys with dots or equals signs

Use `--example FILE` with either binding option. Copy the path shown in **Match example**. With `{"person.name":"","person":{"name":""}}`, the first key contains a literal dot. The nested key appears as `person/name`. For CSV columns named `Literal` and `Nested`, pass `--bind person.name=Literal --bind person/name=Nested`. A dotted shorthand works when no exact path claims it and it identifies a single field.

`--bind PATH=COL` splits at the first equals sign. If the key itself contains `=`, give the path and column as separate arguments. For example, if `account.json` contains `{"account=id":""}`, this command maps the first column to the exact key `account=id`.

```sh
quarry convert orders.csv --header first-row --example account.json \
  --bind-path 'account=id' '#1' --preview 1
```

---

## Editing and reshaping data

### Edit cells and headers

#### Edit a cell

1. Double-click the cell, select it and press `Enter` or `F2`, choose **Edit → Edit Selected Cell…**, right-click → **Edit Cell…**, or click **Edit…** in the Cell Inspector.
2. Enter the new value in the editor. Newlines typed here are kept in the value. (Cells larger than 1 MiB cannot be edited inline.)
3. Click **Apply edit** to keep the edit, press `Tab` / `Shift+Tab` to commit and step to the adjacent cell, or click **Cancel** (`Escape`) to discard it.

The source file is not changed until you choose **File → Save** (`Command+S` on macOS, `Ctrl+S` on Linux).

#### Rename a header

1. Double-click the column header directly, right-click it → **Rename Column Header…**, or select the column in the numbered ruler and choose **Edit → Rename Selected Column Header…**.
2. Enter the new name and click **Rename** (or click **Cancel** / press `Escape`).

Header editing is available only when the file has a real, text-decodable header row (not on headerless files or bounded sections).

### Undo and redo changes

Use the toolbar’s **Undo** and **Redo** buttons, **Edit → Undo / Redo**, or press **`Command+Z` / `Command+Shift+Z`** on macOS (**`Ctrl+Z` / `Ctrl+Shift+Z`** on Linux) to reverse and reapply committed cell values, header names, and frozen preamble edits one at a time, including replacements in the current cell. Repeated changes to the same cell remain separate steps. Keeping an unchanged value or cancelling an editor does not create a step or clear Redo.

While typing in a text field, these shortcuts act on that field’s text; close the cell editor or header rename dialog before using document Undo or Redo. Document Undo/Redo is unavailable while a conflicting operation is active or after a source-file conflict, and structural Undo/Redo requires clearing any active filter first.

Whole-file structural operations retain one adjacent working version. For example, after editing a cell, sorting, and renaming a header, Undo restores the header, then undoes the sort, then undoes the earlier cell edit. Redo follows the opposite order. A new effective edit clears Redo. A second whole-file operation replaces the older adjacent version, so structural history is one level deep rather than unlimited.

Each retained document version holds up to **1,000** combined Undo and Redo entries and **16 MiB** of before-and-after text. Oldest entries are dropped when either limit would be exceeded. If a single edit’s payload exceeds 16 MiB, it clears that version’s history and cannot be undone. Individual edits store only the changed values without copying the file. Successful Save, Save As (followed by reopening the saved copy), Discard Changes, and opening or reopening a document reset history.

### Add rows and columns

Choose **Data → Insert Rows…** or **Data → Insert Columns…** (or right-click a row number / column header for **Insert Rows Above…**, **Insert Rows Below…**, **Insert Columns Before…**, or **Insert Columns After…**):

1. Set the one-based position and number to insert. Row positions count data rows (excluding headers and frozen preamble); column positions follow the numbered **file columns** (including hidden columns).
2. For a file with headers, optionally name the first new column. Additional new columns start blank and can be renamed later.
3. Click **Insert**. Progress and a **Cancel** button appear in the progress banner for large rewrites.
4. Edit new cells as usual, then choose **Save** or **Save As…**.

Insertion includes pending cell and header edits and leaves the saved source unchanged until Save. **Undo / Redo** reverses or reapplies the insertion using one-level structural history; **Discard Changes** restores the last opened or saved file. Wait for indexing and conflicting operations to finish, and clear filters first.

Rows are inserted in the current physical order (including any prior sort). After inserting columns, the grid resets view-only hiding and reordering to show all columns in file order. Inserting columns preserves late extra fields in ragged rows and pads short records with empty fields to the currently known width. Headerless files gain blank values without a header; header-only files support both operations. To start from an empty file, set **Format → Header → No header**, add a row (creating one blank column), then add columns. The 64 MiB record and 65,536-column limits apply.

### Delete rows

1. Click a numbered row gutter to select one data row.
2. `Shift+Click` another row number to select a range.
3. `Command+Click` on macOS, or `Ctrl+Click` on Linux, to add or remove separate rows.
4. Choose **Data → Delete Selected Rows** (or right-click the `#` gutter → **Delete Selected Rows**).

The row selection remains active while you scroll. Deletion creates an unsaved working version without altering the source until Save. Use **Undo** to restore the previous working version, or **Discard Changes** to return to the last opened or saved file. Clear any active filter before selecting or deleting rows so every selected number identifies a physical data row.

### Select columns

Column operations begin from the numbered ruler above the header names:

- Click a number to select one column.
- `Shift+Click` another number to select a visible range.
- `Command+Click` on macOS, or `Ctrl+Click` on Linux, to add or remove separate columns.
- Invoke operations from the **Data** menu (**Sort Rows…**, **Find & Remove Duplicates…**, **Clean Selected Columns…**, **Insert Columns…**, **Delete Selected Columns**, **Move Selected Columns…**, **Split Selected Column…**, **Combine Selected Columns…**), the toolbar (**Sort**, **Duplicates**, **Clean**), or the column header right-click menu.
- To dismiss a row or column dialog without applying changes, press `Escape` as soon as it opens or click **Cancel**.

Selected columns are highlighted in the ruler and down the grid.

### Clean up columns

Select one or more numbered file columns, then choose **Data → Clean Selected Columns…**, click **Clean** in the toolbar, or right-click a column header → **Clean Up Columns…**. You can also adjust which columns are checked directly inside the dialog. Clear any active filters first: cleanup applies to all data rows in the selected columns.

Choose one operation:

- **Trim leading/trailing whitespace:** removes surrounding Unicode whitespace, including spaces, tabs, non-breaking spaces, and line breaks. Internal spacing is unchanged.
- **Collapse repeated spaces:** replaces each run of two or more ordinary spaces with one space (`Los  Angeles` becomes `Los Angeles`). Tabs, line breaks, and special spaces are unchanged. Runs at the beginning or end become one space; run **Trim leading/trailing whitespace** to remove edge spaces completely.
- **Convert to UPPERCASE** and **Convert to lowercase:** use Unicode case conversion without language inference or transliteration.
- **Fill empty cells:** fills existing zero-length fields with the entered replacement value. Whitespace-only cells and missing fields in short ragged rows are unchanged; run **Trim leading/trailing whitespace** first if you want whitespace-only cells filled too.

**Clean** includes pending cell edits and leaves headers, frozen preamble rows, other columns, row order, and each row’s field count intact. The footer reports the exact number of changed cells after completion. The result stays unsaved until **Save** or **Save As…**, with standard one-level structural Undo/Redo. Text cleanup fails explicitly on invalid UTF-8 in selected values, and output size / storage limits remain enforced.

### Split columns

Use **Data → Split Selected Column…** to replace one column with multiple columns based on an exact literal separator:

1. Select one numbered column (or choose it from the column picker).
2. Choose **Data → Split Selected Column…** (or right-click the column header → **Split Selected Column…**).
3. Enter a non-empty literal **Separator** (such as `@`, `,`, or `|`) and click **Split**.

Quarry first scans the data to determine the required output width (prompting with a **Continue Split** banner if a large temporary working copy is needed), then returns the result to the editable grid as an unsaved change.

### Combine columns

Use **Data → Combine Selected Columns…** to replace two or more columns with one column:

1. Select at least two numbered columns (or check them in the dialog in the order you want them joined).
2. Choose **Data → Combine Selected Columns…** (or right-click a column header → **Combine Selected Columns…**).
3. Enter an optional literal **Separator** (such as a space, comma, or hyphen; leave blank to concatenate directly), check the numbered selection order (`[#1]`, `[#2]`, …) and order preview in the dialog, and click **Combine**.

Values are combined in the **numbered selection order** shown in the dialog (for example, checking column C then column A with separator `-` produces `C-A`). The combined column is placed at the earliest selected file-column position and takes its header from the first selected column. The completed result is an unsaved working change.

### Move or delete columns

#### Move columns

1. Select one or more numbered columns (or check them inside the dialog).
2. Choose **Data → Move Selected Columns…** (or right-click a column header → **Move Selected Columns…**).
3. Enter the one-based **Destination position** where the selected block should begin and click **Move**.

#### Delete columns

1. Select one or more numbered columns.
2. Choose **Data → Delete Selected Columns** (or right-click a column header → **Delete Selected Columns**).

At least one column must remain. Both operations modify the working version (not the file on disk until Save) and automatically remap surviving pinned columns. For view-only reordering or hiding, use the **Columns** popover instead.

### Find and remove duplicates

Compare either selected columns or **whole rows**:

1. Optionally select the numbered columns that define a duplicate (`Command+Click` / `Ctrl+Click` to add columns, `Shift+Click` for a range).
2. Choose **Data → Find & Remove Duplicates…**, click **Duplicates** in the toolbar, or right-click a column header → **Find Duplicates…**.
3. Check **Compare all fields (whole row)** or check the specific columns to compare, set **Match case** if ASCII uppercase and lowercase must match separately, then click **Find Duplicates**.
4. Review the extra-row, unique-row, and total-row counts in the preview banner above the grid (counts are formatted with thousands separators, for example `1,450 extra duplicate rows (1,050 unique of 2,500 total)`). The first occurrence of each matching group is kept.
5. Click **Remove Duplicates** to apply the result, or **Cancel** to keep the document unchanged.

Every selected column must match. Values are compared as decoded text bytes, so quoted and unquoted forms of the same value match. When comparing **selected columns**, blank and missing fields match each other; when using **Compare all fields (whole row)**, field count is also compared (so `a` and `a,` are distinct whole rows, even though column 2 compares equal when only column 2 is selected). Spaces are significant and numeric-looking values remain text (`1`, `1.0`, and ` 1` differ). Matching ignores ASCII letter case by default; non-ASCII bytes always compare exactly.

Removal keeps the first occurrence in the current row order (including any previous Sort, Reverse, or Shuffle) and preserves headers, frozen preamble rows, and unsaved cell edits. Clear any active filter before starting. Finding duplicates uses Quarry’s multi-threaded engine with bounded memory (spilling to temporary disk only when needed). Click **Cancel** in the progress banner during the scan to abort cleanly. The applied result is an unsaved working version supporting **Undo**, **Redo**, **Save**, **Save As…**, and **Discard Changes**.

### Sort rows

Sort whole rows by one column or by up to **16 columns** in priority order (for example, by **Account**, then **Date** newest first, then **Amount** largest first). Each additional level breaks ties from the levels above it.

1. Optionally select a numbered column to prefill the first sort level, then choose **Data → Sort Rows…**, click **Sort** in the toolbar, or right-click a column header → **Sort Rows…**.
2. Choose a comparison mode:
   - **Text** (default): alphabetical text order (`1, 10, 2`).
   - **Number**: exact numeric order (`1, 2, 10`), without floating-point rounding.
   - **Natural**: human-friendly alphanumeric order (`item2, item10`).
   - **Date / Time**: chronological order using an explicit format (select a format or click one of Quarry’s sampled format suggestion chips).
   - **Reverse Rows**: puts the last data row first and the first data row last (single-level whole-row mode without a direction).
   - **Shuffle Rows**: randomly reorders all data rows; each run generates a fresh shuffle and preserves duplicate rows as separate records (single-level whole-row mode without a direction).
   - *(CLI only — `quarry sort-save-as`)* **Character count** (`--mode characters`, Unicode scalar values) and **Word count** (`--mode words`, nonempty Unicode whitespace-separated groups).
3. Choose **Ascending** / **Descending** for Text, Number, and Natural levels, or **Oldest Date First** / **Newest Date First** (dates) and **Earliest First** / **Latest First** (timestamps) for Date / Time levels.
4. For **Text** and **Natural** levels, leave **Match case** off to ignore ASCII letter case, or turn it on for exact case ordering. In the desktop dialog, **Match case** applies across all Text and Natural levels in the plan.
5. Click **+ Add sort level** for each tie-breaker (up to 16 distinct columns; duplicate columns must be changed or removed before sorting).
6. Review the temporary-disk allowance, then click **Sort**.

While sorting runs, the progress banner tracks preparation, sorting, and merging (click **Cancel** in the banner to abort cleanly). Quarry reuses the completed index’s row count and builds the new row-location index while writing the sorted output so the sorted grid opens ready without a separate indexing pass (if the filesystem or output cannot reuse that index, Quarry falls back to a fresh indexing pass).

**Comparison & error rules:**

- **Number:** Compares signed integers and dot decimals exactly, including values too large for floating-point arithmetic, and scientific notation (`1.25e3`) with exponents from `-1,000,000` to `1,000,000`. Surrounding ASCII whitespace is ignored; original cell text is preserved. Empty, whitespace-only, and missing values sort first ascending and last descending. Other text, currency symbols, grouping commas, `NaN`, and infinity stop the sort with an error identifying the data row and column, leaving the document unchanged.
- **Character count & Word count (CLI):** Require valid UTF-8 in the selected column; invalid UTF-8 stops the sort with the data row and column identified. Empty and missing cells count as zero, and whitespace-only cells have zero words while still counting characters.
- **Stability & headers:** Every mode keeps the header and frozen preamble rows fixed and includes unsaved edits. Rows that compare equal at every level keep their original relative order (including equivalent numbers such as `2`, `02`, and `2.00`). Missing fields sort as empty cells.
- **History:** The sorted grid is an unsaved working version; you can edit it, undo the entire multi-level sort in one step, save it, or discard it.

#### Date and time formats

Choose **Date / Time**, then select the matching format (or click a suggested format chip in the dialog):

| Format | Example | Interpretation |
|---|---|---|
| `YYYY-MM-DD` | `2026-03-04` | March 4, 2026 |
| `M/D/YYYY` | `3/4/2026` or `03/04/2026` | March 4, 2026 |
| `D/M/YYYY` | `3/4/2026` or `03/04/2026` | April 3, 2026 |
| `YYYY-MM-DD HH:MM:SS (no timezone)` | `2026-03-04 09:30:00` | Compare clock values without applying a timezone; uppercase `T` may replace the space |
| `RFC 3339 (with timezone)` | `2026-03-04T09:30:00+02:00` | Compare UTC instants; uppercase `Z` means UTC |

Dates require four-digit Gregorian years **0001–9999**. Slash-separated dates accept one or two digits for month and day, even when padding varies within a column. Hyphen-separated dates require two-digit months and days. Timestamps require two-digit hours, minutes, and seconds and may include **1–9 fractional-second digits** (`.125` through `.000000001`). RFC 3339 uses uppercase `T` and `Z`, or a signed `HH:MM` offset within `23:59`. Leap seconds, unknown offset `-00:00`, timezone names, and mixed date formats are unsupported. Quarry never guesses date order or applies the machine timezone.

Blank, missing, or ASCII-whitespace-only cells sort first in oldest/earliest order and last in newest/latest order. A nonblank value that does not match the selected format stops the sort and identifies its one-based data row and column while leaving the document intact.

For reproducible CLI sorting and format sampling:

```sh
quarry suggest-date-format input.csv --column 2 --header first-row
quarry sort-save-as input.csv dates.csv --column 2 --order asc \
  --mode date --date-format mdy --header first-row
```

---

## Viewing, themes, and customization

### Manage visible and pinned columns

Click **Columns** in the toolbar (or choose **View → Columns…**) to customize the table view without modifying the CSV:

- **Search:** Use **Search columns** to filter by column name or original one-based file number.
- **Ragged width discovery:** While indexing runs in the background, wider rows discovered later automatically add columns to the grid (up to column 65,536) without losing your scroll position, edits, column order, or hidden columns.
- **Show / hide:** Uncheck a column to hide it, or check it to show it.
- **Pin columns left (up to 8):** Click **Pin** next to any shown column (or right-click a column header → **Pin Column Left**, choose **View → Pin Selected Column Left**, or use the Command Palette) to keep up to **8** columns fixed to the left edge while scrolling wide tables. Hiding a pinned column automatically unpins it, and **Move Selected Columns…** / **Delete Selected Columns** remap surviving pins automatically. Click **Unpin All** (or **View → Unpin All Columns**) to clear all pins.
- **Reorder:** Use **↑** and **↓** next to a column to change its display order while keeping its original file-column number visible.
- **Auto-fit & Reset:** Click **Auto-fit columns** to fit every shown column to its header and currently loaded cell values, or click **Reset** to restore default visibility, order, and pins. Click **Done** or press `Escape` to close.

View-only column choices never mark a document dirty and do not alter what **Save** writes. To persist a reordered layout to a new CSV, choose **Save As…** (reordering alone enables **Save As…**; the saved copy uses the current display order and includes all columns, even hidden ones).

### Freeze header preamble rows

When a CSV begins with report metadata or title rows above the column headers, open the **Format** popover in the toolbar, choose **Header offset** (`0` to `15` preamble rows with a header row, or up to `16` total frozen rows with **No header**), and click **Reopen**:

- Preamble rows stay frozen in a synchronized band (`H1`, `H2`, …) above the column header while you scroll horizontally or vertically.
- Frozen header rows are excluded from **Sort Rows…**, **Filters**, **Find & Remove Duplicates…**, **Find / Replace**, Live Watch data rows, and data-row operations.
- Double-click any cell in the frozen preamble band to edit it. Edits count as header edits, support **Undo / Redo**, mark the tab unsaved, and persist on **Save**, **Save As…**, and **Split File…** (when headers are included).

### Wrap long cells (Adaptive Word Wrap)

Toggle view-only 2-line cell wrapping with **View → Word Wrap**, the toolbar **Wrap** button, the Command Palette (**Toggle Word Wrap**), or **`Option+Z`** (macOS) / **`Alt+Z`** (Linux) while the grid has focus:

- Wrapped rows expand uniformly to show up to **2 lines** per cell with a trailing ellipsis on overflow, preserving Quarry’s O(1) row-based scrolling and keeping your top visible row anchored on toggle. Full cell values stay intact in Copy, Cell Inspector, and inline editing.
- Wrapping is strictly view-only and never marks a document dirty. Per-cell (`4 KiB`) and per-frame (`128 KiB`) layout budgets keep navigation responsive even on multi-megabyte single-line fields.
- **Adaptive 300 MB auto-disable:** When Word Wrap is enabled globally, files (or sections) larger than **300 MB** automatically scale back to single-line rows (**Wrap: Auto-off**). Click **Wrap: Auto-off** to override word wrap on for that tab, or adjust the threshold (in MB, `0` to disable auto-scale-back, up to `100,000 MB`) under **File → Temporary Storage…**.

### Semantic value tinting and Focus Mode

- **Semantic Value Tinting:** Off by default and persisted across launches. Toggle via **View → Semantic Value Tinting**, the toolbar **Tint** button, or the Command Palette (**Toggle Semantic Value Tinting**). Numbers, booleans, ISO/date/time timestamps, and literal `NULL` strings receive subtle, WCAG AA high-contrast foreground tints without shifting alignment. Screen-reader labels distinguish absent cells, empty cells, and literal `NULL` values.
- **Focus Mode:** Press **`Command+Shift+Enter`** (macOS), **`Ctrl+Shift+Enter`** (Linux), or **`F11`** — or choose **View → Focus Mode** or click **Focus** in the toolbar — to hide the menu bar, tab bar, toolbar, non-critical banners, and status bar (closing Find, Query, and Cell Inspector panels on entry) and compact column headers so data rows fill at least 95% of drawable height on standard tables with no frozen preamble rows or active confirmation/error banners. Frozen preamble rows, pending confirmation banners (such as duplicate preview or split confirmation), and critical operation errors remain visible. Press the shortcut again, click the floating **Exit Focus** button in the top-right corner, or uncheck **View → Focus Mode** to exit.

### Choose a theme (System, Light, Dark, Omarchy, Custom TOML)

Open **View → Theme** (or run a `Theme:` command in the Command Palette) and choose:

- **System:** follows your macOS or Linux system appearance automatically.
- **Light:** warm paper neutrals with brand amber selection and focus accents.
- **Dark:** WCAG AA slate dark palette with brand amber accents.
- **Omarchy:** live local theme sync on Omarchy Linux via kernel `inotify` (automatically reloads immediately when you switch Omarchy themes; if no usable Omarchy theme is present, Quarry falls back to your system appearance—Light or Dark).
- **Custom Themes…** (`Theme: Custom Themes…` in the Command Palette): load, import, and switch local lowercase `.toml` themes stored in:
  - **macOS / Linux:** `$XDG_CONFIG_HOME/quarry/themes/` (when `XDG_CONFIG_HOME` is an absolute path), otherwise `~/.config/quarry/themes/`.
  - **Windows:** `%APPDATA%\quarry\themes\`.

In the **Custom Themes** dialog, click **Create Sample Theme** to write `tokyo-night.toml`, **Import .toml…** to validate and copy an external file without overwriting existing themes, or **Reload** after editing a `.toml` file on disk. Every custom theme is checked for valid UTF-8, `<= 64 KiB` size, strict non-symlink directory containment, and WCAG AA contrast (`>= 4.5:1`) across all text, control, and semantic roles. A rejected import keeps your current theme and reports the error; an invalid or low-contrast selected custom theme displays a warning and falls back to **Light**.

Example minimal custom theme (`my-theme.toml`):

```toml
name = "My Custom Theme"
appearance = "dark" # optional: "light" or "dark"

[colors]
canvas = "#1a1b26" # required (alias: background)
text = "#c0caf5"   # required (alias: foreground)
accent = "#7aa2f7" # optional; omitted roles are derived with >= 4.5:1 contrast
```

Your selected theme is saved locally and restored on next launch.

### Customize keybindings (`keymap.toml`)

Customize desktop shortcuts in a single local TOML file while staying completely offline:

- **macOS / Linux:** `$XDG_CONFIG_HOME/quarry/keymap.toml` (when `XDG_CONFIG_HOME` is an absolute path), otherwise `~/.config/quarry/keymap.toml`.
- **Windows:** `%APPDATA%\quarry\keymap.toml`.

Open **View → Keybindings…** (or run **Keybindings: Customize Keymap…** from the Command Palette) to inspect every customizable action, its TOML key, and its active shortcut:

1. Click **Create Sample Keymap** to generate a commented starter `keymap.toml` (existing files are never overwritten), or click **Copy Path** to copy the file path to your clipboard so you can open it in your editor.
2. Add overrides under `[bindings]` (up to 4 chords per action), then click **Reload** (or restart Quarry). Keyboard shortcuts, native menu key equivalents, Focus Mode/empty-window hints, and Command Palette shortcut hints update immediately.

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
- `Quit Quarry` (`Command+Q` / `Ctrl+Q`), OS-reserved shortcuts (`Command+H`, `Command+M`, `Command+Tab`, `Command+Space`, `Alt+F4`, `Alt+Tab`, `Ctrl+Alt+Delete`, etc.), and standard text-input editing chords for global/window-scoped actions cannot be hijacked.
- Unmodified printable keys are rejected so typing in the grid and inputs is never broken; function keys `F1`–`F12` may be bound without modifiers.
- If `keymap.toml` has a syntax error, unknown action, OS-reserved chord, or duplicate chord across two active actions, Quarry safely falls back to platform defaults and displays an actionable warning banner and dialog diagnostic.

---

## Saving, storage, recovery, and updates

### Save, Save As, and discard

Use the **File** menu (or the **Save** / **Save As…** buttons on the right side of the toolbar) to manage saving and discarding edits. An accent dot on the document’s tab and the unsaved indicator in the footer identify unsaved work.

On macOS and Linux, newly created CSV copies, exports, and recovery files are readable and writable only by your account (`0600`). Saving over an existing file preserves that file’s permissions. Unfinished output stays private until it is atomically published.

- **Save (`Command+S` / `Ctrl+S`):** safely replaces the current file (or splices back into the parent file for a `Verified` section) after the complete write succeeds. Click **Cancel** in the status bar while a save is running to abort before replacement.
- **Save As… (`Command+Shift+S` / `Ctrl+Shift+S`):** writes to a new unused path, preserves the previous source, and opens the saved copy after success. It applies the column order set in **Columns…**, includes hidden columns and all rows (even when a filter is active), and includes any cell, header, or structural edits. Reordering columns alone is enough to enable it. Use **Export Filtered…** to save only matching rows instead.
- **Save As UTF-8…:** creates a Unicode copy of a non-UTF-8 file, including current changes, without changing the source.
- **Reload from Disk (`Command+R` / `Ctrl+R`):** rereads the current path with the applied format. Settings on **Auto** are detected again. Use **Format → Reopen** when changing delimiter, header, header offset, or encoding.
- **Discard Changes:** restores the last opened or saved file and removes all unsaved cell, header, Replace All, Split, Combine, Move, Delete, Duplicate removal, and Sort changes.

If you close a modified tab or window, Quarry prompts with **Keep Editing**, **Discard**, and **Save** (or **Save As…** for a speculative section). Quarry refuses to overwrite an existing Save As destination and detects when the source file changes outside Quarry, prompting you to review and reload rather than silently overwriting the external update.

### Temporary storage, index cache, and free space

Choose **File → Temporary Storage…** or run **Temporary Storage…** from the Command Palette. Press `Escape` or click **Done** to close **Temporary Storage & Index Cache**.

- **Temporary folder:** View the current scratch folder, free disk space, and retained working file size. Click **Choose Folder…** to pick a persisted writable directory on a drive with enough free space, or **Reset to Default** to restore the platform default. *(On Linux, when `TMPDIR` is unset and `/tmp` is mounted on RAM-backed `tmpfs` or `ramfs`, Quarry defaults to private disk-backed `$XDG_CACHE_HOME/quarry/tmp` / `~/.cache/quarry/tmp`.)*
- **Out-of-core memory budgets:** Background Sort and Duplicate scans use an adaptive `300 MB` engine memory budget (scaled down on lower-RAM machines) before spilling to temporary disk; **Join Files…** uses its own `512 MiB` default join budget (with separate run/group spill budgets). These are per-engine work budgets rather than a hard total process-RAM cap.
- **Persistent sidecar index cache:** Check or uncheck **Enable persistent sidecar index cache for faster reopens**, or click **Clear Index Cache** to reclaim cached space immediately. The cache uses owner-only permissions (`0700`/`0600`) with a 256 MiB LRU cap and stores only structural row/byte offsets, file identity, and content hashes—never filenames, headers, or cell values—so large unchanged files reopen in milliseconds.
- **Zstandard content checksums:** Check **Require Zstandard (.zst) content checksums when opening** to reject checksum-free `.zst` frames. When unchecked (the default), checksum-free frames open read-only and display **Integrity: structural only (no checksum)**.
- **Adaptive word wrap auto-disable threshold:** Configure the file-size threshold in MB (default `300 MB`, `0` to never auto-disable, up to `100,000 MB`) and click **Apply**.

Temporary data must stay private; if a chosen folder cannot enforce owner-private permissions, choose another folder or click **Reset to Default**. New working versions, sort runs, join partitions, `.gz`/`.zst` decompressed copies, and duplicate-search runs use the chosen folder. Changing the folder does not move existing working versions or Undo/Redo files (keep their drive connected). Quarry cleans up temporary files automatically on Save, Save As, Discard, tab close, or normal shutdown.

**Save**, **Save As…**, and filtered exports always stage their output beside the destination volume so publication stays atomic. Cancelled or failed operations remove unpublished output and never publish a partial file.

In the CLI, `--temp-dir DIRECTORY` sets the scratch folder for `sort-save-as`, `duplicates`, and `.gz`/`.zst` decompression, `--no-index-cache` and `--index-cache-dir DIRECTORY` control index caching on `open`/`viewport`/`search`, and `quarry clear-index-cache [--index-cache-dir DIRECTORY]` clears cached indexes.

### Inspecting file issues and creating recovery copies

Choose **File → Inspect File & Recovery…** (or click **Inspect…** from an error banner). Inspect the current document—including unsaved cell and header edits—or click **Choose File…** to examine a saved file (including `.gz` and `.zst` files). Click **Inspect** to start the scan (or **Cancel Job** to stop early).

#### Reading scan results

Check the status next to the byte count before creating a recovery copy. For `.gz` and `.zst` files, the count and source offsets refer to the decompressed data.

- **Complete** means the scan finished. Only complete scans can offer records for omission.
- **Stopped** means Quarry encountered a problem it could not scan past. It selects the cause first, even if the report already has 1,000 findings. A missing closing quote can stop a scan at the very last byte.
- **Cancelled** means the scan ended early at your request. Run **Inspect** again to check the whole file.

Select a finding to see its location, explanation and advice. When the source location is available, the preview scrolls to the highlighted text between **⟦** and **⟧**. **⟦EOF⟧** marks the end of the file. You can scroll through the surrounding text without changing the selection.

**Jump to Row** closes the dialog and takes you to the affected row when Quarry can locate it in a document in this window. To try different settings on a saved file, choose the delimiter, header and encoding, then click **Inspect** again.

Uneven rows are informational. Valid quoted multiline values and empty fields are allowed. An incomplete encoded code unit can make later boundaries uncertain, while invalid UTF-16 characters with intact two-byte alignment allow inspection to continue. Source byte offsets start at zero and include any encoding BOM. Unsaved values have no original byte position.

The report keeps up to **1,000** detailed findings and **8 KiB** of source context per preview. The totals include all findings. Inspection enforces the 64 MiB record and 65,536-field limits.

#### Creating a recovery copy

1. Check the eligible findings you want to omit (or click **Select All Eligible**). Multiple findings on one record represent a single record removal.
2. Click **Create Recovery Copy…** and choose a new destination path.
3. After validation succeeds, click **Open Recovery Copy** to open the result in a new tab. The original stays unchanged.

The original document and its unsaved changes remain intact. Retained records keep their values, encoding, BOM, and line endings. Headers and records with uncertain boundaries cannot be omitted. A recovery copy is never published if retained data still has a blocking problem, the source changes, validation fails, or you cancel; an existing destination is never overwritten. Quarry never guesses quote repairs, replaces invalid bytes, or normalizes uneven rows automatically.

In the CLI:

```sh
quarry inspect input.csv --encoding utf8 --header first-row --details
quarry inspect input.csv --header first-row --omit-findings 2,5 --output recovered.csv
```

Finding numbers refer to the report produced by that invocation. `--details` includes the bounded source preview. A partial inspection or unresolved blocking issue returns a non-zero exit status.

### In-app updates (opt-in, zero telemetry)

Quarry collects **zero telemetry** and stays **completely offline on first launch**—no automatic network requests ever occur until you explicitly opt in or manually check for updates.

- **One-time opt-in prompt (2nd launch):** On the second launch of an official packaged installation (macOS `.app` bundle, Linux `.deb`, Arch/Omarchy package, or Linux release archive), Quarry asks once whether you want automatic update checks (**Don’t Check** or **Check Automatically**). Source/dev builds never prompt or check automatically unless you trigger a manual check.
- **Manual check & settings:** Choose **Quarry → Check for Updates…** or **Quarry → Update Settings…** (both are also available in the Command Palette). Inside **Update Settings**, you can view your installed version and install type, toggle **Check for updates automatically** (rate-limited to at most once every 24 hours), toggle **Include beta releases** (defaults on when running a beta build, off on stable releases), or click **Check Now**.
- **Privacy & cryptographic verification:** Update checks send `User-Agent: Quarry` with zero device, hardware, or file identifiers and fetch only Ed25519-signed static feeds from `https://updates.quarrycsv.com/`.
- **macOS (Sparkle 2):** Packaged `.app` bundles use Sparkle 2 (`appcast.xml`) with EdDSA + Apple Developer ID signature verification, embedded release notes, and atomic replacement. **Unsaved-edit relaunch protection** automatically postpones relaunch if any tab has unsaved edits or an active disk write—handing control back to Quarry’s Save/Discard review flow and preserving your edits across **Keep Editing** and retry.
- **Linux (signed banner + SHA-256 command):** Linux installs verify `latest.json` + `latest.json.sig` with RFC 8032 Ed25519 using the system `curl` or `wget` binary (adding zero HTTP/TLS crates to Quarry). When a newer release is verified, Quarry displays a non-blocking top banner with **Download**, **Release Notes** (shown whenever **Download** points directly to an installer asset rather than the release page), an install-method-specific **Copy Update Command** when available (verifying the signed SHA-256 digest before installing `.deb` or `.tar.gz` packages, or providing `yay -Syu quarry-bin` for Arch/Omarchy installs), and **Dismiss** (remembered per version).
- **Preferences location:** Saved privately in `~/Library/Application Support/Quarry/update-preferences` on macOS, `$XDG_CONFIG_HOME/quarry/update-preferences` (or `~/.config/quarry/update-preferences`) on Linux, and `%APPDATA%\Quarry\update-preferences` on Windows.

### Version and feedback

Choose **Quarry → About Quarry** to view Quarry’s version, build number, Git revision, source status, platform/architecture, and privacy summary (click **Copy Build Details** when filing an issue). Packaged macOS `.app` bundles read release metadata from `Info.plist`; Linux and unpackaged source builds display the Cargo package version.

To report a bug or request a feature, open an issue on [GitHub Issues](https://github.com/danchamorro/quarry/issues). Include your Quarry version/commit, OS and architecture (plus Wayland/Hyprland/GNOME details on Linux/Omarchy), reproduction steps, and expected vs. actual results. Use a small synthetic example and never upload private data.

---

## Use the CLI

The Linux `.deb` package and `.tar.gz` installer install both the desktop app (`quarry-gpui`) and the `quarry` CLI binary. On macOS, build the CLI using the [source instructions](../README.md#build-from-source) (and use the path to that binary if it is outside your shell’s `PATH`).

### Quick examples

```sh
# Preview the first 10 rows without waiting for full indexing
quarry open orders.csv --rows 10 --no-wait

# Literal or bounded regex search
quarry search orders.csv --query "pending" --ignore-case
quarry search orders.csv --regex --query '^ERR-\d+$'

# Filter and export using a --where expression (original file stays intact)
quarry export orders.csv --header first-row --where 'total >= 100' --output large-orders.csv

# Sort by date after checking suggested date formats
quarry suggest-date-format orders.csv --column 2 --header first-row
quarry sort-save-as orders.csv sorted.csv --column 2 --order asc --mode date --date-format ymd --header first-row

# Count or remove duplicates across selected columns or whole rows
quarry duplicates orders.csv --columns 1,2 --header first-row
quarry duplicates orders.csv --all-fields --header first-row --output unique.csv
```

### Subcommand summary

| Command | Purpose & key flags |
|---|---|
| `quarry open <FILE>` | Open/index a file and print rows or metrics (`--rows`, `--delimiter`, `--jump`, `--jump-count`, `--no-wait`, `--metrics-only`, `--threads`, `--no-index-cache`, `--index-cache-dir`) |
| `quarry inspect <FILE>` | Validate structure/encoding and optionally write a recovery copy (`--delimiter`, `--header`, `--details`, `--omit-findings 1,2 --output FILE`) |
| `quarry viewport <FILE>` | Benchmark or exercise viewport reads (`--iterations`, `--rows`, `--seed`, `--live`, `--interval-ms`, `--chunk-bytes`, `--no-index-cache`, `--index-cache-dir`) |
| `quarry search <FILE>` | Find first match (`--query PATTERN`, `--regex`, `--ignore-case`, `--start-row`, `--start-column`, `--threads`, `--no-index-cache`, `--index-cache-dir`) |
| `quarry filter <FILE>` | Count and sample matching rows (`--where EXPR` or `--column N --operator contains\|equals\|not-equals\|regex\|gt\|gte\|lt\|lte\|between --value V [--upper-bound U] [--and ...]`, `--ignore-case`, `--delimiter`, `--header`, `--threads`) |
| `quarry export <FILE> --output FILE` | Export matching rows to a new uncompressed file (same filter flags as `filter`) |
| `quarry convert <FILE>` | [Convert CSV to JSON or JSON Lines](#convert-csv-to-json-or-json-lines), or use `-` for standard input (`--example`, `--bind`, `--bind-path`, `--profile`, `--preview`, `--check`, `--output`, `--typescript`, `--schema`) |
| `quarry edit-save-as <FILE> --output FILE` | Apply one or more `--edit DATA_ROW COLUMN VALUE` cell edits into a new copy (`--threads`) |
| `quarry convert-utf8 <FILE> --output FILE` | Convert a legacy, `.gz`, or `.zst` input to UTF-8 with optional `--edit` overrides (`--encoding`, `--threads`, `--require-checksum`) |
| `quarry replace-all-save-as <FILE> --output FILE` | Literal whole-file replacement (`--query LITERAL`, `--replacement LITERAL`, `--threads`) |
| `quarry transform-save-as <FILE> --output FILE` | Split or combine columns (`--split COL SEP COUNT`, `--split-auto COL SEP`, or `--join COLS SEP`, optional `--output-header NAME`, `--threads`) |
| `quarry sort-save-as <SRC> <DST>` | Multi-threaded external sort (`--column N --order asc\|desc` or `--mode shuffle\|reverse`, `--mode text\|natural\|number\|date\|characters\|words\|shuffle\|reverse`, `--ignore-case` for `text`/`natural` only, `--date-format ymd\|mdy\|dmy\|datetime\|rfc3339`, `--seed`, `--delimiter`, `--header`, `--temp-dir`, `--threads`, `--memory-budget`) |
| `quarry suggest-date-format <FILE>` | Sample bounded rows/bytes to suggest matching date formats (`--column N`, `--max-rows`, `--max-bytes`, `--delimiter`, `--header`) |
| `quarry duplicates <FILE>` | Count duplicates by default, or remove them with `--output FILE` (`--columns 1,2` or `--all-fields`, `--match-case`, `--delimiter`, `--header`, `--temp-dir`, `--threads`, `--memory-budget`) |
| `quarry combine (<FILE>... \| --folder DIR)` | Validate inputs and print exclusions/schema drift, or write a new combined file with `--output FILE` (`--glob '*.csv'`, `--max-depth 0..16`, `--mode strict\|align-by-header`, `--header-match exact\|normalized`, `--header first-row\|none`, `--source-file-column`, `--source-file-column-name NAME`, `--sort-natural`, `--delimiter`, `--encoding`) |
| `quarry format-profile list\|show\|save\|delete` | Manage [saved format settings](#save-format-settings-as-a-profile) shared with the desktop app (`save NAME` with `--delimiter`, `--header`, `--header-offset`, `--encoding`, and `--replace` to overwrite) |
| `quarry clear-index-cache` | Remove persistent sidecar index cache files (`--index-cache-dir DIRECTORY`) |
| `quarry generate` | Generate synthetic delimited test fixtures (`--size`, `--columns`, `--delimiter`, `--output FILE`, `--seed`) |
| `quarry --version` / `-V` / `version` | Print the installed CLI version |
| `quarry --help` / `-h` / `help` | Print full command usage and flags |

**Common CLI options:**

- `--delimiter auto|tab|CHAR`, `--header auto|first-row|none`, `--header-offset N`, and `--encoding auto|utf8|utf16le|utf16be|windows1252|latin1` say how to read the input. They work on all file-reading commands (`generate` takes only `--delimiter`). Encodings also accept hyphenated aliases such as `utf-8`, `utf-16le`, `windows-1252`, and `iso-8859-1`. `inspect` and `combine` cannot skip preamble rows and refuse a `--header-offset` above `0`. `combine` accepts `--header first-row` or `none`.
- `--format-profile NAME` reads those settings from a [saved profile](#save-format-settings-as-a-profile). Options on the command line take priority.
- `--threads N` sets worker count on parallel commands (defaults to available CPU parallelism minus 1, clamped to `1`–`64` workers).
- `--memory-budget SIZE` accepts byte counts or size suffixes (`512MB`, `512MiB`, `1.5GB`) on `sort-save-as` and `duplicates`.
- `--temp-dir DIRECTORY`, `--max-decompressed-bytes SIZE`, and `--require-checksum` control temporary `.gz`/`.zst` decompression on `open`, `inspect`, `viewport`, `search`, `filter`, `export`, `convert`, `suggest-date-format`, and `convert-utf8`. Outputs are always uncompressed and must not end in `.gz`, `.tgz`, `.zst`, `.zstd`, or `.tzst`.

See [Filter expressions (Query Bar & CLI `--where`)](#filter-expressions-query-bar--cli---where) for quoting header names, matching text, and combining rules.

---

## Mouse and keyboard reference

All customizable desktop shortcuts below can be remapped via [Customize keybindings (`keymap.toml`)](#customize-keybindings-keymaptoml).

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
| Open Command Palette | `Command+K` | `Ctrl+K` |
| Go to row or column | `Command+L` | `Ctrl+L` |
| Jump to a data row (toolbar) | `Enter` in **Row**, or click **Go** | `Enter` in **Row**, or click **Go** |
| Move cell cursor | Arrow keys, `Home`/`End`, `Command+Arrows` | Arrow keys, `Home`/`End`, `Ctrl+Arrows`, `Ctrl+Home`/`End` |
| Move by one page | `Page Up` / `Page Down` | `Page Up` / `Page Down` |
| Scroll horizontally | Trackpad or `Shift+Scroll` | Trackpad or `Shift+Scroll` |
| Quick-open Filter Query Bar | `/` (grid focused) or `Command+Shift+F` | `/` (grid focused) or `Ctrl+Shift+F` |
| Open Cell Inspector | `Command+I` | `Ctrl+I` |
| Select a rectangular cell range | `Shift+Arrow`, `Shift+Home/End`, `Shift+Click` | `Shift+Arrow`, `Shift+Home/End`, `Shift+Click` |
| Copy selected cell, range, or row | `Command+C` | `Ctrl+C` |
| Edit selected cell | Double-click, `Enter`, `F2`, or **Edit → Edit Selected Cell…** | Double-click, `Enter`, `F2`, or **Edit → Edit Selected Cell…** |
| Commit & move to adjacent cell (in editor) | `Tab` / `Shift+Tab` | `Tab` / `Shift+Tab` |
| Rename column header | Double-click header, or **Edit → Rename Selected Column Header…** | Double-click header, or **Edit → Rename Selected Column Header…** |
| Undo / Redo | `Command+Z` / `Command+Shift+Z` | `Ctrl+Z` / `Ctrl+Shift+Z` |
| Find / Find Next / Find Previous | `Command+F` / `Command+G` / `Command+Shift+G` | `Ctrl+F` / `Ctrl+G` / `Ctrl+Shift+G` |
| Replace… | `Command+Option+F` | `Ctrl+H` |
| Toggle row bookmark | `Command+B` | `Ctrl+B` |
| Next / Previous row bookmark | `Command+]` / `Command+[` | `Ctrl+]` / `Ctrl+[` |
| Open grid context menu | `Shift+F10` or right-click | `Shift+F10` or right-click |
| Start / stop Live Watch Mode | `Command+Shift+L` | `Ctrl+Shift+L` |
| Toggle Adaptive Word Wrap | `Option+Z` (grid focused) | `Alt+Z` (grid focused) |
| Toggle Focus Mode | `Command+Shift+Enter` or `F11` | `Ctrl+Shift+Enter` or `F11` |
| Select a row or column range | `Shift+Click` row/column numbers | `Shift+Click` row/column numbers |
| Add or remove selected rows/columns | `Command+Click` row/column numbers | `Ctrl+Click` row/column numbers |

---

## Troubleshooting

| Problem | What to do |
|---|---|
| The delimiter, header, or encoding is wrong | Open **Format**, choose the correct delimiter, header, header offset, and encoding, then click **Reopen**. Save or discard changes (and stop Live Watch) first. For files you get regularly, [save the settings as a profile](#save-format-settings-as-a-profile). |
| A format profile is missing from the list | The Format popover shows the file, line, and reason. In the terminal, run `quarry format-profile list`. |
| Find or Sort is unavailable | Wait for indexing to finish (or pause indexing to search up to the indexed prefix; resume via **Data → Pause / Resume Indexing** or **Resume** in the status bar for full-file Find, Sort, or **Export Filtered…**). Clear any active filter and stop Live Watch first. |
| Cell editing is unavailable | Wait for the current operation to finish and stop Live Watch if active. Missing cells, cells over 1 MiB, compressed `.gz`/`.zst` files, and invalidly encoded cells cannot be edited inline. For legacy files, select the correct encoding in **Format**. |
| Undo or Redo is unavailable | Commit or cancel the inline editor and wait for conflicting operations to finish. Clear filters before structural Undo/Redo. There may be no retained history in that direction. |
| Filtering is unavailable | Cancel or finish any active search, filter, export, save, or structural change. |
| A column operation is unavailable | Clear the filter, finish the active operation, and verify the document is an editable whole file (not a `.gz`/`.zst` file, Live Watch tab, or bounded section) with the required columns selected. |
| **Delete Selected Rows** is unavailable | Clear the filter, finish the active operation, select at least one numbered data row in the `#` gutter, then choose **Data → Delete Selected Rows**. |
| **Find & Remove Duplicates…** is unavailable | Clear the filter and finish the active operation. Accept (**Remove Duplicates**) or **Cancel** an existing duplicate preview banner before editing. |
| In-place **Save** or **Split File…** is disabled on a section | If the section is `Speculative`, choose **Data → Verify Section Boundary** (or click **Verify Boundary**) to prove record boundaries, or use **Save As…** to write the section to a new file. On a `Verified` section, if you reordered columns in **Columns**, click **Reset** in **Columns** before in-place **Save** (or use **Save As…**). |
| **Live Watch** is unavailable | Wait for initial indexing to finish, save or discard unsaved edits, and ensure the tab is an uncompressed whole file (not `.gz`/`.zst` or a bounded section). |
| A filter returns no rows | Check the original column number, value or numeric bounds, **Match case** for text rules, and same-column rule logic. Numeric rules skip blank, missing, and nonnumeric values. |
| A numeric filter bound is rejected | Enter a nonblank dot decimal or scientific number without currency or grouping separators. **Between (inclusive)** needs two valid bounds in ascending order. |
| Find is disabled | A filter is active. Open **Filters (N)…** and click **Clear filter** (or click **Clear** in the Query Bar). |
| **Replace** is disabled | Use **Find Next** or **Find Previous** to select a current matching cell first. |
| Quarry says the source changed | Review unsaved edits before discarding them. Choose **File → Reload from Disk** when you are ready to use the external version. |
| Save As will not use a path | Choose a destination that does not already exist and is not open or being written in another tab. |
| A storage check fails | Reconnect the drive, choose an existing writable folder in **File → Temporary Storage…**, or free space and retry. For Save or export, choose another destination volume. |
| A custom theme or `keymap.toml` was ignored | Check the warning banner or dialog diagnostic: files must be valid UTF-8, `<= 64 KiB`, non-symlink files inside the config directory, with WCAG AA (`>= 4.5:1`) contrast (themes) and no OS-reserved or conflicting chords (keybindings). |
| Update check fails on Linux | Confirm `curl` or `wget` is installed and you have network access to `https://updates.quarrycsv.com/`. Signature or size-cap errors fail closed by design. |
| A long operation is running | Read its progress or phase in the progress banner or status bar, and click the matching **Cancel** button if needed. |
| A sort appears paused at the end | Check whether the status says **Merging sorted rows…**. The merge phase runs after sorting chunks and can take substantial time on multi-gigabyte files. |

Cancelled or failed full-file operations do not publish a partial output file.
