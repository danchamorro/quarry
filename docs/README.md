# Quarry documentation

The guides in this checkout describe its source revision. For an installed release, choose its tag on GitHub to read the matching guides. Published downloads and version-specific notes are on [GitHub Releases](https://github.com/danchamorro/quarry/releases).

| I want to… | Start here |
|---|---|
| Install Quarry or build the CLI | [Download and install](../README.md#download--install) · [Build from source](../README.md#build-from-source) |
| Open, edit, filter, join, or recover a file | [User guide](USER_GUIDE.md) |
| Preview or export data from the shell | [CLI examples](USER_GUIDE.md#use-the-cli) |
| Look up a shortcut or write a filter expression | [Keyboard reference](USER_GUIDE.md#mouse-and-keyboard-reference) · [Query Bar and CLI syntax](USER_GUIDE.md#filter-expressions-query-bar--cli---where) |
| Install or uninstall on Linux, configure Omarchy themes, or choose scratch storage | [Linux & Omarchy](LINUX_AND_OMARCHY.md) |
| Verify a macOS bundle, update an installation, or roll back | [macOS packaging](MACOS_PACKAGING.md) |
| Test a prerelease or report a problem | [Beta tester guide](BETA_TESTER_GUIDE.md) |
| See what changed or find open work | [Changelog](../CHANGELOG.md) · [GitHub Issues](https://github.com/danchamorro/quarry/issues) |

## Development

- [Contributing](CONTRIBUTING.md) covers the workspace, local checks, and pull requests.
- [Product requirements](PRD.md) and [engineering principles](ENGINEERING_PRINCIPLES.md) describe the constraints on new work.
- [Architecture](ARCHITECTURE.md), [desktop design](DESIGN.md), and the [architecture decision records](adr/) explain how the implementation fits together and why specific designs were chosen.
- [Release checklist](BETA_RELEASE_CHECKLIST.md) covers candidate validation and publication. The [multi-target license audit](../packaging/licenses/AUDIT.md#2026-11-26-multi-target-linux-x86_64-and-arm64-gpui-notice-inventories) describes which notice inventories ship with the macOS and Linux packages.

## Measurements and validation

The [v1.0 claim ledger](V1_CLAIM_LEDGER.md) distinguishes engineering targets from measured results. To reproduce a performance measurement, start with the [benchmark datasets](BENCHMARK_DATASETS.md) and use the revision, hardware, and cache conditions in the [benchmark index](benchmarks/README.md). [File inspection and recovery validation](INSPECTION_VALIDATION.md) records the inputs and outcomes of the original recovery checks.
