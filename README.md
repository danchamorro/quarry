<p align="center">
  <img src="assets/quarry-wordmark.png" alt="Quarry" width="380">
</p>

<p align="center">
  <strong>A free, open-source, GPU-accelerated desktop and CLI editor for multi-gigabyte CSV, TSV, and delimited text files on macOS and Linux (including Omarchy).</strong>
</p>

<p align="center">
  <a href="https://quarrycsv.com"><strong>Website</strong></a> ·
  <a href="#quick-download"><strong>Download</strong></a> ·
  <a href="https://www.youtube.com/playlist?list=PLQIXHiwSdctM">Feature demos</a> ·
  <a href="docs/USER_GUIDE.md">User Guide</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="https://github.com/sponsors/danchamorro"><strong>♡ Sponsor</strong></a>
</p>

<p align="center">
  <sub>Every feature free · <a href="LICENSE-MIT">MIT</a> OR <a href="LICENSE-APACHE">Apache-2.0</a> · Zero telemetry · Offline by default (optional signed updates)</sub>
</p>

Quarry opens, searches, filters, cleans, sorts, deduplicates, joins, splices, and edits delimited files that are tens of gigabytes—or terabytes via bounded section windows—without loading the entire file into memory. It is written in native Rust with a GPU-rendered [GPUI](docs/adr/0013-adopt-gpui-desktop-frontend.md) frontend, parallel SIMD structural indexing, bounded out-of-core disk spilling, and atomic file-safety guards.

## Quick download

| Platform | Get Quarry `v0.2.0-beta.10` |
|---|---|
| **macOS** (Apple Silicon) | `brew install --cask danchamorro/quarry/quarry` · or [signed `.dmg`](https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.10/Quarry-v0.2.0-beta.10-macos-arm64.dmg) |
| **Ubuntu 24.04+ / Debian** (glibc 2.39+) | [`.deb` x86_64](https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.10/Quarry-v0.2.0-beta.10-linux-x86_64.deb) · [`.deb` arm64](https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.10/Quarry-v0.2.0-beta.10-linux-arm64.deb) |
| **Omarchy / Linux** (glibc 2.39+) | [`.tar.gz` x86_64](https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.10/Quarry-v0.2.0-beta.10-linux-x86_64.tar.gz) · [`.tar.gz` arm64](https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.10/Quarry-v0.2.0-beta.10-linux-arm64.tar.gz), then `./install.sh` |

