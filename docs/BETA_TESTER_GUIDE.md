# Testing a Quarry beta

## Release and compatibility

<a id="candidate-and-compatibility"></a>

Choose a tag and the download for your operating system and CPU on [GitHub Releases](https://github.com/danchamorro/quarry/releases). The v0.2.0 GPUI series provides Apple Silicon macOS archives (`.dmg` and `.zip`), Linux `.tar.gz` bundles for `x86_64` and `arm64` starting with `v0.2.0-beta.2`, and Linux `.deb` packages starting with `v0.2.0-beta.8`. The tag identifies the code in the archive. The guide on `main` may describe features added later.

## Install or update

1. For fresh installs (or updating from `v0.2.0-beta.8` or earlier), save your work, quit Quarry, and download the archive and its matching checksum file from the same release. Follow the [macOS install instructions](../README.md#download--install) or [Linux install instructions](LINUX_AND_OMARCHY.md#installing-a-prebuilt-release-recommended).
2. Starting with `v0.2.0-beta.9`, packaged installs support opt-in update checks via **Quarry → Check for Updates…** (or automatic daily checks under **Quarry → Update Settings…**; fresh launches stay offline until you opt in or run a manual check):
   - **macOS:** Sparkle 2 verifies and installs the update in-app and relaunches Quarry (prompting first if you have unsaved edits).
   - **Linux:** Quarry displays a signed update banner with **Download** (opens the release download URL), **Release Notes**, and **Copy Update Command** (copies a SHA-256-verified shell command to run in your terminal for `.deb` or `.tar.gz` installs).
3. Launch the installed **Quarry** from Applications on macOS or the app launcher on Linux. If launch fails, record the exact message. Leave platform security settings in place.
4. Choose **Quarry → About Quarry → Copy Build Details**. Record the tag, OS version, CPU architecture, and whether this was a fresh install or an update.

## What to test

Use a small synthetic file with a header, quoted delimiters, a multiline field, blanks, and Unicode. Keep the original and record its checksum. For example, run `shasum -a 256 sample.csv` on macOS or `sha256sum sample.csv` on Linux.

1. Open the file through the app. Check its headers, visible values, and number of data rows.
2. Edit a value and a header. Undo and redo each edit, choose **Save As…**, then reopen the copy. Compare its values and verify the original checksum.
3. Hide and reorder columns. Filter by a text value and a numeric range, export the matches, and check which rows were written.
4. Clear the filter, sort, and review duplicates. Check ties, header retention, and the effect of Undo.
5. On a larger synthetic file, cancel a long operation before publication. Check that the source still opens and the destination contains no partial output.

Consult the [user guide](USER_GUIDE.md) at your tag for individual controls. The [release checklist](BETA_RELEASE_CHECKLIST.md) describes how maintainers record acceptance for each archive.

## Report a problem

Include the build details, OS, and smallest steps that reproduce the problem. Describe what you expected, what you saw, and whether the source file or unsaved edits changed. For slow operations, include file size, elapsed time, available disk space, and the operation shown in the status bar. Redact paths, cell values, and screenshots before posting to the [public bug form](https://github.com/danchamorro/quarry/issues/new?template=bug_report.yml).
