# Quarry on Linux and Omarchy

Quarry runs natively on Linux (`x86_64` and `arm64`) and [Omarchy](https://omarchy.org/) as a GPU-accelerated **Wayland** application built with Rust and GPUI (`apps/quarry-gpui`).

![Quarry running natively on Omarchy Wayland with live tokyo-night theme sync](images/quarry-omarchy-wayland.png)

## Highlights on Linux & Omarchy

- **Native Wayland (GNOME, Hyprland, and KDE; `xwayland: false`):** No XWayland blur. Supports fractional display scaling (`1.2×`, `1.5×`, `2.0×`), tiling window manager ergonomics cleanly, and integrated client-side window controls (draggable titlebar, minimize, maximize/restore, right-click window menu, and unsaved-edit-guarded close) automatically when the compositor uses client-side decorations such as Ubuntu GNOME Wayland. Under server-side decoration compositors (such as Hyprland/Omarchy or KDE), Quarry keeps the compact menu bar without duplicate window buttons.
- **Live Omarchy theme sync:** Select **View → Theme → Omarchy** to follow your active Omarchy theme automatically. Theme changes reload live without restarting Quarry.
- **Live Watch Mode:** Opt-in append-only watching of actively growing CSV/TSV writers through native Linux `inotify`, with provisional tail handling, scroll-preserving tail follow, and rename-rotation or truncation recovery (`Ctrl+Shift+L`).
- **Native desktop integration:** Uses XDG desktop portals for file pickers, in-window application menus (`Quarry`, `File`, `Edit`, `Data`, `View`, `Window`), and Linux **AT-SPI** (`accesskit_unix`) accessibility.
- **Live Resource HUD:** Displays real-time Linux `VmRSS` alongside per-volume free disk space and active/dormant tab counts.
- **CoW section splice-save:** Uses Linux `FICLONE` copy-on-write reflinks when supported by the filesystem (such as Btrfs or XFS), with a bounded streaming fallback on ext4 and other filesystems.
- **Offline by default, zero telemetry:** Zero unsolicited outbound network calls and zero telemetry. Starting with `v0.2.0-beta.9`, packaged builds offer optional, opt-in update checks against Ed25519-signed static feeds (`https://updates.quarrycsv.com/`) via **Quarry → Check for Updates…** and **Quarry → Update Settings…**, showing a dismissible banner with **Download**, **Release Notes**, and a SHA-256-verified **Copy Update Command** tailored to `.deb` or `.tar.gz` installs.

---

## Installing a Prebuilt Release (Recommended)

Choose the tarball matching the output of `uname -m`. Pick `x86_64` for an x86-64 desktop or `arm64` for an `aarch64` machine.

1. Download the tarball and its matching `SHA256SUMS-linux-*.txt` from the [beta.10 release](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.10).
2. From the directory containing the downloaded files, verify the checksum and run the included user installer:

```bash
ARCH="x86_64" # or "arm64"
TAG="v0.2.0-beta.10" # set to the downloaded release tag
ARCHIVE="Quarry-${TAG}-linux-${ARCH}.tar.gz"
awk -v archive="$ARCHIVE" 'substr($0, 67) == archive' "SHA256SUMS-linux-${ARCH}.txt" | sha256sum -c - &&
  tar -xzf "$ARCHIVE" &&
  cd "${ARCHIVE%.tar.gz}" &&
  ./install.sh
```

By default `./install.sh` installs cleanly into `~/.local/bin` and `${XDG_DATA_HOME:-~/.local/share}` without needing `sudo` once required runtime libraries are installed (pass `--prefix /usr/local` for a system-wide install, ensuring `<prefix>/share` is in `XDG_DATA_DIRS` for custom prefixes). On a stock **Ubuntu** desktop (24.04 LTS+), `libxkbcommon-x11-0` is not pre-installed by default; `./install.sh` detects this before copying files and prints the exact `sudo apt-get install` command.

- Desktop app: `~/.local/bin/quarry-gpui`
- Headless CLI: `~/.local/bin/quarry`
- App launcher entry: `${XDG_DATA_HOME:-~/.local/share}/applications/dev.quarry.gpui.desktop` (appears as **Quarry** in GNOME Overview, Omarchy's app launcher / Walker, and *"Open With"* for `.csv`/`.tsv`)
- App icon: `${XDG_DATA_HOME:-~/.local/share}/icons/hicolor/512x512/apps/dev.quarry.gpui.png`
- Licenses, third-party notices, and ownership manifest: `${XDG_DATA_HOME:-~/.local/share}/doc/quarry/`

Before writing any files, `install.sh` verifies bundle architecture parity, runs `ldd` on both binaries (reporting the exact `pacman`/`apt` command if runtime shared libraries are missing), and refuses to overwrite unrelated pre-existing files. To uninstall cleanly (removing only Quarry-owned files and preserving `~/.config/quarry`), run:

```bash
# Default user install:
"${XDG_DATA_HOME:-$HOME/.local/share}/doc/quarry/uninstall.sh"

# System-wide install (e.g. --prefix /usr/local):
sudo /usr/local/share/doc/quarry/uninstall.sh
```

### Debian & Ubuntu `.deb` Packages

Official Linux releases starting with `v0.2.0-beta.8` ship native `.deb` packages (latest: `Quarry-v0.2.0-beta.10-linux-x86_64.deb` and `Quarry-v0.2.0-beta.10-linux-arm64.deb` on [GitHub Releases](https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.10)) under package name `quarry-editor`, declaring all required runtime dependencies—including `libxkbcommon-x11-0`, Wayland, Vulkan, Fontconfig, FreeType, and XCB—so `apt` resolves them automatically with no manual `ldd` step.

Download the `.deb` package and its matching `SHA256SUMS-linux-*.txt` file into the same directory, then verify and install from that directory (if you previously installed an earlier `.tar.gz` bundle into `~/.local`, run `"${XDG_DATA_HOME:-$HOME/.local/share}/doc/quarry/uninstall.sh"` first so user-level files do not shadow the `.deb` package):

```bash
# Verify and install a downloaded .deb package (set ARCH and TAG to match the downloaded file):
ARCH="x86_64" # or "arm64"
TAG="v0.2.0-beta.10"
DEB="Quarry-${TAG}-linux-${ARCH}.deb"
awk -v file="$DEB" 'substr($0, 67) == file' "SHA256SUMS-linux-${ARCH}.txt" | sha256sum -c - &&
  sudo apt-get install -y "./${DEB}"
```

To remove the Debian/Ubuntu package cleanly (keeping `~/.config/quarry`):

```bash
sudo apt-get remove quarry-editor
```

To build a `.deb` package locally on Ubuntu or Debian from source:

```bash
./scripts/linux-app.sh deb
sudo apt-get install -y ./target/package/linux-*/quarry-editor_*.deb
```

---

## Graphics in Apple silicon virtual machines

In ARM64 Linux guests using Apple’s Virtualization framework, the Mesa Venus Vulkan driver can hang while creating the first window. On these guests Quarry skips Apple GPU Venus adapters from Mesa 26.0.x, 26.1.x and 26.2.0–26.2.5. This lets the renderer choose another available driver, including accelerated OpenGL through VirGL. No changes to the desktop launcher or system drivers are needed.

[Mesa 26.2.6](https://docs.mesa3d.org/relnotes/26.2.6.html) includes the upstream fix. Quarry leaves that version and newer drivers available. The automatic workaround was added after Quarry beta.11.

If the window still does not appear, check for graphics overrides in your launcher or shell. Quarry honors nonempty values of `VK_LOADER_DRIVERS_DISABLE`, `VK_LOADER_DRIVERS_SELECT`, `VK_LOADER_DRIVER_ID_FILTER`, `VK_DRIVER_FILES`, `VK_ADD_DRIVER_FILES`, `VK_ICD_FILENAMES`, `MESA_VK_DEVICE_SELECT`, `DRI_PRIME` and `ZED_DEVICE_ID`. Any of these can keep the affected driver active. Try launching `quarry-gpui` from a terminal without those overrides to see startup errors. [Check for a working window](verification/linux-venus-startup.md).

## Building from Source

Quarry pins its Rust toolchain in [`rust-toolchain.toml`](../rust-toolchain.toml) (currently **Rust `1.100.0`**).

### 1. System Dependencies

GPUI on Linux uses Wayland, Vulkan, XKB, fontconfig/FreeType, and standard desktop portal libraries.

On **Arch Linux / Omarchy**:

```bash
sudo pacman -S --needed base-devel pkgconf clang cmake \
  wayland libxkbcommon vulkan-icd-loader fontconfig freetype2 \
  libxcb libx11 libxcursor libxrandr libxi libglvnd
```

On **Ubuntu / Debian**:

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config clang cmake \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libvulkan-dev libfontconfig1-dev libfreetype-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

*(Install a Vulkan driver for your GPU or `mesa` / `vulkan-swrast` in virtual machines.)*

### 2. Build & Install Locally

Build and install the desktop app, CLI, `.desktop` launcher, icon, and license notices into `~/.local`:

```bash
git clone https://github.com/danchamorro/quarry.git
cd quarry
./scripts/linux-app.sh install
```

Or run directly from the build tree without installing:

```bash
cargo build --release -p quarry-gpui --locked
./target/release/quarry-gpui /path/to/data.csv
```

---

## Live Omarchy Theme Sync

When **View → Theme → Omarchy** is selected:

- Quarry reads the active Omarchy theme from your local Omarchy directories (`~/.config/omarchy`, `~/.local/share/omarchy`, and `~/.local/state/omarchy`).
- Symlink targets are validated against that allowlist (preventing symlink-escape reads outside Omarchy's local theme directories), and theme files are capped at **64 KiB**.
- Quarry derives a full WCAG-checked semantic palette (canvas, chrome, zebra rows, selection, accent, and status indicators) from the active Omarchy palette and watches Omarchy's theme directories using Linux `inotify` (with zero idle polling wake-ups and a brief grace window across `omarchy-theme-set`'s directory swap) so switching Omarchy themes updates open Quarry windows immediately without flashing a fallback palette.
- If no Omarchy theme is installed on a non-Omarchy Linux desktop, Quarry falls back cleanly to its built-in **Dark** palette.

Your chosen theme preference (`system`, `light`, `dark`, or `omarchy`) is persisted locally under `$XDG_CONFIG_HOME/quarry/theme-preferences` (defaulting to `~/.config/quarry/theme-preferences`).

## Temporary Scratch Storage on Linux (`tmpfs`)

On Omarchy, Arch, and many systemd Linux desktops, `/tmp` is mounted as a RAM-backed `tmpfs`. To preserve Quarry's bounded-RAM guarantees during multi-GB sorts, duplicate scans, and gzip decompression:

- When `TMPDIR` is not explicitly set and the system temp directory (`/tmp`)—or a CLI command's destination directory—is mounted on `tmpfs`/`ramfs`, both the desktop app and `quarry` CLI automatically use a private (`0700`) disk-backed directory under `$XDG_CACHE_HOME/quarry/tmp` (defaulting to `~/.cache/quarry/tmp`), falling back safely to the system temp directory if a private writable cache folder cannot be verified.
- For CLI `sort-save-as` and `duplicates --output`, temporary spill runs stay beside the output when the destination is already on a disk-backed volume, and route to `$XDG_CACHE_HOME/quarry/tmp` when the destination is on `tmpfs`/`ramfs` (final output staging still stays beside the destination for atomic replacement).
- You can override this at any time via **File → Temporary Storage…** in the desktop app, or `--temp-dir` / `TMPDIR` in the CLI.

---

## Linux Keyboard Shortcuts

See the [keyboard reference](USER_GUIDE.md#mouse-and-keyboard-reference) for Linux bindings alongside their macOS equivalents. In the grid, press `/` for Quick Filter. Use `Ctrl+K` to search the Command Palette and `Ctrl+L` to jump to a row or column on `main`.

## Accessibility (AT-SPI) & Wayland Notes

- **AT-SPI:** Quarry exposes its window, grid, toolbar, dialogs, status badges, and live announcements through `accesskit_unix` over the session AT-SPI bus.
- **Wayland vs XWayland:** On Hyprland and other Wayland compositors, Quarry runs natively on Wayland without XWayland. You can confirm this on Hyprland with `hyprctl clients -j` (`"xwayland": false` for class `dev.quarry.gpui`).
- **Software Vulkan in VMs:** Inside headless or virtualized Linux guests without a passthrough GPU, Mesa's Lavapipe software Vulkan driver can render the app (though frame pacing reflects software rendering rather than hardware GPU performance).