Developer ID signed & notarized on macOS, with SHA-256 checksums and SLSA build provenance on every asset. [Full install & verification steps ↓](#download--install) · [All Releases](https://github.com/danchamorro/quarry/releases)

---

## Demo

*Real Quarry footage on Omarchy Linux, 1:45 with sound: opening a 7.07 GiB, 72,000,000-row CSV, jumping to row 50,000,000, Query Bar filtering, Pretty JSON inspection, a two-file join, Live Watch, Smart Copy, the CLI, the Command Palette, and Omarchy theme sync, plus the measured index and join results.*

<p align="center">
  <a href="https://quarrycsv.com/#film">
    <img src="docs/images/quarry-film-thumbnail.jpg" alt="Watch the 1:45 Quarry product film on quarrycsv.com" width="880">
  </a>
</p>

▶ **[Watch all feature demos on YouTube](https://www.youtube.com/playlist?list=PLQIXHiwSdctM)** — including Query Bar filtering, Pretty JSON Cell Inspector, live Omarchy theme sync, Command Palette & Focus Mode, visual multi-file Hash-Join, pinned columns, and semantic value tinting.

> Quarry is free and always will be. If it saves you time, [sponsoring on GitHub](https://github.com/sponsors/danchamorro) helps fund ongoing development and Apple Developer notarization—it is completely optional and never unlocks or gates any features.

---

## Screenshots

### macOS — Light Theme
*Clean grid with full horizontal and vertical grid lines, semantic value tinting, right-aligned tabular numeric typography, session row bookmarks (`Bookmarks (3)`), and the Live Resource HUD (`phys_footprint`, free disk).*

![Quarry on macOS in Light theme](docs/images/quarry-macos-light.png)

### macOS — Dark Theme & Session Row Bookmarks
*WCAG AA Dark palette with full grid lines, semantic value tinting, and the floating `Bookmarks` popover showing byte-offset anchors for quick navigation across large files.*

![Quarry on macOS in Dark theme with Bookmarks popover](docs/images/quarry-macos-dark.png)

### Linux / Omarchy — Native Wayland on Hyprland
*Native Wayland rendering on Hyprland with the Omarchy Tokyo Night theme, Linux in-window menu bar, full grid lines with semantic value tinting, multi-tab workspace, and live `VmRSS` and disk telemetry.*

![Quarry on Linux and Omarchy native Wayland with live Omarchy theme sync](docs/images/quarry-omarchy-wayland.png)

---

## Download & Install

Prebuilt releases for **macOS (Apple Silicon)** and **Linux / Ubuntu / Omarchy (`x86_64` & `arm64`)** are available on [GitHub Releases](https://github.com/danchamorro/quarry/releases) (latest: **[v0.2.0-beta.10](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.10)**)—no Rust toolchain required. Save open work and quit Quarry before manually updating an existing installation. Starting with `v0.2.0-beta.9`, packaged installs also include opt-in in-app updates (**Quarry → Check for Updates…** and **Quarry → Update Settings…**).

### macOS (Apple Silicon)

**Homebrew (official tap):**

```bash
brew install --cask danchamorro/quarry/quarry
```

The [Homebrew tap](https://github.com/danchamorro/homebrew-quarry) installs the Developer ID signed, Apple-notarized `.dmg` from GitHub Releases and supports `brew upgrade --cask quarry` as well as optional in-app Sparkle 2 updates.

**Direct download (`.dmg` or `.zip`):**

1. Download **`Quarry-v0.2.0-beta.10-macos-arm64.dmg`** (or `.zip`) from [GitHub Releases](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.10).
2. Open the `.dmg` and drag **Quarry** into **Applications** (or if you downloaded the `.zip`, extract it and move `Quarry.app` into **Applications**).
3. Launch **Quarry**—official releases are Developer ID signed, Apple-notarized, and stapled.

Optionally download `SHA256SUMS-macos-arm64.txt` into the same directory and verify your download from there:

```bash
grep '\.dmg$' SHA256SUMS-macos-arm64.txt | shasum -a 256 -c -
```

Use `\.zip$` for the ZIP archive, and continue when the downloaded filename is reported as `OK`.

### Linux, Ubuntu & Omarchy (`x86_64` & `arm64`)

**Ubuntu 24.04 LTS+ & Debian (`.deb` package, glibc 2.39+):**

Download **`Quarry-v0.2.0-beta.10-linux-x86_64.deb`** (most desktops/laptops) or **`Quarry-v0.2.0-beta.10-linux-arm64.deb`** along with its matching `SHA256SUMS-linux-*.txt` from [GitHub Releases](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.10), then verify and install (`apt` resolves `libxkbcommon-x11-0` and all runtime libraries automatically):

```bash
ARCH="x86_64" # or "arm64"
DEB="Quarry-v0.2.0-beta.10-linux-${ARCH}.deb"
awk -v file="$DEB" 'substr($0, 67) == file' "SHA256SUMS-linux-${ARCH}.txt" | sha256sum -c - &&
  sudo apt-get install -y "./${DEB}"
```

Remove cleanly at any time (keeping `~/.config/quarry`) with `sudo apt-get remove quarry-editor`. If you previously installed an earlier `.tar.gz` bundle into `~/.local`, run `"${XDG_DATA_HOME:-$HOME/.local/share}/doc/quarry/uninstall.sh"` first so `~/.local/bin` and `~/.local/share/applications` do not shadow the `.deb` package.

**Universal Linux & Omarchy (`.tar.gz` user install):**

1. Download **`Quarry-v0.2.0-beta.10-linux-x86_64.tar.gz`** or **`Quarry-v0.2.0-beta.10-linux-arm64.tar.gz`** along with its matching `SHA256SUMS-linux-*.txt` from [GitHub Releases](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.10).
2. From the directory containing the downloaded files, verify, extract, and run the included user installer:

```bash
ARCH="x86_64" # or "arm64"
ARCHIVE="Quarry-v0.2.0-beta.10-linux-${ARCH}.tar.gz"
awk -v archive="$ARCHIVE" 'substr($0, 67) == archive' "SHA256SUMS-linux-${ARCH}.txt" | sha256sum -c - &&
  tar -xzf "$ARCHIVE" &&
  cd "${ARCHIVE%.tar.gz}" &&
  ./install.sh
```

This installs the GPU-rendered desktop app (`~/.local/bin/quarry-gpui`), the headless CLI (`~/.local/bin/quarry`), an XDG launcher entry (**Quarry** in GNOME Overview, Omarchy's app launcher / Walker, and *"Open With"* for `.csv`/`.tsv`), the app icon, and third-party notices into `~/.local/bin` and `${XDG_DATA_HOME:-~/.local/share}` without needing `sudo` once runtime libraries are present. On a stock **Ubuntu** desktop (24.04 LTS+), `./install.sh` checks required shared libraries before copying files and stops with a `sudo apt-get install -y` command (including `libxkbcommon-x11-0`) if any are missing. On Omarchy, choose **View → Theme → Omarchy** to follow your active theme live. To uninstall cleanly (keeping `~/.config/quarry`), run `"${XDG_DATA_HOME:-$HOME/.local/share}/doc/quarry/uninstall.sh"`.

See the [Linux & Omarchy Guide](docs/LINUX_AND_OMARCHY.md) for GNOME Wayland and Hyprland notes, local `.deb` builds (`./scripts/linux-app.sh deb`), theme sync, system-wide `--prefix /usr/local` installs, and AT-SPI accessibility, or jump to [Build from Source](#build-from-source) below.

---

## Free, Open Source, and Local-First

- **Dual-licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE):** Quarry is completely free and open source. Every feature is available in source builds and official releases free of charge—no paid editions, no license keys, no paywalled features, and no Contributor License Agreement (CLA).
- **Offline by default, zero telemetry:** Quarry runs 100% locally, collects zero telemetry, and makes zero unsolicited network calls. Fresh launches make no outbound connections, and source/dev builds disable automatic checks; packaged releases offer optional, opt-in update checks (and manual **Quarry → Check for Updates…**) against Ed25519-signed static feeds at `https://updates.quarrycsv.com/` (**Quarry → Update Settings…**). Release dependency graphs across four build targets (`cargo tree -i`) verify zero HTTP/TLS transport crates in Quarry's shipping targets ([v1.0 Claim Ledger](docs/V1_CLAIM_LEDGER.md)).
- **Audited third-party attribution:** All bundled third-party notices are checked in and verified under [`packaging/licenses/`](packaging/licenses/AUDIT.md).

---

## What Quarry Can Do Today

| Area | Capabilities on `main` |
|---|---|
| **Desktop & Platforms** | Native GPU-rendered Rust app (`apps/quarry-gpui`) for **macOS** and **Linux / Ubuntu / Omarchy** (native Wayland on GNOME, Hyprland, and KDE with adaptive client-side window controls on floating Wayland desktops, crisp fractional scaling, XDG portals, AccessKit accessibility on macOS and Linux AT-SPI). |
| **Themes, Grid & Typography** | Built-in **Light**, WCAG AA **Dark**, **System**, hardened live **Omarchy** theme sync, and local **Custom TOML Themes** (`View → Theme → Custom Themes…`, validated against WCAG AA `>= 4.5:1`). Full horizontal/vertical grid lines, left-pinned columns (up to 8), frozen multi-row header bands (up to 16), opt-in **Semantic Value Tinting**, **Focus Mode** (`>= 95%` data viewport), right-aligned OpenType `tnum` tabular numeric columns, adaptive word wrap, and `Show All Whitespace` inspection. |
| **Multi-Window & Scale** | Single-process multi-window workbench supporting **up to 200 open tabs** with automatic idle-tab dormancy (preserving edits on dirty tabs under explicit overlay/scratch caps) and an internal `< 128` open-file-descriptor reservation budget. |
| **Engine & Indexing** | Parallel positional `pread`/`seek_read` I/O (no `mmap` on user source files, preventing `SIGBUS` on external truncation), 64-byte SIMD (Apple Silicon NEON / x86_64 AVX2) structural indexing, and an optional privacy-preserving **persistent sidecar index cache** (owner-only `0700`/`0600`, stores file identity metadata, offsets, and hashes—never filenames or cell text). |
| **Large-File Control, Sections & Live Watch** | **Pause / Resume Indexing** without blocking background threads, a **Live Resource HUD** (`phys_footprint` / `VmRSS` and per-volume free disk), **Open Section…** (`Bytes`–`TiB`, verified on a 20 TiB sparse file) with outward line-boundary snapping, `Verified` vs `Speculative` trust badges, **Verify Section Boundary**, **Save Section As New File**, `Verified`-only **Guarded Section Splice-Save** (APFS CoW / Linux `FICLONE` with streaming fallback), and opt-in **Live Watch Mode** (`Cmd/Ctrl+Shift+L`) to stream appended rows from active writers. |
| **Navigation, Keybindings, Bookmarks & Command Palette** | Native arrow-key grid cursor navigation, opt-in persisted **Vim Motions** (`hjkl`, `gg`, `G`, `0`, `$`, `n`/`N`), local TOML **Custom Keybindings** (`View → Keybindings…`, `keymap.toml`, with conflict diagnostics and OS/input-shortcut guards), fuzzy **Command Palette** (`Cmd/Ctrl+K`), **Go to Row / Column** (`Cmd/Ctrl+L` or `#` prefix), and **Session Row Bookmarks** (up to 10,000 bookmarks per document, `#` gutter markers, `Bookmarks` popover, `Cmd/Ctrl+B`, `Cmd/Ctrl+]`, `Cmd/Ctrl+[`, preserved across edits, filters, and tab dormancy). |
| **Cell Inspection, Selection & Smart Copy** | Docked **Cell Inspector** drawer (`Cmd/Ctrl+I`) with streaming Pretty JSON, stack-trace, and Markdown highlighting, lazy **Hover-to-Peek** tooltips for truncated and multiline cells, display-space rectangular cell-range selection (`Shift+Click` / `Shift+Arrow`), and **Smart Copy** (`Edit → Copy As`: TSV, CSV, JSON, SQL IN, Markdown). |
| **[CSV to JSON and JSON Lines](docs/USER_GUIDE.md#convert-csv-to-json-or-json-lines)** | Match an example API payload, shape nested objects, preview real values, check every row and export. Reuse the desktop preset with `quarry convert` and generate TypeScript types or JSON Schema. |
| **Editing & Safety** | Direct cell editing (including multiline values), header renaming, **Undo / Redo**, atomic **Save / Save As / Save As UTF-8**, **Discard Changes**, source-modification conflict detection, and **Inspect File & Recovery…** for broken or malformed records. |
| **Search, Query Bar & Filtering** | Inline **Query Bar** (`Cmd/Ctrl+Shift+F`, `/` Quick Filter) with SQL-like `AND` / `OR` expressions, ranges, and bounded opt-in regular expressions synced two-way with the **Filters** popover (plus CLI `quarry filter` / `quarry export --where`); overlay-aware literal **Find**, **Replace in Cell**, and **Replace All** (plus CLI `quarry search --regex`), exact arbitrary-precision decimal numeric rules, and **Export Filtered…**. |
| **Out-of-Core Transforms** | Adaptive **300 MB** in-RAM fast path with automatic bounded out-of-core disk spilling and a persisted scratch directory (`File → Temporary Storage…`). Stable multi-column **Sort** (1–16 levels: Text, exact Number, Natural, Date / time, Character count, Word count, Shuffle, Reverse), **Find & Remove Duplicates** (selected columns or whole rows), **Clean Selected Columns** (Trim, Collapse spaces, Uppercase, Lowercase, Fill empty), **Split**, **Combine**, **Move**, **Insert**, and **Delete** rows or columns. |
| **Multi-File & Formats** | **Split File…** (`File → Split File…`, split by row count or bookmarks with part preview, header modes, and optional footer), **Combine Files…** (exact-schema streaming append), **Join Files…** (Inner, Left, Right, Full with searchable column pickers, compound keys, preview, and partitioned multi-threaded hash-join + sort-merge skew fallback), direct read-only **`.csv.gz`** reading, and **UTF-8**, **UTF-16 LE/BE**, **Windows-1252**, and **ISO-8859-1** encodings, [suggested from the first rows](docs/USER_GUIDE.md#character-encodings) when a file does not look like UTF-8 (on `main`). [Format profiles](docs/USER_GUIDE.md#save-format-settings-as-a-profile) save delimiter, header, preamble, and encoding settings for the desktop app and `--format-profile` in the CLI (on `main`, not yet in `v0.2.0-beta.10`). |
| **In-App Updates (Opt-In)** | Offline on first launch with a one-time second-launch opt-in prompt, **Quarry → Check for Updates…**, **Quarry → Update Settings…** (stable/beta toggle), and Command Palette actions backed by Ed25519-signed static feeds (`https://updates.quarrycsv.com/`): native **Sparkle 2** upgrades on macOS (EdDSA + Developer ID verification and unsaved-edit relaunch protection) and a signed update banner on Linux with **Download**, **Release Notes**, persisted **Dismiss**, and SHA-256-verified **Copy Update Command** for `.deb` and `.tar.gz` installs. |

> **Note:** All capabilities listed above are included in **[v0.2.0-beta.10](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.10)**. See the [User Guide](docs/USER_GUIDE.md) for usage details.

---

## Verified Benchmarks

Public-dataset workloads below were measured on real ClickHouse datasets (`weather`, **9.10 GiB**, 131,985,330 rows; `hacker-news`, **11.84 GiB**, 28,737,558 rows) using the headless benchmark runner on Apple M3 Max (warm OS page cache, `--threads 8`), with 14/14 output-producing workloads matching the Phase 1 single-threaded golden SHA-256 baseline.

| Workload | Weather (9.10 GiB · 132.0M rows) | Hacker News (11.84 GiB · 28.7M rows) | Peak RSS |
|---|---:|---:|---:|
| **First 100 rows (bootstrap)** | `0.787 ms` | `0.772 ms` | — |
| **Full structural index (cold sidecar miss)** | `0.311 s` (`29.22 GiB/s`) | `0.472 s` (`25.12 GiB/s`) | `20.2–25.0 MiB` |
| **Sidecar cache hit + seek to row 100M / 20M** | `19.1 ms` wall (`4.4 ms` cache load) | `20.8 ms` wall (`5.5 ms` cache load) | `5.1–6.2 MiB` |
| **Random 100-row viewport read (p95)** | `0.231 ms` | `0.325 ms` | `6.4–7.8 MiB` |
| **Find (absent literal scan)** | `0.303 s` | `0.510 s` | — |
| **Multi-column AND Filter** | `1.086 s` | `1.617 s` | — |
| **Replace All (full rewrite)** | `2.800 s` op / `3.121 s` cmd (`60.2×` cmd vs Phase 1) | `2.760 s` op / `3.207 s` cmd (`14.0×` cmd vs Phase 1) | `178.9–193.2 MiB` |
| **Stable Number Sort (out-of-core)\*** | `50.968 s` op / `146.046 s` cmd (`5.51×` cmd vs Phase 1) | `38.974 s` op / `90.254 s` cmd (`1.89×` cmd vs Phase 1) | `164.5–172.1 MiB` |
| **Delete Duplicates (out-of-core)** | `120.677 s` op / `121.441 s` cmd (`2.18×` cmd vs Phase 1) | `74.870 s` op / `75.822 s` cmd (`4.66×` cmd vs Phase 1) | `174.3–194.3 MiB` |

*\*Note: For Stable Number Sort, `quarry-bench sort-save-as` runs an independent post-sort full-file re-index and dual-fingerprint verification pass inside the command time (`146.046 s` Weather / `90.254 s` Hacker News); the parallel sort operation wall times alone are `50.968 s` and `38.974 s`. Speedup ratios compare whole-command wall times against the matched Phase 1 single-threaded baseline.*

Partitioned multi-threaded **Hash-Join** with automatic sort-merge skew fallback (measured separately via the `join_acceptance` benchmark binary on synthetic suites on the same Apple M3 Max host, 100% parity against an independent streaming SHA-256 fixture oracle):
- **18 GiB large join:** `19.40 s` (`4.99×` faster than sort-merge baseline), `16.30 MiB` peak RSS, `9.68 GB` peak temp disk.
- **10M rows/side narrow join:** `12.49 s` (`33.8×` faster than sort-merge baseline), `490.52 MiB` peak RSS (under the 512 MiB cap).

<details>
<summary>Benchmark methodology, reports, and full evidence archive</summary>

- All Phase 2 & 3 CLI measurements above were run on bare-metal Apple M3 Max (warm cache, 8 workers) with full environment metadata and SHA-256 parity tables:
  - [Phase 1 public ClickHouse single-threaded baseline](docs/benchmarks/2026-11-21-phase1-public-datasets-baseline.md)
  - [Phase 2 engine benchmarks (SIMD indexing, sidecar cache, parallel find/filter)](docs/benchmarks/2026-11-21-phase2-engine-benchmarks.md)
  - [Phase 3 out-of-core benchmarks (parallel sort, dedup, replace-all, 300 MB budget, hash-join)](docs/benchmarks/2026-11-22-phase3-out-of-core-benchmarks.md)
  - [Phase 4B-3 GPUI cutover verification (macOS ARM64 & Linux/Omarchy Wayland, 200-tab RSS/FD, AT-SPI/AccessKit, zero-socket audit)](docs/benchmarks/2026-11-23-phase4b3-gpui-cutover-verification.md)
  - [Public ClickHouse dataset setup and reproduction commands](docs/BENCHMARK_DATASETS.md)
- Additional capability coverage and benchmark index:
  - [50 GB capability suite](docs/benchmarks/2026-08-22-50gb-capability-suite.md)
  - [Compressed `.csv.gz` validation](docs/benchmarks/2026-11-20-compressed-files.md)
  - [Benchmark & verification report index](docs/benchmarks/README.md)

</details>

---

## Build from Source

Quarry pins its Rust toolchain in [`rust-toolchain.toml`](rust-toolchain.toml) (currently **Rust `1.100.0`**). Install `rustup` first if you do not have it.

### macOS (from Source)

Build, package, install into `/Applications/Quarry.app`, and verify the local bundle:

```bash
git clone https://github.com/danchamorro/quarry.git
cd quarry
./scripts/macos-app.sh install
./scripts/macos-app.sh verify
open /Applications/Quarry.app
```

See [macOS Packaging & Verification](docs/MACOS_PACKAGING.md) for ad-hoc vs Developer ID signing, rollback archives (`./scripts/macos-app.sh rollback`), and third-party license bundling.

### Linux & Omarchy (from Source)

Build and install the desktop app, CLI, `.desktop` entry, and icon into `~/.local` in one command:

```bash
git clone https://github.com/danchamorro/quarry.git
cd quarry
./scripts/linux-app.sh install
```

See the [Linux & Omarchy Guide](docs/LINUX_AND_OMARCHY.md) for system build dependencies on Arch/Omarchy and Ubuntu/Debian.

### CLI (`quarry-cli`)

The prebuilt Linux bundle installs `quarry` automatically into `~/.local/bin/quarry`. To build the headless CLI directly from source on macOS or Linux:

```bash
cargo build --release --locked -p quarry-cli --bin quarry
./target/release/quarry --help
```

---

## Documentation

- [Documentation index](docs/README.md) — map of every guide, ADR, ledger, and evidence report
- [User Guide](docs/USER_GUIDE.md) — complete desktop and CLI workflows, shortcuts (macOS & Linux), query bar, filters, sorting, sections, bookmarks, and safety guards
- [Linux & Omarchy Guide](docs/LINUX_AND_OMARCHY.md) — building, native Wayland/Hyprland ergonomics, live Omarchy theme sync, and AT-SPI
- [macOS Packaging Guide](docs/MACOS_PACKAGING.md) — bundling, verification, rollback, and signing
- [Architecture](docs/ARCHITECTURE.md) — streaming engine, parallel positional I/O, SIMD indexing, sidecar cache, bounded memory, and atomic saves
- [Design System](docs/DESIGN.md) — Light, Dark, and Omarchy semantic palettes, GPUI layout, typography, and accessibility
- [Architecture Decision Records (`docs/adr/`)](docs/adr/) — key technical decisions (`ADR 0001`–`ADR 0016`)
- [Benchmark & Verification Reports](docs/benchmarks/README.md) & [Benchmark Datasets](docs/BENCHMARK_DATASETS.md) — methodology, engine comparisons, and reproduction commands
- [v1.0 Claim Contract Ledger](docs/V1_CLAIM_LEDGER.md) — quantitative and behavioral engineering contracts with evidence links
- [Product Requirements](docs/PRD.md) & [Engineering Principles](docs/ENGINEERING_PRINCIPLES.md)
- [Beta Tester Guide](docs/BETA_TESTER_GUIDE.md) & [GitHub Releases](https://github.com/danchamorro/quarry/releases)
- [Inspect File Validation](docs/INSPECTION_VALIDATION.md) — acceptance evidence for inspection and recovery copies
- [Changelog](CHANGELOG.md) & [Open GitHub Issues](https://github.com/danchamorro/quarry/issues)
- [Contributing](docs/CONTRIBUTING.md) & [GitHub Wiki](https://github.com/danchamorro/quarry/wiki)

---

## License

Dual-licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE), at your option. Third-party notices are maintained in [`packaging/licenses/THIRD_PARTY_NOTICES.html`](packaging/licenses/THIRD_PARTY_NOTICES.html) and audited in [`packaging/licenses/AUDIT.md`](packaging/licenses/AUDIT.md).
