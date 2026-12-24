# Changelog

All notable changes to Quarry are documented here. This file is maintained by
hand. The format is based on [Keep a Changelog](https://keepachangelog.com/).

Changes are grouped by the day they merged into `main` (US Eastern time).
Tagged beta releases are noted on the day they were published; their GitHub
Release bodies are generated from this file. Versioned notes under
`docs/releases/` are reserved for major releases. Numbers in parentheses are
GitHub pull requests.

## [2026-12-24]

### Added

- Save delimiter, header, preamble and encoding settings as a named profile in **Format**, and use them for the next file from the same source. Choosing a profile fills in the settings, and nothing changes until you click **Reopen**. (#304)
- The CLI reads the same profiles with `--format-profile NAME`. `quarry format-profile` lists, shows, saves and deletes them. Options on the command line take priority over the profile. (#304)
- **Format → Delimiter → Other…** opens files separated by any other single ASCII character except quotes and line breaks, such as `^` or `~`. (#304)
- Every CLI command that reads a delimited file now accepts `--delimiter`, `--header` and `--header-offset`. Sorting, editing, duplicate removal, search and exports keep or skip preamble rows as the desktop app does. (#304)
- When a file is not valid UTF-8, or looks like UTF-16 without a byte-order mark, a bar suggests encodings that fit its first rows. **Preview and reopen…** shows a real cell before and after. Nothing changes until you click **Reopen**. (#306)
- If a later part of a file does not fit the encoding you chose, the error message offers to go back to the previous one. (#306)
- CLI commands that read one file name the encodings to try in a note on standard error. They still read UTF-8 unless you add `--encoding`. (#306)

### Fixed

- **Inspect File & Recovery** and **Open Section** now start with the open tab's own delimiter when it is not one of the four listed ones. **Open Section** also keeps the tab's preamble rows. (#304)
- **Reload from Disk** keeps settings on **Auto** and detects them again, instead of fixing them to what was detected the first time. (#304)
- Reloading an unchanged `.csv.gz` or `.csv.zst` file keeps its row bookmarks. Bookmarks beyond the first rows return when the file has been read again. (#305)
- Filtering a file whose preamble is longer than about 2 MiB no longer returns preamble or header rows as matches. (#304)

## [2026-12-18]

### Fixed

- Opening a combined file, joined file or recovery copy now puts the keyboard cursor in the grid, even from the welcome screen. The Command Palette, sorting and tab shortcuts work again after you open a result or jump to a row. (#303)
- On Linux, you can press Escape as soon as you open a file tool, editor or settings dialog from a menu. Cell and header editors accept typing immediately. (#303)
- **Inspect File & Recovery** shows whether the scan finished, how many bytes it read and why it stopped. The cause stays visible even when earlier findings fill the report. Selecting a finding brings its source marker into view. (#303)
- During Live Watch, Quarry disables Find, Replace, editing, saving and export commands on the watched tab. You can still copy data and use those commands on other tabs. (#303)
- Quarry now opens normally from the desktop or file manager in Ubuntu virtual machines on Apple silicon. It skips versions of Mesa’s Venus graphics driver that could freeze startup. (#302)

## [2026-12-17]

### Added

- **File → Export to JSON…** converts a file, filtered view, verified section, or selection to JSON or JSON Lines. Preview real rows, check the full export for errors, and save your mapping as a reusable preset. (#301)
- Match a sample API response to CSV columns, nest keys, split lists and embed JSON. Review which fields include whole cells, then copy the TypeScript types, JSON Schema or a command that repeats the conversion. (#301)
- When a CSV supplier moves columns, review the new positions before matching a preset by name. Extra columns stay excluded. The same option is available in scripts with `--match-headers`. (#301)
- `quarry convert` uses the same rules and presets in terminal workflows. Read plain or compressed files or standard input, write to a new file, or pipe records to another command. (#301)

### Fixed

- Fast indexing could report completion before the last columns were available. Quarry now applies the full column count before reporting that a file is ready for export. (#301)

## [2026-12-08]

### Changed

- The Cell Inspector now keeps **Pretty JSON** selected as you move between cells, so browsing a column of JSON payloads no longer needs a click on every row. Cells that can't be pretty-printed show **Raw**, and closing the drawer resets the view to **Raw**. (#298)
- Published the `v0.2.0-beta.10` pre-release and pointed the download links, install commands, and version references in `README.md`, `docs/LINUX_AND_OMARCHY.md`, `docs/USER_GUIDE.md`, and `quarrycsv.com` to it. (#300)

### Fixed

- Formatted duplicate, unique, and total row counts with thousands separators in the Find & Remove Duplicates preview banner, review status, and post-removal status notice (including singular wording for 1 extra duplicate row). (#297)
- Widened the toolbar **Row** jump input so up to 10-digit row numbers (including 50M+ row jumps) stay fully visible while typing without horizontal clipping, with automatic expansion up to 168 px for even larger row counts or inputs. (#296)

## [2026-12-07]

### Changed

- Consolidated preference file path resolution across macOS, Linux, and Windows into a single shared path resolver while preserving all existing on-disk locations for themes, keymaps, updates, storage, and view settings. (#291)
- Replaced the old demo clip in `README.md` with a clickable poster for the new 1:45 product film, which plays on `quarrycsv.com`. The Demo caption now describes what the new film shows. (#294)
- Changed the README link to the YouTube playlist to "Watch all feature demos on YouTube", dropping the fixed count of 8 because more demos are coming. (#295)

### Fixed

- Hardened preference file saves across theme, storage, update, Vim, word-wrap, whitespace, and semantic-tinting settings to refuse symlinked directories, enforce owner-only permissions before writing, and replace files atomically across macOS, Linux, and Windows, with refreshed third-party notice inventory hashes. (#292)
- Fixed the `#` row-number gutter staying stuck at its initial preview width after background indexing or deep filtered matches advance past three digits, preventing row numbers above 999 (including 50M+ row jumps) from truncating with an ellipsis. (#293)

## [2026-12-06]

### Added

- Added `.github/FUNDING.yml` to enable the GitHub Sponsors button on the repository and added optional Sponsor links to `README.md`, the `quarrycsv.com` footer (`/`, `/macos/`, and `/omarchy/`), and `site/llms.txt`. (#282)
- Added an interactive redesign of `https://quarrycsv.com` across `/`, `/macos/`, `/omarchy/`, and `404.html`, featuring a live browser-based Quarry grid hero, an animated benchmark Speed Race, interactive Query Bar filtering with a linear-time regex matcher and CLI mirror, pinned columns with semantic value tinting, a Pretty JSON cell inspector, Command Palette, live Omarchy theme sync preview, and a 20 TiB Open Section boundary ruler. (#280)
- Added a 40-second 1080p Quarry showcase film on `quarrycsv.com` with both an inline player band and a Hero modal theater viewer served under strict `media-src 'self'` CSP headers. (#280)

### Changed

- Labeled the peak-memory grid on `quarrycsv.com` so it reads without explanation: a bracket marks the whole grid as the 18 GiB of CSV being joined, and a key says each square is 16.30 MiB and the gold square is Quarry's peak memory. The heading now states the result directly. (#290)
- Replaced the 40-second showcase film on `quarrycsv.com` with a 1:45 film showing ten Quarry features on Omarchy Linux, and updated the film section copy, `VideoObject` structured data, and `llms.txt`. A smaller WebP poster reduces the initial page download. (#289)
- Added inline-SVG **Star on GitHub** calls to action in the hero and mid-page banner on `quarrycsv.com`, plus install-section links on `/macos/` and `/omarchy/`, without third-party widgets or trackers. (#284)
- Updated `quarrycsv.com` across `/`, `/macos/`, `/omarchy/`, and `llms.txt` with inline SVG GitHub and YouTube social icons, links to the Quarry feature demos playlist, a mid-page optional GitHub Sponsors callout, and stricter `scripts/validate-site.py` link and CSP checks. (#283)
- Updated `README.md` with a top-of-page **Quick download** table for macOS (Homebrew and signed `.dmg`), Ubuntu/Debian (`.deb`), and Omarchy/Linux (`.tar.gz` + `./install.sh`), a link to the YouTube feature demos playlist, and more prominent optional GitHub Sponsors links. (#283)
- Added `VideoObject` JSON-LD structured data for the 40-second showcase film on `quarrycsv.com`, refreshed `dateModified` and `sitemap.xml` `<lastmod>` dates to `2026-12-06`, and updated `llms.txt` to reflect the interactive demos and showcase film. (#281)
- Hardened `scripts/validate-site.py` and `site/_headers` to enforce strict CSP cleanliness across HTML and JavaScript modules, reject hidden files in `site/`, add `media-src 'self'` and cache headers for modular scripts and video assets, and verify benchmark claims against source reports in CI and Cloudflare Pages deploys. (#280)

### Fixed

- Fixed Command Palette listbox accessibility on `quarrycsv.com` by wiring the search input as an editable combobox (`role="combobox"`, `aria-controls`, `aria-expanded`, `aria-activedescendant`), adding `role="option"` to command items, and skipping disabled desktop-only items during keyboard arrow navigation. (#281)

## [2026-12-05]

### Added

- Published the official macOS Homebrew tap (`danchamorro/homebrew-quarry`) so Apple Silicon Mac users can install and upgrade the signed, notarized desktop app with `brew install --cask danchamorro/quarry/quarry`, and added Homebrew instructions across `quarrycsv.com`, `README.md`, and `docs/USER_GUIDE.md`. (#278)
- Built the indexable static website for `https://quarrycsv.com` in `site/` with dedicated overview (`/`), Mac Apple Silicon (`/macos/`), and Omarchy & Linux Wayland (`/omarchy/`) pages, optimized WebP/PNG screenshots, self-hosted `IBM Plex Sans` and `JetBrains Mono` fonts, `SoftwareApplication` / `FAQPage` / `BreadcrumbList` JSON-LD structured data, `llms.txt`, `sitemap.xml`, and a responsive `404.html` page. (#277)
- Added automated Cloudflare Pages deployment for `site/` (`.github/workflows/deploy-site.yml`) and static site validation (`scripts/validate-site.py`) in CI so `site/**`-only pull requests validate HTML, JSON-LD, local links, and sitemap integrity without running the full Rust build matrix. (#277)

### Changed

- Tightened `quarrycsv.com` SEO, structured data, and copy across `/`, `/macos/`, `/omarchy/`, `llms.txt`, and `sitemap.xml`—deduplicating the `SoftwareApplication` JSON-LD graph with `sameAs` links, aligning all FAQ answers verbatim with the visible text and `v0.2.0-beta.9` release capabilities, adding HSTS and preview-subdomain `noindex` headers, removing the unused `site/favicon.png`, and linking `https://quarrycsv.com` from `README.md`. (#279)
- Replaced the JavaScript GitHub redirect in `site/index.html` with the full Quarry product landing page and updated `site/robots.txt` and `site/_headers` with sitemap discovery, security headers, Content-Security-Policy, `pages.dev` noindex rules, and explicit cache lifetimes. (#277)

## [2026-12-03]

### Added

- Added `site/` static Cloudflare Pages files (`index.html`, social preview card, favicon, `robots.txt`, and `_headers`) for `https://quarrycsv.com`, serving Open Graph and X `summary_large_image` cards directly while redirecting browser visitors to GitHub, and ignored local `.wrangler/` cache directories in `.gitignore`. (#276)
- Added read-only Zstandard (`.csv.zst`, `.tsv.zst`, `.zstd`) support in Quarry desktop and CLI with instant preview, full-file decompression into managed temporary storage, and **Save As…** export, while rejecting tar archives (`.tar.zst`, `.tzst`), legacy or dictionary frames, and oversized windows above 128 MiB. (#275)
- Added status-bar integrity disclosure (`Integrity: structural only (no checksum)`) for checksum-free Zstandard files, an opt-in **Require Zstandard (.zst) content checksums when opening** toggle in **File → Temporary Storage…**, and `--require-checksum` across compressed-capable `quarry` CLI subcommands. (#275)

### Changed

- Registered Zstandard (`.zst`, `.zstd`) document handling as an alternate viewer in the macOS app bundle `Info.plist`, bundled statically linked `libzstd 1.6.0` with updated third-party license notices across macOS and Linux targets, and updated `docs/USER_GUIDE.md`, `docs/ARCHITECTURE.md`, and ADR 0012. (#275)

## [2026-12-02]

### Added

- Added Combine Files v2 folder expansion (**+ Add Folder…** with glob patterns, opt-in recursion up to 16 levels, natural filename ordering across macOS and Linux, exclusion reporting for dotfiles, AppleDouble, symlink directories, and compressed files, and destination-glob collision protection). (#271)
- Added opt-in **Align by header (union)** mode in **File → Combine Files…** (keeping byte-preserving **Strict** mode as the default) to combine files with added, missing, or reordered columns and mixed delimiters, with optional case/whitespace header normalization, an accessible schema-drift report, and an optional customizable `_source_file` column that switches to relative paths on duplicate filenames. (#271)
- Added the `quarry combine` CLI command supporting explicit files or `--folder` / `--glob` / `--max-depth` expansion, dry-run validation with exclusion and schema-drift summaries, `--mode strict|align-by-header`, `--header-match exact|normalized`, and `--source-file-column`. (#271)
- Added opt-in, zero-telemetry in-app update notifications and macOS Sparkle 2 upgrades backed by Ed25519-signed static feeds at `https://updates.quarrycsv.com/`. Quarry stays completely offline on first launch, asks once on the second launch of packaged installs (**Don't Check** or **Check Automatically**), and adds **Quarry → Check for Updates…** and **Quarry → Update Settings…** (with beta-channel toggle and Command Palette actions). (#265)
- Added macOS Sparkle 2.10.1 (`MIT`) integration with signed appcasts, archive verification before extraction, embedded release notes, and unsaved-edit relaunch protection that preserves edits across **Keep Editing** and retry. (#265)
- Added Linux signed-manifest (`latest.json` + `latest.json.sig`) update checks with a non-blocking update banner offering **Download**, **Release Notes**, install-method-specific **Copy Update Command**, and persisted **Dismiss**, without adding HTTP or TLS crates to Quarry. (#265)
- Added `scripts/generate-update-feeds.py` and automated signed feed publication in `.github/workflows/release.yml`, bundled Sparkle's MIT notice, and refreshed third-party license notices across macOS and Linux targets. (#265)
- Added a 34-second native 4K 60fps Omarchy Wayland hero demo video to `README.md` showcasing instant 10-million-row CSV opening, `Ctrl+L` row jump, `/` Query Bar filtering, `Ctrl+I` Pretty JSON inspection, `Ctrl+K` Command Palette multi-file workflows, and live Omarchy theme sync. (#269)

### Changed

- Redesigned the **File → Join Files…** preview with side-by-side **Main** and **Additional** match-summary cards, exact per-side match rates (`<0.1%` / `>99.9%` instead of rounded `0%` / `100%` unless exact, and `—` for empty inputs), and a horizontally scrollable sample output table with column headers and paging for joins wider than 64 columns. (#273)
- Added a pre-analysis **Early preview** in **Join Files…** displaying selected output column headers and first-row samples without provisional percentages, plus a highlighted **Zero matches** alert explaining what the selected join mode will write when analysis finds no matches. (#273)
- Overhauled `docs/USER_GUIDE.md` into categorized workflow sections with a complete Table of Contents, verified all desktop menus, shortcuts, modals, and `quarry` CLI subcommands through `v0.2.0-beta.9`, and added dedicated documentation for opt-in in-app updates, **Split File…**, Pretty JSON preview, and custom keybindings. (#268)
- Extracted update-feed signing and Cloudflare Pages deployment into a dedicated `.github/workflows/publish-update-feeds.yml` workflow supporting both `release` publication events and explicit `workflow_dispatch` runs (with opt-in bootstrap mode and non-draft release verification), and updated `README.md` and `docs/LINUX_AND_OMARCHY.md` download instructions for `v0.2.0-beta.9`. (#266)
- Updated `README.md`, `docs/LINUX_AND_OMARCHY.md`, `docs/BETA_RELEASE_CHECKLIST.md`, `docs/BETA_TESTER_GUIDE.md`, and `docs/V1_CLAIM_LEDGER.md` to document opt-in in-app updates, live signed update feeds at `https://updates.quarrycsv.com/`, Linux `.deb` package verification, and GitHub provenance attestation checks. (#267)

## [2026-12-01]

### Added

- Added an integrated Linux titlebar with window dragging, double-click maximize/restore, right-click window menu, and keyboard-accessible Minimize, Maximize/Restore, and Close controls on floating Wayland desktops such as Ubuntu GNOME, while keeping server-side decoration desktops like Hyprland/Omarchy free of duplicate buttons. (#263)
- Added native Debian/Ubuntu `.deb` packaging (`./scripts/linux-app.sh deb` and automated Linux release uploads) under package name `quarry-editor`, declaring `libxkbcommon-x11-0` and all required runtime libraries so `apt` installs dependencies automatically. (#263)

### Changed

- Published the `v0.2.0-beta.8` pre-release and updated `README.md` and `docs/LINUX_AND_OMARCHY.md` download links, Ubuntu/Debian `.deb` install steps, and capability summaries to point to `v0.2.0-beta.8`. (#264)
- Updated `README.md` and `docs/LINUX_AND_OMARCHY.md` with stock Ubuntu `libxkbcommon-x11-0` guidance for tarball installs, `.deb` install and removal instructions, and GNOME Wayland window-control notes. (#263)

## [2026-11-30]

### Added

- Split a document every N data rows or at bookmarks with **File → Split File…**. Review the number and size of the parts before creating a new folder. Include column headers in every file, only the first file, or none. An optional footer can end each part. (#262)

### Changed

- Moved the **Screenshots** section above **Download & Install** in `README.md` and refreshed the macOS Light, macOS Dark, and Linux/Omarchy Wayland screenshots to show the updated grid lines, semantic value tinting, and toolbar. (#260)

## [2026-11-29]

### Added

- Added the interactive exploration, regex, Hover-to-Peek, and Cell Inspector verification report (`docs/benchmarks/2026-11-29-phase6-exploration-benchmarks.md`), benchmark harness, and public-dataset Python oracle verification script (`scripts/verify-phase6-oracles.py`). (#253)
- Added local **Keybindings…** customization (**View → Keybindings…** and Command Palette `Keybindings: Customize Keymap…`) backed by `$XDG_CONFIG_HOME/quarry/keymap.toml` (when absolute) or `~/.config/quarry/keymap.toml` (and `%APPDATA%\quarry\keymap.toml` on Windows), with sample creation, live **Reload**, synchronized native menus and Command Palette hints, and dynamic Focus Mode and empty-window shortcut labels. Documented in `docs/USER_GUIDE.md`. (#252)
- Enforced strict non-symlink directory and file containment, a 64 KiB file size cap, OS-reserved and text-input shortcut protection, and duplicate-chord conflict detection—falling back cleanly to platform defaults with an actionable warning whenever `keymap.toml` is malformed or conflicting. (#252)
- Added local **Custom Themes…** support (**View → Theme → Custom Themes…** and Command Palette `Theme: Custom Themes…`) for loading, creating a sample (`tokyo-night.toml`), importing, and switching `.toml` color palettes from `$XDG_CONFIG_HOME/quarry/themes/` (when absolute) or `~/.config/quarry/themes/` (and `%APPDATA%\quarry\themes\` on Windows) with persisted theme selection and checked menu state. Documented in `docs/DESIGN.md` and `docs/USER_GUIDE.md`. (#250)
- Validated every custom `.toml` theme against strict non-symlink directory containment, a 64 KiB file size cap, no-overwrite imports, and WCAG AA (`>= 4.5:1`) contrast across all text, control, and semantic roles—rejecting invalid imports without altering the active theme and falling back to **Light** with a clear warning when a selected custom theme fails validation. (#250)
- Rendered continuous full horizontal and vertical grid lines across column headers, frozen preamble rows, and body cells (with a stronger 2 px pinned-column divider) so adjacent columns stay visually separated across Light, Dark, and Omarchy themes. Documented in `docs/DESIGN.md`. (#249)

### Changed

- Updated the download links and Linux install examples to use the published `v0.2.0-beta.7` packages with searchable join columns. (#259)
- Join Files now lets you search and select a column from each input under **Match rows where**. Use **+ Add matching condition** when rows must match on more than one column. (#258)
- Updated the README download links and the Linux install example to use the published `v0.2.0-beta.6` packages, which include the date sorting fix. (#257)
- Published the `v0.2.0-beta.5` pre-release and updated **Download & Install** links, asset filenames, and capability summaries in `README.md` and `docs/LINUX_AND_OMARCHY.md` to point to `v0.2.0-beta.5`. (#254)
- Eliminated cross-thread cache-pool contention during parallel regex filtering, filtered export, and regex search by giving each worker thread a bounded, thread-pinned matcher copy while sharing immutable literal and numeric predicates, delivering a `2.69×–3.72×` speedup on multi-million-row short-field regex scans while staying within strict compiled-regex memory limits. (#253)
- Published the `v0.2.0-beta.4` pre-release and updated **Download & Install** links, asset filenames, and capability summaries in `README.md`, `docs/LINUX_AND_OMARCHY.md`, and `docs/USER_GUIDE.md` to point to `v0.2.0-beta.4`. (#251)

### Fixed

- Sort Rows and CLI date sorting accept slash dates with or without leading zeros. The desktop dialog now offers **Oldest Date First** and **Newest Date First** for dates, and **Earliest First** and **Latest First** for timestamps. (#256)

## [2026-11-28]

### Added

- Added left-pinned columns (up to 8 columns) via the **Columns** popover, column header context menu (**Pin Column Left** / **Unpin Column** / **Unpin All Columns**), **View** menu, and Command Palette so key identifier columns stay fixed during horizontal scroll and wide column jumps without marking the file dirty. (#247)
- Added a frozen multi-row header band (up to 16 total frozen header rows via **Format → Header offset** and **Reopen**) so report preambles stay visible above the grid, stay excluded from sort, filter, duplicates, search, replace, live watch, and data edits, and support direct double-click editing with Undo/Redo and Save persistence. (#247)
- Added opt-in persisted **Semantic Value Tinting** (**View → Semantic Value Tinting**, toolbar **Tint**, or Command Palette; off by default) applying subtle, high-contrast non-amber tints to numbers, booleans, dates/timestamps, and literal `NULL` values without shifting alignment. (#247)
- Added **Focus Mode** (`Cmd+Shift+Enter` on macOS, `Ctrl+Shift+Enter` on Linux, `F11`, **View → Focus Mode**, or toolbar **Focus**) hiding non-grid chrome (closing Find, Query, and Cell Inspector panels on entry while still surfacing critical operation errors) and compacting column headers so data rows fill at least 95% of drawable height even at the minimum window size with no frozen preamble rows, with a floating **Exit Focus** button and synchronized checked menu state. Documented in `docs/DESIGN.md`, `docs/ARCHITECTURE.md`, and `docs/USER_GUIDE.md`. (#247)
- Added display-space rectangular cell-range selection (`Shift+Arrow`, `Shift+Home/End`, `Shift+PageUp/PageDown`, `Shift+Cmd/Ctrl+Arrow`, and `Shift+Click`) with a live `R×C cells selected` status-bar count, right-click range preservation, and automatic clearing when filtering, sorting, reloading, or changing visible columns. (#244)
- Added **Smart Copy** via **Edit → Copy As**, the data-cell context menu, and the Command Palette (**Copy as TSV**, **Copy as CSV**, **Copy as JSON**, **Copy as SQL IN**, and **Copy as Markdown**) copying visible rows in display order across shown columns only, preserving verbatim strings (such as leading zeros and large IDs), streaming large or filtered ranges in the background under a 64 MiB post-escape limit, and preserving the existing clipboard on error while keeping **Copy Row** unchanged. Documented in `docs/ARCHITECTURE.md` and `docs/USER_GUIDE.md`. (#244)
- Added a docked **Cell Inspector** drawer (`Cmd+I` / `Ctrl+I`, **View → Cell Inspector**, toolbar **Inspect**, right-click **Inspect Cell**, and Command Palette) with automatic JSON, stack-trace, and Markdown syntax highlighting, bounded line/column panning, **Copy**, and **Edit…** actions. (#242)
- Added streaming RFC 8259 **Pretty JSON** formatting (preserving duplicate keys and exact numbers, with line/column error diagnostics and explicit size/depth limits) plus lazy **Hover-to-Peek** tooltips for truncated and multiline cells. Documented in `docs/USER_GUIDE.md`. (#242)
- Added native arrow-key grid cursor navigation (`Up`/`Down`/`Left`/`Right`, `Home`/`End`, `Cmd/Ctrl+Arrow`, `PageUp`/`PageDown`, and `Enter`/`F2`), an explicit `Tab` focus contract (leaving the grid outside edit mode; committing and moving one cell right inside the cell editor), `/` Quick Filter, and direct **Find…** / **Filter…** toggles. (#240)
- Added opt-in persisted **Vim Motions** (**View → Vim Motions**, off by default) supporting `hjkl`, `gg` (with a pending-key indicator and timeout), `G`, `0`, `$`, and `n`/`N` on the focused grid while staying inactive inside text inputs, IME composition, and VoiceOver chords. (#240)
- Added a fuzzy **Command Palette** (`Cmd+K` / `Ctrl+K`, **View → Command Palette…**) and **Go to Row / Column** (`Cmd+L` / `Ctrl+L` or `#` prefix) with 1-based column indices, duplicate header disambiguation, automatic unhiding of hidden columns, and horizontal centering. Documented in `docs/USER_GUIDE.md`. (#240)

### Changed

- Restored the full `README.md` presentation with all three inline macOS and Linux/Omarchy screenshots, the 9-workload benchmark results table, partitioned hash-join numbers, capability overview, and documentation links while keeping retired-doc references removed. (#248)
- Updated the installation and user guides to distinguish published beta features from changes on `main`. The documentation index now points to GitHub Issues for open work, GitHub Releases for downloads, and the benchmark index for measurements. (#245)

### Removed

- Removed superseded prototype benchmarks, beta installation logs, and intermediate feature reports. The retained reports identify the builds and datasets behind engine comparisons and desktop verification. (#245)

## [2026-11-27]

### Added

- Added an inline **Query Bar** to the desktop app via **View → Query Bar**, `Cmd+Shift+F` (macOS) / `Ctrl+Shift+F` (Linux), or the toolbar **Query** button so users can filter tables directly with SQL-like `AND` / `OR` expressions, ranges, and regular expressions. (#238)
- Added two-way synchronization between the **Query Bar** and the **Filters** popover (including a new **Matches regex** operator), per-tab query drafts, inline diagnostics that leave active filters untouched on syntax errors, and an opt-in **Live** as-you-type toggle that defaults to Enter-to-apply on files larger than 10 MiB. Documented in `docs/USER_GUIDE.md`. (#238)
- Added `--where EXPR` (along with `--delimiter` and `--header`) to `quarry filter` and `quarry export`, letting users write concise multi-column filter expressions using column names, `[bracketed]` headers, or `#N` column indices instead of repeated `--column`/`--and` flags. (#234)
- Added an exact, bounded filter expression parser and canonical printer supporting `AND` across columns, same-column `OR`, `!=` exclusions, numeric comparisons, `BETWEEN` / inclusive range folding, `CONTAINS`, and `=~` / `/pattern/` regex rules, with explicit diagnostics for unsupported syntax or ambiguous duplicate headers and early validation before gzip decompression. Documented in `docs/USER_GUIDE.md`. (#234)
- Added opt-in bounded regular expression matching to the CLI (`quarry search --regex`, `quarry filter --operator regex`, and `quarry export --operator regex`, plus `--ignore-case`) and core search, filter, filtered export, and live-watch engines while keeping literal matching as the default. (#232)
- Added explicit regex validation limits (4 KiB pattern length, 2 MiB compiled and DFA budgets, syntax nesting depth of 64, and up to 16 regex rules per compound filter) and documented Unicode simple case folding vs literal ASCII case folding in `docs/USER_GUIDE.md`. (#232)

### Changed

- Sped up GitHub Actions CI by adding Rust dependency caching across all jobs, removing the duplicate release compile of the desktop app in the macOS packaging check, aligning test and lint feature flags, and adding a fail-closed fast path for documentation-only pull requests while keeping full LTO release builds for tagged releases. (#236)
- Retired the unused GitHub Project board links across `README.md`, `docs/ROADMAP.md`, `docs/README.md`, `docs/ROADMAP_HISTORY.md`, and the issue template, pointing contributors directly to `docs/ROADMAP.md` and GitHub Issues. (#235)
- Replaced the outdated `v0.1`–`v0.5` log in `docs/PRD.md` with a current product requirements document and corrected stale temporary-storage, indexing, sorting, and tab-dormancy details in `docs/ARCHITECTURE.md`, `docs/USER_GUIDE.md`, and `README.md`. (#235)
- Refreshed audited third-party license notice inventories across macOS Apple Silicon and Linux `x86_64` / `arm64` after adding `regex` to `quarry-core` (with no new third-party crates added to `Cargo.lock`). (#232)
- Updated **Download & Install** links and asset filenames in `README.md` and `docs/LINUX_AND_OMARCHY.md` to point to the published `v0.2.0-beta.3` release. (#230)

### Fixed

- Corrected the documented `v0.2.0-beta.3` clean Git revision in `docs/BETA_TESTER_GUIDE.md`, `docs/BETA_RELEASE_CHECKLIST.md`, and `docs/MACOS_PACKAGING.md` from the annotated tag object (`d57dec9`) to the tagged commit (`c3febf3`) embedded in release bundles. (#235)

## [2026-11-26]

### Added

- Added `quarry --version`, `-V`, and `version` to print the CLI version. (#229)
- Added opt-in append-only **Live Watch Mode** via **Data → Live Watch** (`Cmd+Shift+L` on macOS / `Ctrl+Shift+L` on Linux) and the toolbar **Watch** button to stream newly appended rows live from active CSV/TSV writers using native `kqueue` (macOS), `inotify` (Linux), or bounded polling on network volumes. (#228)
- Added provisional tail handling, scroll-preserving tail follow (with **Follow Tail** and **Stop Watch** controls), incremental updates for active filters while watching, and automatic alerts offering **Open New File** on rename rotation or **Reload from Disk** on truncation or tail rewrites. Documented in [ADR 0016](docs/adr/0016-live-watch-mode.md). (#228)
- Added Linux and Omarchy desktop packaging (`scripts/linux-app.sh`, `packaging/linux/`) with a Wayland `.desktop` launcher, app icon, manifest-tracked `install.sh` / `uninstall.sh`, and automated `x86_64` and `arm64` tarball builds in `.github/workflows/release.yml`. (#224)
- Added audited third-party license notice inventories for Linux `x86_64` and `arm64` (covering both the desktop app and `quarry` CLI) alongside macOS Apple Silicon in `packaging/licenses/`. (#224)
- Added `./scripts/macos-app.sh release` to build, Developer ID sign, Apple-notarize, staple, and checksum Apple Silicon `.dmg` and `.zip` release artifacts using either the local Keychain profile or CI credentials. (#223)
- Added a tag-triggered GitHub Actions release workflow (`.github/workflows/release.yml`) and changelog extractor (`scripts/extract-release-notes.py`) that create Draft GitHub Releases directly from `CHANGELOG.md`. (#223)
- Added opt-in adaptive word wrap for grid cells via **View → Word Wrap**, `Option+Z` (macOS) / `Alt+Z` (Linux), and the toolbar **Wrap** toggle, displaying up to two wrapped lines per row while preserving top-row scroll position and bounded frame budgets. (#221)
- Added a configurable word-wrap auto-disable file-size threshold (default `300 MB`, with one-click per-tab override) under **File → Temporary Storage…** that persists across restarts. (#221)

### Changed

- Updated Linux default temporary scratch storage so that when `TMPDIR` is unset and `/tmp` (or a CLI output directory) is mounted on RAM-backed `tmpfs` or `ramfs`, Quarry automatically uses a private (`0700`) disk-backed `$XDG_CACHE_HOME/quarry/tmp` (defaulting to `~/.cache/quarry/tmp`) while keeping final output staging beside its destination. (#229)
- Updated CLI `--memory-budget` to accept human-readable size suffixes (`512MB`, `512MiB`, `1.5GB`) with exact integer scaling and clearer validation errors, and clarified `sort-save-as` help and missing-argument errors for `--column` and `--order` versus `--mode shuffle|reverse`. (#229)
- Moved **Download & Install** to the top of `README.md` with direct links to the published `v0.2.0-beta.2` macOS and Linux/Omarchy release assets and architecture-parameterized verification commands. (#225)
- Updated `README.md` and `docs/LINUX_AND_OMARCHY.md` with prominent macOS `.dmg` and Linux/Omarchy tarball installation instructions and replaced the outdated `v0.1.0-beta.3` snapshot note. (#224)
- Bumped the Quarry workspace version from `0.1.0` to `0.2.0` for the GPUI beta series and refreshed third-party license notices accordingly (zero third-party dependency changes). (#223)
- Scoped GitHub Actions `push` triggers to `main` and enabled `cancel-in-progress` workflow concurrency for pull requests so superseded commits no longer exhaust macOS runner slots. (#222)

### Fixed

- Fixed desktop idle wake-ups by replacing the permanent 32 ms background polling timer with event-driven wake-ups (parking with zero timers when idle and slowing idle Live Resource HUD sampling to 2 seconds) and switching Linux Omarchy live theme sync to kernel `inotify` with swap-gap protection so theme switches repaint immediately without flashing a fallback palette. (#229)

## [2026-11-25]

### Added

- Added right-click and `Shift+F10` context menus across column headers, data cells (with instant **Filter to This Value** and **Filter Out This Value**), and `#` row gutters (with **Add/Remove Bookmark**, row insert/delete, and **Copy Row**). (#218)
- Added external file drag-and-drop onto the Quarry window, double-clicking a column header to rename it, status-bar **Cancel** buttons for active Save and Indexing jobs, and visible row-range and selection counts in the status bar. (#218)
- Added session-only row bookmarks via **Edit → Toggle Bookmark** (`Cmd+B` / `Ctrl+B`), **Next Bookmark** (`Cmd+]` / `Ctrl+]`), **Previous Bookmark** (`Cmd+[` / `Ctrl+[`), **Clear Bookmarks**, right-clicking the `#` row gutter, and the toolbar **Bookmarks** popover (**View → Bookmarks…**). Bookmarks survive cell edits, filters, saves, and tab dormancy, shift across row insertions and deletions, and restore via **Undo** if cleared by sort or duplicate removal. (#215)
- Added in-place guarded **Save** (`Cmd+S` / `Ctrl+S`) for verified sections, splicing edited section bytes back into the parent file using copy-on-write cloning on APFS and supported Linux filesystems (with streaming fallback elsewhere), advisory disk-space checks, and automatic parent reload notices in open sibling tabs. Documented in [ADR 0015](docs/adr/0015-guarded-section-splice-save.md). (#213)
- Added section-scoped **Insert Rows…**, **Delete Selected Rows**, **Replace All**, and **Undo** / **Redo** for verified sections while keeping header edits, column schema changes, **Sort**, **Find Duplicates**, and **Join Files** routed to **Save Section As New…**. (#213)
- Added a dedicated [Linux & Omarchy Guide](docs/LINUX_AND_OMARCHY.md) and fresh macOS Light, macOS Dark, and Omarchy native Wayland screenshots under `docs/images/`. (#217)

### Changed

- Refreshed `README.md`, the User Guide, Design System, Architecture, Roadmap, Contributing, and macOS Packaging documentation to reflect the GPUI desktop app on macOS and Linux/Omarchy, Light/Dark/System/Omarchy themes, 200-tab multi-window workspaces, section windows, row bookmarks, verified multi-core benchmarks, and free open-source (`MIT OR Apache-2.0`, zero-telemetry) terms. (#217)

### Fixed

- Fixed multi-second click-to-paint stalls on Apple Silicon macOS virtual machines by temporarily patching the macOS GPUI backend to fall back to `CVDisplayLink` on Apple Paravirtual GPUs while keeping bare-metal Macs unchanged, and refreshed the third-party license manifest for the pinned patch. (#219)
- Fixed `Cmd+C` / `Ctrl+C` row copying after selecting a row in the `#` gutter (including while filtered) and fixed **Edit → Rename Selected Column Header…** to target the selected column header rather than the previously focused cell. (#218)
- Fixed grid whitespace visualization to inspect raw unescaped cell bytes, highlight leading, trailing, repeated, tab, newline, and special whitespace with corner indicators and tooltips, distinguish missing ragged fields, and persist **Show All Whitespace** across restarts. (#218)
- Fixed error banners for damaged or unsupported `.gz` files so they no longer offer an unusable **Inspect…** action. (#218)
- Fixed broken cross-file documentation links and heading anchors across `docs/`, including the `ADR 0014` reference to `ADR 0005`. (#217)
- Fixed modal dialog confirm and cancel buttons (**Sort Rows**, **Clean Selected Columns**, **Split Column**, **Open Section…**, and other dialogs) so clicking the primary action or **Cancel** works on the first click even when a dropdown or text input still holds focus. (#216)
- Fixed active grid cell and list selection highlights so selected cell text remains clearly readable in both Light and Dark themes instead of being obscured by an opaque selection fill. (#216)

## [2026-11-24]

### Added

- Added **File → Open Section…** (`Cmd+Shift+O` / `Ctrl+Shift+O`) to open a bounded byte range of a multi-terabyte file without indexing the whole file, with exact `Bytes`–`TiB` bounds, coarse slider presets, and **Save Section As New…** export. Sections must be saved as a new file; in-place **Save** is disabled. (#209)
- Added **Data → Verify Section Boundary** and a `Verified`/`Speculative` banner so mid-file sections can be verified with pause, resume, and cancel controls while preserving unsaved edits if the row boundary shifts. Documented in [ADR 0014](docs/adr/0014-large-file-controller-and-section-windows.md). (#209)
- Added **Data → Pause / Resume Indexing** and an inline status-bar **Pause** / **Resume** control so large-file indexing can pause mid-scan without holding worker threads or file handles, while keeping Find and Filter usable up to the indexed row. (#206)
- Added a per-window Live Resource HUD in the status bar showing process memory and available disk space on the document and temporary-storage volumes, with accessible status announcements on state changes. (#206)

### Changed

- Rewrote recent changelog entries (`2026-11-21` through `2026-11-24`) into a concise, plain-English style matching earlier releases. (#210)

### Removed

- Retired the legacy egui desktop frontend (`apps/quarry-egui`) and its unused `eframe`/`egui_extras` dependencies after the GPUI cutover, leaving the GPUI app as Quarry's sole desktop frontend. Refreshed third-party license manifests and architecture docs while keeping upgrade cleanup for older installs in `scripts/macos-app.sh`. (#207)

### Fixed

- Preserved exact requested section end boundaries in **Open Section…** when a single record longer than 1 MiB ends at the requested offset, while still rejecting unvalidated or mid-quote boundaries and safely clamping speculative scan distances on 32-bit targets. (#211)

## [2026-11-23]

### Added

- Added a verified `rollback [archive-path]` subcommand to `scripts/macos-app.sh` to restore backed-up macOS app bundles with in-process rollback recovery, and recorded the GPUI cutover verification report in `docs/benchmarks/2026-11-23-phase4b3-gpui-cutover-verification.md`. (#204)
- Added macOS desktop integration to the GPUI app, including install-lock coordination with `scripts/macos-app.sh`, Finder file-open and hard-link window routing, and bundled build metadata in **About Quarry**. (#203)
- Added **View → Theme** with **System**, **Light**, **Dark** (WCAG AA), and local **Omarchy** theme sync, plus right-aligned tabular numerals for numeric columns in the GPUI grid. (#200)
- Recorded 200-tab multi-window and accessibility verification on macOS and Linux Wayland in `docs/benchmarks/2026-11-23-phase4b2-gpui-workbench-verification.md`. (#200)
- Added **Combine Files…**, **Join Files…**, **Inspect File & Recovery…**, **Temporary Storage…**, **About Quarry**, and `.gz` decompression/preview banners to the GPUI desktop app, with persistent temporary-storage and index-cache preferences. (#199)
- Added the **Data** menu, inline **Find & Replace** bar, **Export Filtered…**, and dialogs for **Sort Rows…**, **Find & Remove Duplicates…**, **Clean Selected Columns…**, row/column insert and delete, **Move Selected Columns…**, **Split Selected Column…**, and **Combine Selected Columns…** to the GPUI desktop app. (#198)
- Connected the GPUI desktop app to the shared multi-window workbench supporting up to 200 tabs, native macOS and Linux menus, encoding selection, **Save** / **Save As…** / **Save As UTF-8…**, whitespace indicators, and cross-window unsaved-changes prompts. (#197)
- Adopted GPUI as Quarry's v1.0 desktop frontend in [ADR 0013](docs/adr/0013-adopt-gpui-desktop-frontend.md) (superseding [ADR 0003](docs/adr/0003-select-egui-ui.md)) and recorded macOS and Linux Wayland hardening checks in `docs/benchmarks/2026-11-23-phase4b1-gpui-hardening.md`. (#192)
- Added screen-reader accessibility labels, roles, and dialog focus restoration across the GPUI grid, toolbar, banners, and status bar for macOS VoiceOver and Linux AT-SPI. (#192)

### Changed

- Switched macOS `.app` packaging in `scripts/macos-app.sh` and third-party license notices (`packaging/licenses/`) from egui to GPUI, adding five pre-audited OSI licenses and regenerating notices for 397 locked packages. (#204)
- Integrated `apps/quarry-gpui` into the root Cargo workspace with platform-native macOS/Linux shortcuts and zero HTTP/TLS dependencies, upgraded the workspace MSRV and pinned toolchain to Rust 1.100.0, and refreshed third-party license notices. (#191)

### Fixed

- Fixed Shift+scroll horizontal navigation and single-click switching between open toolbar popovers (such as **Format** and **Columns**) in the GPUI desktop app. (#192)

## [2026-11-22]

### Added

- Added a dormant-tab scheduler supporting up to 200 open files under a bounded file-descriptor budget, unloading idle clean tabs while preserving unsaved edits, Undo/Redo history, `.gz` working copies, and external-change checks. Amended [ADR 0007](docs/adr/0007-document-tabs.md). (#187)
- Added UI-independent window, document, and menu-command routing in `quarry-workbench` (starting with dirty-tab close and **Keep Editing** / **Discard**), and documented the frozen status of `apps/quarry-appkit` in `docs/ARCHITECTURE.md`. (#186)
- Recorded parallel out-of-core, adaptive 300 MB memory budget, and hash-join verification benchmarks in `docs/benchmarks/2026-11-22-phase3-out-of-core-benchmarks.md`, confirming golden output parity and up to 60× faster Replace All, 5.5× faster Sort, and 4.7× faster duplicate removal. (#178)
- Added a multi-threaded partitioned hash-join engine to **Join Files** with automatic external sort-merge fallback for heavily skewed keys, cutting 10M-row and 18 GiB join times while staying within bounded memory. Amended [ADR 0011](docs/adr/0011-bounded-file-joining.md) and updated `docs/benchmarks/2026-11-22-phase3c-join-profiling.md`. (#177)
- Added **Natural** alphanumeric sorting (`--mode natural` in `sort-save-as`), whole-row duplicate detection (`duplicates --all-fields` and **All fields (whole row)** in **Find Duplicates**), and bounded date/time format suggestions (`quarry suggest-date-format` and **Sort Rows** hints). Amended [ADR 0004](docs/adr/0004-bounded-duplicate-removal.md) and [ADR 0010](docs/adr/0010-multi-column-sorting.md). (#175)
- Added multi-threaded **Find & Remove Duplicates** and **Replace All** with zero-spill fast paths for smaller files, immediate output index reuse in the desktop app, `--threads` on both CLI commands, and `--memory-budget` on `duplicates`. (#174)
- Added multi-threaded external sorting with an adaptive 300 MB in-memory fast path, `--threads` and `--memory-budget` flags on `sort-save-as`, and persistent custom scratch folders via **File → Temporary Storage…**. Updated [ADR 0005](docs/adr/0005-temporary-storage.md). (#173)

### Changed

- Moved Quarry's Light color palette and shared typography constants into frontend-neutral `quarry-workbench` so desktop frontends share a single theme definition. (#188)
- Separated UI-neutral tab state, delimiter settings, and filter-rule drafts into `quarry-workbench`, keeping widget and grid state local to the desktop frontend. (#185)
- Extracted Quarry's UI-independent document model, edit history, and selection state into a new `quarry-workbench` workspace crate, added it to cross-platform CI jobs, and refreshed third-party license notices. (#184)
- Optimized **Join Files** to store compact row locators instead of full record payloads during sorting and read output rows lazily, reducing 18 GiB peak temporary disk usage by 4× and 10M-row peak memory by 15×. Recorded profiling results in `docs/benchmarks/2026-11-22-phase3c-join-profiling.md`. (#176)

## [2026-11-21]

### Added

- Recorded SIMD and parallel indexing benchmarks in `docs/benchmarks/2026-11-21-phase2-engine-benchmarks.md`, verifying golden output parity across all 30 public-dataset workloads with up to 29 GiB/s warm indexing and sub-21 ms cached reopen times. (#166)
- Added a persistent, owner-private structural index cache (storing structural metadata only, never filenames or cell contents) with a 256 MiB LRU limit, integrity validation, **File → Temporary Storage…** cache controls, and CLI `--no-index-cache`, `--index-cache-dir`, and `clear-index-cache` options. (#165)
- Added multi-threaded literal Find, Filter, and backpressure-bounded Filtered Export across the core engine, with `--threads` support and worker telemetry in `quarry-cli`. (#164)
- Added chunk-parallel structural indexing using positional file reads and a bounded worker pool (no new third-party dependencies), with `--threads` support in `quarry-cli`. Amended [ADR 0001](docs/adr/0001-initial-engine.md) to prefer positional reads over `mmap` on user files. (#163)
- Added runtime-dispatched 64-byte SIMD structural scanning (NEON and AVX2, with scalar fallback and UTF-16 safety) plus configurable delimiter, quote, and escape rules in `quarry-delimited`. (#162)
- Recorded the public-dataset benchmark baseline and golden output digests across all 30 Weather and Hacker News workloads in `docs/benchmarks/2026-11-21-phase1-public-datasets-baseline.md` and `docs/benchmarks/2026-11-21-phase1-public-datasets-golden.json`. (#156)
- Added a pure-scalar reference CSV parser oracle, a seeded torture-corpus generator (`scripts/generate-torture-corpus.py`), and 64-bit sparse-file index tests beyond 16 TB. (#154)
- Added `docs/V1_CLAIM_LEDGER.md` to track v1.0 performance, behavioral, accessibility, and platform targets alongside measurement criteria and evidence status. (#152)
- Added native Linux ARM64 (`ubuntu-24.04-arm`) and macOS Intel (`macos-15-intel`) CI jobs plus strict Clippy checks on Linux CI. (#153)
- Published **[Quarry 0.1.0 beta 3](https://github.com/danchamorro/quarry/releases/tag/v0.1.0-beta.3)** (build 167, tag `v0.1.0-beta.3`, clean `f5402e4`), Developer ID signed, notarized, and stapled for Apple Silicon macOS, with the build 167 verification report and updated release documentation. (#147)

### Changed

- Hardened `scripts/benchmark-public-datasets.py` to verify input SHA-256 hashes, record output digests and peak RSS/scratch usage, run duplicate-removal benchmarks, and support `--threads`, `--repeats`, and `--expected-outputs`. (#155)
- Simplified **File → Join Files…** into a single-screen dialog with side-by-side file cards, compact join options, quick output-column controls, collapsed **Advanced** overrides, and one-pass join execution. Updated `docs/DESIGN.md` and `docs/USER_GUIDE.md`. (#146)

## [2026-11-20]

### Added

- Added bounded read-only access to gzip-compressed delimited files (`.gz`) across `quarry-core`, the desktop app, and the CLI (`open`, `inspect`, `viewport`, `search`, `filter`, `export`, and `convert-utf8` with `--temp-dir` and `--max-decompressed-bytes`). Opening a `.gz` file shows the first rows immediately from an in-memory bootstrap, then decompresses once into an owner-only temporary copy while building the structural index and verifying every member (header, deflate, CRC-32, ISIZE). Trailing garbage, decompression bombs, and `.gz`/`.tgz` output paths are rejected; **Save As** and **Save As UTF-8** write uncompressed copies; **Inspect File** locates malformed text inside valid gzip streams; and decompression counts against the two-operation limit with cleanup on cancel, failure, tab close, or quit. `Info.plist` registers gzip archives with the Viewer role, third-party notices and review hash were updated, and ADR 0012 plus 18 GiB beyond-RAM acceptance evidence were recorded. (#145)
- Added a **Find all columns** scan in **Columns…** to scan an entire file (including filtered-out rows) for wider rows while preserving column order, hidden columns, and edits, bounding automatically added view columns at 65,536. (#143)
- Added this hand-maintained `CHANGELOG.md`, backfilled from project history. (direct commit)

### Changed

- Replaced the manual **Find all columns** scan with automatic column discovery during background indexing as soon as a file opens. The footer shows the discovered column count as indexing progresses, wider rows append columns to the grid automatically even with filters active, and a completed index confirms the full count (capped at 65,536 columns in the view). (#144)

## [2026-11-16]

### Security

- Capped text-shaping layout sections (`MAX_LAYOUT_SECTIONS = 64`) when rendering cell whitespace indicators in `apps/quarry-egui/src/whitespace.rs`, preventing alternating marked and unmarked characters in a single cell preview from generating thousands of layout sections while keeping textual whitespace marks intact. (#142)

## [2026-11-05]

### Changed

- Locked Quarry to its light appearance even when macOS uses Dark mode, removing the dark palette and setting AppKit's `NSAppearance` to Aqua so file pickers and alerts stay light too. Updated `docs/DESIGN.md`, `docs/USER_GUIDE.md`, and `docs/CONTRIBUTING.md`. (#141)

## [2026-11-04]

### Added

- Redesigned the desktop UI with a native macOS look: unified toolbar and title bar, native macOS menu bar wired to shortcut events, system fonts with equal-width tabular digits for numeric cells, stepped **Join Files** dialog cards, and refreshed tabs, grid, status bar, empty state, notices, popovers, and dialogs. Documented the visual system in `docs/DESIGN.md`. Also fixed grid scrollbar thumb sizing, numeric alignment for exponent and edge-whitespace values, menu enablement for **Reload from Disk** and **Combine Files**, and unsaved-changes prompt focus order. (#139)

### Fixed

- Document tab VoiceOver accessible names now announce "unsaved changes" and "busy" in words instead of the visual `●` and `⋯` markers. (#140)

## [2026-10-19]

### Added

- Added **Join Files** to join two saved or current unsaved delimited files on one to sixteen matching key column pairs, with four join modes, duplicate-key expansion and exact count review, output column projection, bounded disk-spill processing, and guarded UTF-8 publication. (#137)

## [2026-10-18]

### Added

- Added **Inspect File** and validated recovery copies to locate malformed records in delimited files (including aligned UTF-16 records) and write verified recovery copies while preserving standalone inspection state across opens and quits. (#117)
- Added broader character-encoding support for Unicode (including UTF-8 and UTF-16 with native BOM handling) and legacy CSV encodings, preserving Auto detection and source signatures across saves, filters, deletions, and sorts. (#108)
- Added stable multi-column sorting with accessible sort levels and bounded edited-row key generation. (#106)

### Changed

- Filters now evaluate unsaved working cell values without saving first and refresh edited results in place, preserving the active filtered page, cell editor focus, and filtered export safety. (#107)
- Extracted shared private spill storage in `quarry-core` to support bounded file joining. (#129)

### Security

- Hardened CSV exports, staged outputs, and temporary sort and duplicate spill files so data remains owner-private before and after publication, stripping inherited macOS sharing ACLs during staging while preserving destination ACLs when replacing files. (#118)

## [2026-10-17]

### Added

- Added **Clean Up Columns** for bulk cleanup of selected columns (trimming surrounding Unicode whitespace, uppercase and lowercase conversion, and filling empty cells) with sampled previews, exact changed-cell counts, safe working copies, and Undo/Redo. (#101)
- Added subtle whitespace indicators in grid cells with a remembered all-whitespace view toggle. (#103)
- Added **Collapse repeated spaces** to **Clean Up Columns** and clarified whitespace trimming options. (#105)

## [2026-10-10]

### Added

- Added row and column insertion at a chosen position and count (with optional new column names) in the desktop app and bounded core engine, with edits, history, progress, cancellation, and guarded saves. (#95)
- Added explicit **Date / time** sorting with documented parser contracts and cancellation support. (#94)
- Added independent document tabs (up to eight files) with per-tab edits, selection, filters, background jobs, safe per-tab close and quit, native Finder working-file ownership, and APFS-aware pending output path reservations. (#93)
- Added **Combine Files** to combine two or more matching saved files in chosen order into a new file with record validation, progress, and cancellation; also fixed delimiter detection for unterminated records and preserved long-record schemas and trailing carriage returns. (#92)
- **Save As…** now writes reordered display columns in their current grid order. (#91)

## [2026-10-06]

### Added

- Published **[Quarry 0.1.0 beta 2](https://github.com/danchamorro/quarry/releases/tag/v0.1.0-beta.2)** (build 140, tag `v0.1.0-beta.2`), signed, notarized, and stapled for Apple Silicon macOS, with candidate verification reports and updated release docs. (#87, #89)
- Added complete horizontal and vertical cell grid lines, including headers and row numbers, to the desktop viewer. (#82)

### Fixed

- Fixed long cell values truncating at 120 characters after column expansion or auto-fit; grid previews now extend up to 16,384 characters while copying and editing keep the full value. (#84)
- Stabilized the filtered-export accessibility test against filter-worker timing races and recorded VMPal beta installation evidence. (#85)

## [2026-10-05]

### Added

- Published **[Quarry 0.1.0 beta 1](https://github.com/danchamorro/quarry/releases/tag/v0.1.0-beta.1)** (build 127, tag `v0.1.0-beta.1`), signed and notarized for Apple Silicon macOS, and fixed Cargo workspace member discovery in third-party notice freshness checks. (#52)
- Added beta identity indicators and **File menu → About & Feedback…** showing version, build, and source revision, copying build details, and linking to the bug form and user guide. (#53)

### Changed

- Made Quarry fully free and open source under MIT OR Apache-2.0, with all application features available in source builds and free official packaged releases. (#51)
- Connected the GitHub Wiki and centralized all future roadmap items and ideas in GitHub Projects. (#59, #80)

## [2026-09-20]

### Changed

- Documented reproducible public CSV benchmarks (`docs/BENCHMARK_DATASETS.md`) and recorded installed desktop validation and keyboard checks for build 118. (#48, #49, #50)

### Fixed

- Guarded native macOS quit (`Cmd+Q` and menu Quit) so Quarry prompts instead of discarding unsaved changes. (#49)

## [2026-09-11]

### Changed

- Improved large-file sort progress feedback and storage review, reused existing row indexes instead of re-indexing before sorting, and rejected stale source indexes before handoff. (#47)
- Ignored local benchmark CSV files and the optional GPUI comparison directory in `.gitignore`. (direct commit)

## [2026-09-10]

### Changed

- Refined toolbar panels with compact, consistent controls and clarified public beta scope and validation documentation. (#46, direct commit)

## [2026-09-08]

### Changed

- Recorded signed beta candidate build 105 validation evidence. (#44)

### Fixed

- Fixed macOS source-change warnings firing after non-content file metadata updates. (#43)

## [2026-09-07]

### Changed

- Polished the **Filters**, **Columns**, **Sort**, and **Duplicates** dialogs. (#40)
- Added beta release checks, third-party dependency license notices, and macOS signing and notice audits; honored the configured Rust toolchain in macOS preflight checks. (#41, #42)

## [2026-09-06]

### Added

- Added temporary storage location controls, disk-capacity preflight checks, and responsive storage review during background jobs. (#38)

### Changed

- Closed out pre-beta validation checklists and reconciled user and packaging guides. (#39)

## [2026-09-05]

### Added

- Added **Find & Remove Duplicates** by selected columns with extra-row count review and explicit keep-first removal. (#37)
- Added exact numeric filters and inclusive **Between** range rules. (#36)
- Added bounded **Undo** and **Redo** for individual cell and header edits. (#35)

## [2026-09-04]

### Added

- Added **Number**, **Character count**, **Word count**, **Shuffle**, and **Reverse** sorting modes. (#34)
- Added **Delete Selected Rows**. (#32)

### Fixed

- Fixed column auto-fit on files with more than 64 columns and kept the start of oversized fitted columns visible. (#33)

## [2026-09-01]

### Changed

- Refreshed roadmap documentation and planned row deletion. (#31)

## [2026-08-27]

### Changed

- Completed the desktop toolbar redesign with a compact file menu, compact format controls, consolidated column and filter actions, contextual Find & Replace controls, footer job progress, a stable toolbar row, a centered file drop zone, and updated user guide documentation. (#29, #30)

## [2026-08-25]

### Added

- Added the Quarry User Guide (`docs/USER_GUIDE.md`). (#27)

### Changed

- Improved filter grouping (same-column alternatives combined with AND across columns) and case-matching controls. (#26)

## [2026-08-23]

### Added

- Added right-click cell context actions to keep or exclude a cell's exact value. (#25)
- Added **Does not equal** filtering. (#24)
- Added 12 GB and 50 GB workflow benchmark documentation. (direct commit)

### Changed

- Accelerated large-file external sorting performance. (#23)

## [2026-08-22]

### Changed

- Refined the compact desktop grid layout, column interactions, and bounded wide-grid rendering. (#22)

### Fixed

- Fixed opening CSV documents directly from macOS Finder. (direct commit)

## [2026-08-21]

### Added

- Added direct **Split** and **Combine** column transformations with editable materialized results, structural undo and redo, improved column selection, and column ruler dividers. (#18)
- Completed direct editing and stable row sorting with hardened validation and edit safety. (#19)
- Hardened macOS desktop packaging, verification, and installation in `scripts/macos-app.sh`. (#20)

### Changed

- Softened desktop accent colors. (#21)
- Added a contributor license agreement (`docs/CLA.md`) and pull-request CLA check, later removed in #51 when Quarry moved to MIT OR Apache-2.0 without a CLA. (direct commits)

## [2026-08-19]

### Added

- Added direct cell editing in the desktop grid. (#17)

## [2026-08-18]

### Added

- Added atomic in-place **Save** (`Cmd+S`) and **Save and Close**, preserving permissions and detecting metadata-visible source changes. (#16)

## [2026-08-17]

### Added

- Added inline header editing and safe no-clobber **Save As**. (#15)
- Added safe cancellable filtered export. (#13)
- Added Quarry branding assets. (#14)

## [2026-08-16]

### Added

- Added bounded streaming filters, multiple filter predicates, and numbered columns. (#11, #12)
- Added the adaptive dense grid and bounded column visibility, width, and reorder controls. (#8, #10)
- Added bounded clipboard copying and bounded streaming search. (#5, #6)

### Changed

- Refreshed roadmap and architecture documentation. (#7)

## [2026-08-15]

### Added

- Added continuous virtual scrolling with adaptive viewport buffering and viewer file controls. (#2, direct commit)

### Changed

- Reduced live-index viewport latency and contention during background indexing. (#3)

### Fixed

- Fixed page navigation controls. (#4)

## [2026-08-14]

### Added

- Established the progressive large-file delimited engine, background indexing with live navigation, viewport benchmarks, the egui desktop viewer selection after UI bake-off, and AI-assisted development disclosure. (direct commits)
