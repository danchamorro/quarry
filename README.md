<p align="center">
  <img src="assets/quarry-wordmark.png" alt="Quarry" width="380">
</p>

Quarry is a free desktop editor and command-line toolkit for CSV, TSV, and other delimited files on macOS and Linux. Open a file larger than RAM, start reading while it indexes, then filter, edit, sort, or join it locally. For a file too large to index conveniently, open just a section by byte range.

[Download Quarry](https://github.com/danchamorro/quarry/releases) · [User guide](docs/USER_GUIDE.md) · [Documentation](docs/README.md) · [Changelog](CHANGELOG.md) · [Issues](https://github.com/danchamorro/quarry/issues)

## Download & Install

Choose a tag on [GitHub Releases](https://github.com/danchamorro/quarry/releases). Each release lists its changes, downloads, and checksums. For example, [v0.2.0-beta.3](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.3) includes these packages:

| Platform | Download | Install |
|---|---|---|
| macOS, Apple Silicon | `macos-arm64.dmg` or `.zip` | Open the disk image or unzip the archive, move **Quarry** to **Applications**, and open it. |
| Linux, including Omarchy | `linux-x86_64.tar.gz` or `linux-arm64.tar.gz` for your CPU | Verify and extract the archive, then run its `./install.sh`. The installer adds a **Quarry** launcher and the `quarry` CLI under your account. |

Save open work and quit Quarry before updating. To verify a macOS disk image, download the matching `SHA256SUMS-macos-arm64.txt` into the same directory and run:

```sh
grep '\.dmg$' SHA256SUMS-macos-arm64.txt | shasum -a 256 -c -
```

For a ZIP, use `\.zip$` instead. Continue when the downloaded filename is reported as `OK`. Linux verification, installer paths, and uninstall commands are in the [Linux & Omarchy guide](docs/LINUX_AND_OMARCHY.md).

## Working with data

- **Inspect a file.** Open CSV, TSV, pipe- or semicolon-delimited text, including read-only gzip inputs. Check the detected delimiter, header, and encoding in **Format**. Bookmark rows, wrap long cells, or turn on **Live Watch** to follow an appending writer.
- **Find the rows you need.** Search for a value, combine filters on several columns, and export the matching rows. Use **Open Section…** to work on a byte range of a much larger file. A section's boundary status determines whether edits can be saved back to its parent.
- **Make a safe edit.** Edit cells or headers, undo changes, and use **Save As…** for a separate copy. Inspect malformed records with **Inspect File & Recovery…** before creating a recovery copy.
- **Reshape data.** Sort by multiple columns, remove duplicates, split or combine columns, append files with matching schemas, or join two inputs by key. Large operations can spill to disk. Choose a volume with enough free space under **File → Temporary Storage…**.

On `main`, press **/** in the grid to filter with an expression, **Cmd/Ctrl+K** to find a command, or **Cmd/Ctrl+I** to inspect a cell. Select a rectangle with **Shift+Click** and use **Edit → Copy As** to copy visible data as TSV, CSV, JSON, SQL IN, or Markdown. These workflows landed after v0.2.0-beta.3. See the [user guide](docs/USER_GUIDE.md) for examples and shortcuts or the [guide at the beta.3 tag](https://github.com/danchamorro/quarry/blob/v0.2.0-beta.3/docs/USER_GUIDE.md) for that download.

## Screenshots

![Quarry in the macOS Light theme with a grid and row bookmarks](docs/images/quarry-macos-light.png)

[macOS Dark theme and bookmark list](docs/images/quarry-macos-dark.png) · [Quarry on Omarchy with the active Wayland desktop theme](docs/images/quarry-omarchy-wayland.png)

## Verified Benchmarks

On an Apple M3 Max with a warm OS file cache and eight workers, the headless benchmark read the first 100 rows of the 9.10 GiB weather and 11.84 GiB Hacker News datasets in under 1 ms each. Building their full structural indexes with a sidecar cache miss took 0.311 s and 0.472 s respectively. These timings measure engine operations. Desktop startup, storage speed, and cache state affect what a user sees.

- [Engine measurements, cache conditions, and baseline comparisons](docs/benchmarks/2026-11-21-phase2-engine-benchmarks.md)
- [Out-of-core sort, deduplication, replacement, and join results](docs/benchmarks/2026-11-22-phase3-out-of-core-benchmarks.md)
- [Datasets and reproduction instructions](docs/BENCHMARK_DATASETS.md)

## Build from Source

Use Rust via rustup so the repository's [pinned toolchain](rust-toolchain.toml) is selected. From the repository root:

| Target | Command |
|---|---|
| macOS desktop | `./scripts/macos-app.sh install` followed by `./scripts/macos-app.sh verify` |
| Linux desktop and CLI | Install the [build dependencies](docs/LINUX_AND_OMARCHY.md#building-from-source), then run `./scripts/linux-app.sh install` |
| CLI only, either platform | `cargo build --release --locked -p quarry-cli --bin quarry` |

Run `./target/release/quarry --help` for command syntax after building the CLI. See the [contributor guide](docs/CONTRIBUTING.md) for workspace checks and the [macOS packaging guide](docs/MACOS_PACKAGING.md) for bundle verification and rollback.

## Free, Open Source, and Local-First

Quarry processes data locally, makes no network requests, and collects no telemetry. All features are available in source builds. Source and official packages are free, and contributions use the same license terms.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Bundled dependencies have their own [third-party notices](packaging/licenses/THIRD_PARTY_NOTICES.html) and [license audit](packaging/licenses/AUDIT.md).
