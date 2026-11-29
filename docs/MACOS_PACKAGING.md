# macOS packaging and installation

## Scope

`scripts/macos-app.sh` packages the production GPUI desktop application (`apps/quarry-gpui`, [ADR 0013](adr/0013-adopt-gpui-desktop-frontend.md)) into one canonical local macOS application bundle (for Linux and Omarchy source builds, see [`docs/LINUX_AND_OMARCHY.md`](LINUX_AND_OMARCHY.md)):

| Property | Value |
|---|---|
| Product | Quarry |
| Installed path | `/Applications/Quarry.app` |
| Bundle identifier | `io.github.danchamorro.quarry` |
| Executable | `Quarry` |
| Info.plist minimum declaration | 11.0 |
| Current validated architecture | Apple Silicon (`arm64`) |
| Icon source | `assets/quarry-logo-v3.png` |

The bundle declares Quarry as an editor for macOS CSV documents. Finder,
**Open With**, and a default-app association therefore deliver CSV file-open
requests to the running application instead of rejecting the format.

The package records the Cargo version, the full-history Git commit count as its
numeric build version, the full Git commit, the built architecture, and whether
the source tree was clean. A release candidate is acceptable only when
`QuarrySourceStatus` is `clean` and `QuarryGitRevision` equals the intended
commit.

