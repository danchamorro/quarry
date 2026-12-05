# Homebrew Cask Verification Report (`v0.2.0-beta.9`)

Date: `2026-12-05`
Scope: End-to-end clean install, code-signing, Gatekeeper first-launch, and uninstall verification for Quarry's official macOS Homebrew tap (`danchamorro/homebrew-quarry`).

## Environment & Artifact Identity

| Property | Value |
|---|---|
| Venue | `macOS VM 1` (VMPal virtual machine, Apple Silicon `arm64`) |
| Guest OS | `macOS 27.2.1 (26B131)` |
| Homebrew version | `Homebrew 7.0.19` |
| Tap repository | `https://github.com/danchamorro/homebrew-quarry` |
| Tap commit | `db72f18` (`Casks/quarry.rb`) |
| Target release | [`v0.2.0-beta.9`](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.9) |
| Release artifact | `Quarry-v0.2.0-beta.9-macos-arm64.dmg` |
| Artifact SHA-256 | `2d70a071eba95e9c317098938239fead0f358b8dc4f2f8c1e690e07636f50a75` |
| Installed `QuarryGitRevision` | `91774e51c4c4969254e3e87ac08190f713ccc361` |
| Installed `CFBundleShortVersionString` | `0.2.0` |
| Installed `QuarryReleaseTag` | `v0.2.0-beta.9` |

## Verification Checks & Observed Results

1. **Cask style (`brew style danchamorro/quarry/quarry`):**
   - Result: `1 file inspected, no offenses detected` (exit `0`).
2. **Strict cask audit (`brew audit --cask --strict danchamorro/quarry/quarry`):**
   - Result: `0` errors, `0` warnings (exit `0`).
3. **Livecheck against signed Sparkle appcast (`brew livecheck danchamorro/quarry/quarry`):**
   - Feed: `https://updates.quarrycsv.com/appcast.xml`
   - Result: `quarry: 0.2.0-beta.9 ==> 0.2.0-beta.9` (exit `0`).
4. **Fresh untrusted tap behavior (`brew install --cask danchamorro/quarry/quarry`):**
   - Result: Homebrew 7.0.19 automatically trusted the explicitly named cask (`==> Trusted cask danchamorro/quarry/quarry`) without requiring a separate manual `brew trust` step.
5. **Clean installation (`brew install --cask danchamorro/quarry/quarry`):**
   - Result: Verified SHA-256 checksum, extracted `Quarry.app`, moved bundle to `/Applications/Quarry.app`, exited `0` (`quarry 0.2.0-beta.9`).
6. **Gatekeeper & deep signature verification:**
   - `spctl --assess --type execute --verbose=2 /Applications/Quarry.app`:
     - `/Applications/Quarry.app: accepted`
     - `source=Notarized Developer ID`
   - `codesign --verify --deep --strict --verbose=2 /Applications/Quarry.app`:
     - Validated nested `Sparkle.framework` (`Autoupdate`, `Updater.app`, `Downloader.xpc`, `Installer.xpc`) and root bundle (`valid on disk`, `satisfies its Designated Requirement`).
7. **Quarantined first launch with synthetic CSV fixture (`/tmp/quarry-brew-smoke.csv`):**
   - Opened `/Applications/Quarry.app` via `open -a /Applications/Quarry.app /tmp/quarry-brew-smoke.csv`.
   - macOS Gatekeeper displayed the expected quarantined-download confirmation (*"Homebrew Cask downloaded this file... Apple checked it for malicious software and none was detected."*).
   - Clicking **Open** launched Quarry cleanly and rendered all 3 data rows (`Rows 1–3 of 3 · 0.00 MiB · 4 of 4 columns · UTF-8`, `Index complete`, `phys_footprint 43.44 MiB`).
8. **Clean uninstall (`brew uninstall --cask quarry`):**
   - Result: Quit app cleanly, removed `/Applications/Quarry.app` (`test ! -e /Applications/Quarry.app` passed), purged cask files cleanly, and removed the temporary synthetic CSV.

## Scope & Limits

- Verified on Apple Silicon (`arm64`) only; prebuilt desktop packages do not ship Intel (`x86_64`) macOS builds.
- Version-to-version `brew upgrade --cask quarry` was checked via Homebrew's upgrade behavior and `brew livecheck`, and will be exercised live when the next beta release ships.