For public downloads and validation limits, select the relevant tag on
[GitHub Releases](https://github.com/danchamorro/quarry/releases). The plist
minimum is a bundle declaration. Use the release's tested OS versions when
assessing compatibility. The [release checklist](BETA_RELEASE_CHECKLIST.md)
covers validation of the exact archive.

## Prerequisites

- macOS with the Xcode command line tools.
- The Rust toolchain selected by `rust-toolchain.toml`.
- Python 3 and the pinned Cargo toolchain for the offline notice freshness check.
- A non-shallow Quarry checkout with complete Git history and `Cargo.lock`
  present.
- Quarry, including a Cargo-launched development copy, must be closed before
  installation or update.

## Build and package

From the repository root:

```bash
./scripts/macos-app.sh package
```

The command performs a locked release build, creates
`target/package/Quarry.app`, adds versioned plist metadata and the checked-in
icon and license notices, applies an ad-hoc signature without a timestamp, and
verifies the bundle.
It rechecks the Git revision and working state after compilation and stops if
either changed during the build.
Two consecutive runs from the same checkout, pinned Rust toolchain (`rust-toolchain.toml`, currently `1.100.0`), and
macOS SDK produce identical plist, executable, and icon payload hashes. The
runner-provided macOS SDK is not pinned, so this is not a claim of byte-identical
output across machines or SDK updates.

Verify a packaged candidate again with:

```bash
./scripts/macos-app.sh verify target/package/Quarry.app
```

## Install and update

```bash
./scripts/macos-app.sh install
```

The installer:

1. Acquires the exclusive per-user package lock and the application installation
   lock that every current Quarry process holds in shared mode.
2. Refuses to continue while Quarry or the legacy prototype is running.
3. Builds and verifies a fresh candidate.
4. If a current app exists, saves it as a verified rollback archive.
5. Copies and verifies a candidate beside the final destination.
6. Replaces `/Applications/Quarry.app`, restoring the prior app if replacement
   or verification fails.
7. Confirms that the installed plist and signed executable exactly match the
   candidate.
8. Removes the legacy `/Applications/Quarry Egui.app` and the staged candidate,
   leaving only the canonical installed identity active.

Concurrent package or install commands from the same user fail without touching
shared candidates, backups, or the installed application.
Quarry also fails closed when launched during installation, before opening a
window or reading an input file. Process-name checks remain for legacy builds
that do not yet participate in the installation lock.
An existing canonical or legacy bundle that fails validation is also left
untouched, and the update stops.

When a prior canonical app exists, its rollback archive is:

```text
~/Library/Application Support/Quarry/Backups/Quarry-previous.zip
```

When present, the first migration also preserves the old prototype as
`Quarry-Egui-legacy.zip` in that directory.

## Verify the installed app

```bash
./scripts/macos-app.sh verify
plutil -p /Applications/Quarry.app/Contents/Info.plist
plutil -extract QuarrySourceStatus raw /Applications/Quarry.app/Contents/Info.plist
plutil -extract QuarryGitRevision raw /Applications/Quarry.app/Contents/Info.plist
git rev-parse HEAD
open /Applications/Quarry.app
```

The verify command checks the strict code signature, canonical bundle identifier
and executable, nonempty version and source metadata, packaged icon, and
nonempty license-notice resources. Release
acceptance additionally requires the printed source status to be `clean` and
the printed app revision to equal `git rev-parse HEAD`; those two comparisons
remain explicit manual gates.

## License resources

Local packages include these files in `Contents/Resources/Licenses/`:

- `LICENSE-MIT` and `LICENSE-APACHE`, copied unchanged from the repository.
- `THIRD_PARTY_NOTICES.html`, generated from the locked macOS dependencies and
  the additional font notices recorded in the license audit.
- `Rust/`, containing runtime copyright/license resources from the
  inspected pinned Rust toolchain (`rust-toolchain.toml`) and its pinned sources. The
  [audit's runtime table](../packaging/licenses/AUDIT.md#rust-runtime-resources)
  records their provenance, including backtrace and compiler-builtins notices.

Before packaging, the notice freshness check must pass:

```bash
./scripts/generate-notices.sh --check
```

This check establishes that the checked-in notice artifact matches its recorded
inputs. It does not establish that every attribution question has been resolved.
The locked ARM64 `quarry-gpui` inventory has a recorded source review.
`./scripts/generate-notices.sh --release-check` checks freshness and requires
the exact manifest hash recorded in `packaging/licenses/reviewed.sha256`.
Regeneration never renews this review record. This is an inventory gate,
separate from candidate validation and release authorization.
Follow the audit and regeneration instructions in
[the license audit](../packaging/licenses/AUDIT.md) when dependencies or bundled
assets change. Do not replace missing upstream copyright information with
invented attribution or silently accept generic template text as complete.

Normal packaging uses the checked-in artifact and does not install a license
tool or download notice text. The installer still verifies older applications
as rollback sources using their identity and signature; older packages may lack
these new resources and will not pass the expanded current `verify` command.
The macOS inventory covers `aarch64-apple-darwin`. Packaging checks
that it matches the native build target; other architectures need their own
reviewed inventory before packaging can proceed. The same guard checks the
compiler release against the Rust runtime notices. Compiler discovery runs in
the build checkout and honors `RUSTC`; a different release requires a new audit.

## Packaged-app smoke test

Use a disposable CSV outside Documents to avoid unrelated privacy prompts.
Launch `/Applications/Quarry.app`, then:

1. Open the disposable CSV.
2. Edit one existing cell directly in the grid.
3. Sort one selected numbered column.
4. Save As to a new path.
5. Verify the source bytes are unchanged and the new file has the exact edit
   and order.
6. Quit Quarry.
7. Relaunch `/Applications/Quarry.app` and reopen the saved file.
8. Confirm the file is clean and retains the edit and sort order.

The [GPUI cutover report](benchmarks/2026-11-23-phase4b3-gpui-cutover-verification.md) records the installation, rollback, and Finder routing checks for the switch to the shipping frontend.

## Rollback

To restore the previous verified installation archive (`Quarry-previous.zip`) directly:

```bash
./scripts/macos-app.sh rollback
```

To select a different verified backup, quit Quarry and run
`./scripts/macos-app.sh rollback /path/to/backup.zip`. Check the restored
bundle’s `QuarryGitRevision` against the revision you intended to recover.

## Cutting a milestone release

1. Select a new version tag for the intended clean commit on `main`. Pushing the tag triggers the [release workflow](../.github/workflows/release.yml). It checks the reviewed notice inventories, extracts notes from the changelog, and prepares a draft GitHub Release.
2. The workflow packages Linux tarballs for both architectures. With macOS signing credentials configured in the GitHub release environment, it also builds and uploads the signed Apple Silicon artifacts.
3. For local signing, use the same clean tagged commit and run `./scripts/macos-app.sh release --tag "$TAG"`, with `TAG` set to that release tag. The command signs with Developer ID and a secure timestamp, notarizes, staples, checks Gatekeeper, and writes the ZIP, DMG, checksums, and manifest under `target/release-artifacts/$TAG/`.
4. Verify the exact archives, attach the approved assets and matching checksums to the draft, and test the quarantined macOS download through normal first launch. Record the OS, architecture, checksum, and observed result. Follow the [release checklist](BETA_RELEASE_CHECKLIST.md) before publication.

## Signing setup

Local package and install commands use ad-hoc signing. The release command
uses a Developer ID Application signing identity with its private key and a
Keychain notarization profile. To inspect available identities and configure
the profile interactively:

```sh
security find-identity -v -p codesigning
xcrun notarytool store-credentials "quarry-notary"
```

Keep signing credentials in Keychain or the release workflow's configured
secrets. Follow the [release checklist](BETA_RELEASE_CHECKLIST.md) for download
and first-launch verification.
