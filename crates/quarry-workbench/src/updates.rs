//! Frontend-neutral opt-in update preferences, signed manifest verification,
//! version comparison, and install-channel detection for Quarry.
//!
//! Privacy contract:
//! - Automatic update checks are **off by default** (`auto_check = None`, treated as `false`).
//! - Zero outbound network requests are made until the user explicitly opts in or triggers
//!   a manual **Check for Updates…** action.
//! - Manifest fetches send zero user/machine/hardware identifiers (`User-Agent: Quarry`) and
//!   never transmit file contents or metadata.
//! - Every fetched manifest is strictly verified with RFC 8032 Ed25519 (`verify_strict`)
//!   against Quarry's embedded public key before any field is parsed or surfaced to the UI.

use std::cmp::Ordering;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Canonical base URL for Quarry's static update feeds.
pub const UPDATE_FEED_BASE_URL: &str = "https://updates.quarrycsv.com";
/// Canonical macOS Sparkle 2 appcast URL.
pub const MACOS_APPCAST_URL: &str = "https://updates.quarrycsv.com/appcast.xml";
/// Canonical signed JSON manifest URL for cross-platform / Linux update checks.
pub const LINUX_MANIFEST_URL: &str = "https://updates.quarrycsv.com/latest.json";
/// Canonical detached Ed25519 signature URL (base64-encoded 64-byte signature over `latest.json`).
pub const LINUX_SIGNATURE_URL: &str = "https://updates.quarrycsv.com/latest.json.sig";
/// Official Quarry Ed25519 update-signing public key (base64-encoded 32-byte raw key,
/// matching `SUPublicEDKey` in `packaging/macos/Info.plist`).
pub const QUARRY_UPDATE_PUBLIC_KEY_B64: &str = "G+Ar/3ShL2n+fmP3LlxqP4dkGyGmR3uPX+nYvODnD5U=";
/// Maximum accepted size of `latest.json` (64 KiB).
pub const MAX_UPDATE_MANIFEST_BYTES: usize = 64 * 1024;
/// Maximum accepted size of `latest.json.sig` (1 KiB).
pub const MAX_UPDATE_SIGNATURE_BYTES: usize = 1024;
/// Minimum interval between automatic background checks once opted in (24 hours).
pub const AUTO_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// Maximum persisted size of `update-preferences` (4 KiB).
const MAX_UPDATE_PREFERENCES_BYTES: u64 = 4 * 1024;
/// Maximum metadata JSON file size when reading `RELEASE_METADATA.json` (16 KiB).
const MAX_RELEASE_METADATA_BYTES: u64 = 16 * 1024;
/// Cap on persisted launch count (only tracked to decide the one-time 2nd-launch prompt).
const MAX_LAUNCH_COUNT: u32 = 1000;

/// Strict allowlist of HTTPS prefixes permitted in signed update manifests and external links.
/// Semantic version with optional prerelease tag (SemVer 2.0.0 comparison semantics).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl AppVersion {
    /// Parses `X.Y.Z`, `vX.Y.Z`, `X.Y.Z-beta.8`, or `vX.Y.Z-rc.1`.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed.strip_prefix('v').unwrap_or(trimmed);
        // Validate and strip optional build metadata (`+...`) per SemVer 2.0.0.
        let core_and_pre = match without_v.split_once('+') {
            Some((left, build_meta)) => {
                if !is_valid_build_metadata(build_meta) {
                    return None;
                }
                left
            }
            None => without_v,
        };
        let (core, prerelease) = match core_and_pre.split_once('-') {
            Some((c, pre)) => {
                if !is_valid_prerelease(pre) {
                    return None;
                }
                (c, Some(pre.to_string()))
            }
            None => (core_and_pre, None),
        };
        let mut parts = core.split('.');
        let major = parse_numeric_part(parts.next()?)?;
        let minor = parse_numeric_part(parts.next()?)?;
        let patch = parse_numeric_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        self.prerelease.is_some()
    }

    pub fn display_tag(&self) -> String {
        format!("v{self}")
    }
}

fn is_valid_build_metadata(meta: &str) -> bool {
    !meta.is_empty()
        && meta
            .split('.')
            .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn is_valid_prerelease(pre: &str) -> bool {
    !pre.is_empty()
        && pre.split('.').all(|id| {
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return false;
            }
            // SemVer 2.0.0: numeric prerelease identifiers MUST NOT include leading zeroes.
            if id.bytes().all(|b| b.is_ascii_digit()) && id.len() > 1 && id.starts_with('0') {
                return false;
            }
            true
        })
}

fn parse_numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse::<u64>().ok()
}

fn compare_ascii_uint(a: &str, b: &str) -> Ordering {
    // Leading zeroes are rejected by `is_valid_prerelease`, so length then lexicographic
    // byte order is an exact arbitrary-precision unsigned integer comparison.
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

impl fmt::Display for AppVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.prerelease {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

impl Ord for AppVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| {
                compare_prerelease(self.prerelease.as_deref(), other.prerelease.as_deref())
            })
    }
}

impl PartialOrd for AppVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(left: Option<&str>, right: Option<&str>) -> Ordering {
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater, // Stable > prerelease
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let mut a_parts = a.split('.');
            let mut b_parts = b.split('.');
            loop {
                match (a_parts.next(), b_parts.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(ap), Some(bp)) => {
                        let a_is_num = ap.bytes().all(|c| c.is_ascii_digit());
                        let b_is_num = bp.bytes().all(|c| c.is_ascii_digit());
                        let ord = match (a_is_num, b_is_num) {
                            (true, true) => compare_ascii_uint(ap, bp),
                            (true, false) => Ordering::Less, // SemVer: numeric < non-numeric
                            (false, true) => Ordering::Greater,
                            (false, false) => ap.cmp(bp),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

/// How Quarry is installed on the current machine, which determines the appropriate update flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallMethod {
    /// Packaged macOS `.app` bundle with embedded `Sparkle.framework` and valid `SUPublicEDKey`.
    MacOsSparkleBundle,
    /// macOS binary running outside a Sparkle-enabled release `.app` (e.g. `cargo run` or ad-hoc dev build).
    MacOsUnpackaged,
    /// Linux Debian/Ubuntu `.deb` package (`quarry-editor` installed under `/usr/bin`).
    LinuxDeb,
    /// Linux Arch/Omarchy package (`quarry-bin` installed under `/usr/bin`).
    LinuxArchPackage,
    /// Linux official release tarball installed via `install.sh`.
    LinuxTarball,
    /// Linux development/source build (`cargo run` / `target/`).
    LinuxDevBuild,
    /// Other/unsupported platform development build.
    OtherDevBuild,
}

impl InstallMethod {
    /// True for official packaged installations where the one-time opt-in update prompt and
    /// automatic update checks are appropriate. Dev/source builds stay strictly offline by default.
    pub fn is_official_packaged(self) -> bool {
        matches!(
            self,
            Self::MacOsSparkleBundle | Self::LinuxDeb | Self::LinuxArchPackage | Self::LinuxTarball
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MacOsSparkleBundle => "macOS App Bundle (Sparkle)",
            Self::MacOsUnpackaged => "macOS Source / Dev Build",
            Self::LinuxDeb => "Debian / Ubuntu (.deb)",
            Self::LinuxArchPackage => "Arch / Omarchy Package",
            Self::LinuxTarball => "Linux Release Archive",
            Self::LinuxDevBuild => "Linux Source / Dev Build",
            Self::OtherDevBuild => "Source / Dev Build",
        }
    }
}

/// Runtime identity of the running Quarry installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallContext {
    pub current_version: AppVersion,
    pub current_build: Option<u64>,
    pub install_method: InstallMethod,
    pub arch: String,
    /// Non-default prefix for Linux tarball installations (`install.sh --prefix <DIR>`).
    pub install_prefix: Option<PathBuf>,
}

#[derive(Deserialize)]
struct LinuxReleaseMetadata {
    version: Option<String>,
    tag: Option<String>,
    architecture: Option<String>,
}

impl InstallContext {
    /// Detects version, build number, architecture, and install method for the current process.
    pub fn detect(
        fallback_pkg_version: &str,
        macos_bundle_tag_or_version: Option<&str>,
        macos_bundle_build: Option<u64>,
        macos_has_sparkle: bool,
    ) -> Self {
        let exe_path = std::env::current_exe().ok();
        let default_arch = normalized_arch().to_string();

        if cfg!(target_os = "macos") {
            let version = macos_bundle_tag_or_version
                .and_then(AppVersion::parse)
                .or_else(|| AppVersion::parse(fallback_pkg_version))
                .unwrap_or(AppVersion {
                    major: 0,
                    minor: 0,
                    patch: 0,
                    prerelease: None,
                });
            let install_method = if macos_has_sparkle {
                InstallMethod::MacOsSparkleBundle
            } else {
                InstallMethod::MacOsUnpackaged
            };
            return Self {
                current_version: version,
                current_build: macos_bundle_build,
                install_method,
                arch: default_arch,
                install_prefix: None,
            };
        }

        if cfg!(target_os = "linux") {
            return Self::detect_linux(
                exe_path.as_deref(),
                fallback_pkg_version,
                std::env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .as_deref(),
                std::env::var_os("HOME").map(PathBuf::from).as_deref(),
                &default_arch,
            );
        }

        let version = AppVersion::parse(fallback_pkg_version).unwrap_or(AppVersion {
            major: 0,
            minor: 0,
            patch: 0,
            prerelease: None,
        });
        Self {
            current_version: version,
            current_build: None,
            install_method: InstallMethod::OtherDevBuild,
            arch: default_arch,
            install_prefix: None,
        }
    }

    pub fn detect_linux(
        exe_path: Option<&Path>,
        fallback_pkg_version: &str,
        xdg_data_home: Option<&Path>,
        home_dir: Option<&Path>,
        default_arch: &str,
    ) -> Self {
        let fallback_version = AppVersion::parse(fallback_pkg_version).unwrap_or(AppVersion {
            major: 0,
            minor: 0,
            patch: 0,
            prerelease: None,
        });

        let mut install_method = InstallMethod::LinuxDevBuild;
        let mut metadata: Option<LinuxReleaseMetadata> = None;
        let mut install_prefix: Option<PathBuf> = None;

        if let Some(exe) = exe_path {
            // 1. System package under /usr/bin (Debian/Ubuntu .deb or Arch AUR).
            if exe.starts_with("/usr/bin") {
                let deb_meta = Path::new("/usr/share/doc/quarry-editor/RELEASE_METADATA.json");
                let arch_license_dir = Path::new("/usr/share/licenses/quarry-bin");
                if deb_meta.is_file() {
                    install_method = InstallMethod::LinuxDeb;
                    metadata = read_linux_release_metadata(deb_meta);
                } else if arch_license_dir.is_dir() {
                    install_method = InstallMethod::LinuxArchPackage;
                    let arch_meta = Path::new("/usr/share/doc/quarry/RELEASE_METADATA.json");
                    if arch_meta.is_file() {
                        metadata = read_linux_release_metadata(arch_meta);
                    }
                }
            }

            // 2. Prefix / user tarball installation via `install.sh`
            //    (`.../bin/quarry-gpui` with `../share/doc/quarry/RELEASE_METADATA.json` or
            //    `$XDG_DATA_HOME/doc/quarry/RELEASE_METADATA.json`).
            if install_method == InstallMethod::LinuxDevBuild {
                let default_local_prefix = home_dir
                    .filter(|p| p.is_absolute())
                    .map(|h| h.join(".local"));
                let mut candidates: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
                if let Some(prefix) = exe.parent().and_then(Path::parent) {
                    let custom_prefix = if default_local_prefix.as_deref() == Some(prefix) {
                        None
                    } else {
                        Some(prefix.to_path_buf())
                    };
                    candidates.push((
                        prefix.join("share/doc/quarry/RELEASE_METADATA.json"),
                        custom_prefix,
                    ));
                }
                let default_data_dir = xdg_data_home
                    .filter(|p| p.is_absolute())
                    .map(Path::to_path_buf)
                    .or_else(|| {
                        home_dir
                            .filter(|p| p.is_absolute())
                            .map(|h| h.join(".local/share"))
                    });
                if let Some(data_dir) = default_data_dir {
                    let in_local_bin = home_dir
                        .filter(|p| p.is_absolute())
                        .is_some_and(|h| exe.starts_with(h.join(".local/bin")));
                    if in_local_bin {
                        candidates.push((data_dir.join("doc/quarry/RELEASE_METADATA.json"), None));
                    }
                }
                for (candidate, prefix) in candidates {
                    if let Some(parsed) = read_linux_release_metadata(&candidate) {
                        install_method = InstallMethod::LinuxTarball;
                        metadata = Some(parsed);
                        install_prefix = prefix;
                        break;
                    }
                }
            }
        }

        let current_version = metadata
            .as_ref()
            .and_then(|m| {
                m.tag
                    .as_deref()
                    .and_then(AppVersion::parse)
                    .or_else(|| m.version.as_deref().and_then(AppVersion::parse))
            })
            .unwrap_or(fallback_version);
        let arch = metadata
            .and_then(|m| m.architecture)
            .filter(|a| matches!(a.as_str(), "x86_64" | "arm64"))
            .unwrap_or_else(|| default_arch.to_string());

        Self {
            current_version,
            current_build: None,
            install_method,
            arch,
            install_prefix,
        }
    }

    pub fn is_official_packaged_install(&self) -> bool {
        self.install_method.is_official_packaged()
    }
}

fn read_linux_release_metadata(path: &Path) -> Option<LinuxReleaseMetadata> {
    let file = quarry_core::open_regular_file_nofollow(path).ok()?;
    let mut raw = Vec::new();
    file.take(MAX_RELEASE_METADATA_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_RELEASE_METADATA_BYTES {
        return None;
    }
    serde_json::from_slice(&raw).ok()
}

fn normalized_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    }
}

/// Ignore unusable environment roots instead of writing preferences beneath the working directory.
fn unix_update_preferences_path(
    config_root: Option<PathBuf>,
    user_root: Option<PathBuf>,
) -> Option<PathBuf> {
    config_root
        .filter(|root| root.is_absolute())
        .or_else(|| {
            user_root
                .filter(|root| root.is_absolute())
                .map(|root| root.join(".config"))
        })
        .map(|root| root.join("quarry/update-preferences"))
}

/// Persisted user preferences for opt-in update checks.
///
/// `auto_check = None` means the user has never answered the opt-in prompt yet and Quarry
/// MUST NOT make any automatic network requests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdatePreferences {
    pub auto_check: Option<bool>,
    pub include_beta: Option<bool>,
    pub launch_count: u32,
    pub dismissed_version: Option<String>,
    pub last_checked_unix: Option<u64>,
    pub load_error: Option<String>,
    path: Option<PathBuf>,
    persist_enabled: bool,
}

impl UpdatePreferences {
    /// Effective automatic-check setting. Strictly `false` until explicitly opted in.
    pub fn auto_check_enabled(&self) -> bool {
        self.auto_check.unwrap_or(false)
    }

    /// Effective beta-channel inclusion setting. Defaults to `true` when already running a
    /// prerelease build (`0.2.0-beta.X`) and `false` when running a stable release (`>= 1.0.0`).
    pub fn include_beta_enabled(&self, current: &AppVersion) -> bool {
        self.include_beta.unwrap_or_else(|| current.is_prerelease())
    }

    /// True when Quarry should present the one-time, ask-before-first-check opt-in prompt
    /// (on the second or later launch of an official packaged installation while `auto_check`
    /// is still unset). Zero network requests occur before the user accepts.
    pub fn should_show_opt_in_prompt(&self, ctx: &InstallContext) -> bool {
        ctx.is_official_packaged_install() && self.auto_check.is_none() && self.launch_count >= 2
    }

    /// True when Quarry should run a quiet background update check on launch.
    pub fn should_run_background_check(&self, ctx: &InstallContext, now_unix: u64) -> bool {
        if !ctx.is_official_packaged_install() || self.auto_check != Some(true) {
            return false;
        }
        match self.last_checked_unix {
            None => true,
            Some(last) => now_unix.saturating_sub(last) >= AUTO_CHECK_INTERVAL_SECS,
        }
    }

    /// Loads preferences from an explicit path without failing when `path` is `None`.
    pub fn load_from(path: Option<PathBuf>, persist_enabled: bool) -> Self {
        let mut prefs = Self {
            path: path.clone(),
            persist_enabled,
            ..Self::default()
        };
        let Some(pref_path) = path.as_ref() else {
            return prefs;
        };
        match quarry_core::open_regular_file_nofollow(pref_path) {
            Ok(file) => {
                let mut raw = Vec::new();
                match file
                    .take(MAX_UPDATE_PREFERENCES_BYTES + 1)
                    .read_to_end(&mut raw)
                {
                    Ok(_) if raw.len() as u64 > MAX_UPDATE_PREFERENCES_BYTES => {
                        prefs.load_error = Some(format!(
                            "Saved update preferences ({}) exceed the maximum supported size.",
                            pref_path.display()
                        ));
                    }
                    Ok(_) => match String::from_utf8(raw) {
                        Ok(content) if content.trim().is_empty() => {}
                        Ok(content) => {
                            if let Some(parsed) = parse_update_prefs(&content) {
                                prefs.auto_check = parsed.auto_check;
                                prefs.include_beta = parsed.include_beta;
                                prefs.launch_count = parsed.launch_count;
                                prefs.dismissed_version = parsed.dismissed_version;
                                prefs.last_checked_unix = parsed.last_checked_unix;
                            } else {
                                prefs.load_error = Some(format!(
                                    "Saved update preferences ({}) could not be parsed; automatic checks remain off.",
                                    pref_path.display()
                                ));
                            }
                        }
                        Err(_) => {
                            prefs.load_error = Some(format!(
                                "Saved update preferences ({}) are not valid UTF-8; automatic checks remain off.",
                                pref_path.display()
                            ));
                        }
                    },
                    Err(error) => {
                        prefs.load_error = Some(format!(
                            "Could not read saved update preferences ({}): {error}.",
                            pref_path.display()
                        ));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                prefs.load_error = Some(format!(
                    "Could not open saved update preferences ({}): {error}.",
                    pref_path.display()
                ));
            }
        }
        prefs
    }

    /// Loads application-wide update preferences from the standard per-user config directory.
    pub fn application() -> Self {
        let path = if cfg!(target_os = "macos") {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|root| root.is_absolute())
                .map(|root| root.join("Library/Application Support/Quarry/update-preferences"))
        } else if cfg!(target_os = "windows") {
            std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .filter(|root| root.is_absolute())
                .map(|root| root.join("Quarry/update-preferences"))
        } else {
            unix_update_preferences_path(
                std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
                std::env::var_os("HOME").map(PathBuf::from),
            )
        };
        Self::load_from(path, true)
    }

    /// Records a launch for an official packaged installation while `auto_check` is unset,
    /// so the one-time ask-before-first-check prompt appears on launch 2+.
    pub fn record_packaged_launch(&mut self, ctx: &InstallContext) -> std::io::Result<()> {
        if !ctx.is_official_packaged_install() || self.auto_check.is_some() {
            return Ok(());
        }
        self.mutate_and_persist(UpdatePrefMutation::RecordPackagedLaunch)
    }

    pub fn set_auto_check(&mut self, enabled: bool) -> std::io::Result<()> {
        self.mutate_and_persist(UpdatePrefMutation::SetAutoCheck(enabled))
    }

    pub fn set_include_beta(&mut self, include_beta: bool) -> std::io::Result<()> {
        self.mutate_and_persist(UpdatePrefMutation::SetIncludeBeta(include_beta))
    }

    pub fn set_dismissed_version(&mut self, version: Option<String>) -> std::io::Result<()> {
        if let Some(ref v) = version {
            if v.is_empty() || v.len() > 64 || v.contains('\n') || v.contains('\r') {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Invalid dismissed version string.",
                ));
            }
            if AppVersion::parse(v).is_none() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Dismissed version must be a valid semantic version.",
                ));
            }
        }
        self.mutate_and_persist(UpdatePrefMutation::SetDismissedVersion(version))
    }

    pub fn set_last_checked_unix(&mut self, timestamp: u64) -> std::io::Result<()> {
        self.mutate_and_persist(UpdatePrefMutation::SetLastCheckedUnix(timestamp))
    }

    fn apply_mutation(&mut self, mutation: &UpdatePrefMutation) -> bool {
        match mutation {
            UpdatePrefMutation::RecordPackagedLaunch => {
                if self.auto_check.is_some() {
                    return false;
                }
                let next = self.launch_count.saturating_add(1).min(MAX_LAUNCH_COUNT);
                if next == self.launch_count {
                    return false;
                }
                self.launch_count = next;
                true
            }
            UpdatePrefMutation::SetAutoCheck(enabled) => {
                self.auto_check = Some(*enabled);
                true
            }
            UpdatePrefMutation::SetIncludeBeta(include_beta) => {
                self.include_beta = Some(*include_beta);
                true
            }
            UpdatePrefMutation::SetDismissedVersion(version) => {
                self.dismissed_version = version.clone();
                true
            }
            UpdatePrefMutation::SetLastCheckedUnix(timestamp) => {
                self.last_checked_unix = Some(*timestamp);
                true
            }
        }
    }

    /// Serializes read-modify-write across concurrent Quarry processes via an exclusive lock file,
    /// reloading the latest on-disk state and merging ONLY the requested field so an older
    /// instance can never restore a stale `auto_check` decision.
    fn mutate_and_persist(&mut self, mutation: UpdatePrefMutation) -> std::io::Result<()> {
        let Some(path) = self.path.clone() else {
            if self.persist_enabled {
                return Err(std::io::Error::other(
                    "no writable configuration directory is available for saving update preferences",
                ));
            }
            self.apply_mutation(&mutation);
            self.load_error = None;
            return Ok(());
        };

        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("Invalid update preference location"))?;
        std::fs::create_dir_all(parent)?;
        let lock_path = parent.join("update-preferences.lock");
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        let _ = quarry_core::restrict_private_file(&lock_path, &lock_file);
        lock_file.lock()?;

        // Reload latest committed on-disk state while holding the lock.
        let mut merged = Self::load_from(Some(path.clone()), true);
        if merged.load_error.is_some() {
            // Preserve current in-memory values if the on-disk file was unreadable/corrupt and
            // we are writing a fresh preference state.
            merged.auto_check = self.auto_check;
            merged.include_beta = self.include_beta;
            merged.launch_count = self.launch_count;
            merged.dismissed_version = self.dismissed_version.clone();
            merged.last_checked_unix = self.last_checked_unix;
        }
        let changed = merged.apply_mutation(&mutation);
        if changed {
            merged.write_atomic(&path, parent)?;
        }
        let _ = lock_file.unlock();

        self.auto_check = merged.auto_check;
        self.include_beta = merged.include_beta;
        self.launch_count = merged.launch_count;
        self.dismissed_version = merged.dismissed_version;
        self.last_checked_unix = merged.last_checked_unix;
        self.load_error = None;
        Ok(())
    }

    fn write_atomic(&self, path: &Path, parent: &Path) -> std::io::Result<()> {
        let mut encoded = String::new();
        if let Some(auto_check) = self.auto_check {
            encoded.push_str(if auto_check {
                "auto_check=true\n"
            } else {
                "auto_check=false\n"
            });
        }
        if let Some(include_beta) = self.include_beta {
            encoded.push_str(if include_beta {
                "include_beta=true\n"
            } else {
                "include_beta=false\n"
            });
        }
        if self.launch_count > 0 {
            use std::fmt::Write as _;
            let _ = writeln!(encoded, "launch_count={}", self.launch_count);
        }
        if let Some(ref dismissed) = self.dismissed_version {
            use std::fmt::Write as _;
            let _ = writeln!(encoded, "dismissed_version={dismissed}");
        }
        if let Some(last) = self.last_checked_unix {
            use std::fmt::Write as _;
            let _ = writeln!(encoded, "last_checked_unix={last}");
        }
        if encoded.len() as u64 > MAX_UPDATE_PREFERENCES_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Update preferences exceed the maximum supported size.",
            ));
        }
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        quarry_core::restrict_private_file(file.path(), file.as_file())?;
        file.write_all(encoded.as_bytes())?;
        file.flush()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

enum UpdatePrefMutation {
    RecordPackagedLaunch,
    SetAutoCheck(bool),
    SetIncludeBeta(bool),
    SetDismissedVersion(Option<String>),
    SetLastCheckedUnix(u64),
}

struct ParsedUpdatePrefs {
    auto_check: Option<bool>,
    include_beta: Option<bool>,
    launch_count: u32,
    dismissed_version: Option<String>,
    last_checked_unix: Option<u64>,
}

fn parse_update_prefs(content: &str) -> Option<ParsedUpdatePrefs> {
    let mut out = ParsedUpdatePrefs {
        auto_check: None,
        include_beta: None,
        launch_count: 0,
        dismissed_version: None,
        last_checked_unix: None,
    };
    let mut parsed_any = false;
    for raw_line in content.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.trim().is_empty() {
            continue;
        }
        if let Some(val) = line.strip_prefix("auto_check=") {
            out.auto_check = Some(parse_bool(val.trim())?);
            parsed_any = true;
        } else if let Some(val) = line.strip_prefix("include_beta=") {
            out.include_beta = Some(parse_bool(val.trim())?);
            parsed_any = true;
        } else if let Some(val) = line.strip_prefix("launch_count=") {
            let count = val.trim().parse::<u32>().ok()?;
            out.launch_count = count.min(MAX_LAUNCH_COUNT);
            parsed_any = true;
        } else if let Some(val) = line.strip_prefix("dismissed_version=") {
            let v = val.trim();
            if v.is_empty() || v.len() > 64 {
                return None;
            }
            AppVersion::parse(v)?;
            out.dismissed_version = Some(v.to_string());
            parsed_any = true;
        } else {
            let val = line.strip_prefix("last_checked_unix=")?;
            out.last_checked_unix = Some(val.trim().parse::<u64>().ok()?);
            parsed_any = true;
        }
    }
    parsed_any.then_some(out)
}

fn parse_bool(val: &str) -> Option<bool> {
    match val {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Returns current UNIX timestamp in seconds.
pub fn current_unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Signed `latest.json` update manifest published at `https://updates.quarrycsv.com/latest.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub schema_version: u32,
    pub generated_at: String,
    pub stable: Option<ReleaseChannelEntry>,
    pub beta: Option<ReleaseChannelEntry>,
}

/// One release channel entry inside `latest.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseChannelEntry {
    pub version: String,
    pub tag: String,
    pub build: Option<u64>,
    pub published_at: String,
    pub release_notes_url: String,
    pub summary: String,
    #[serde(default)]
    pub assets: ReleaseAssets,
    #[serde(default)]
    pub asset_sha256: ReleaseAssetDigests,
}

/// Verified download URLs for a release.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAssets {
    pub linux_x86_64_deb: Option<String>,
    pub linux_arm64_deb: Option<String>,
    pub linux_x86_64_tar: Option<String>,
    pub linux_arm64_tar: Option<String>,
    pub macos_arm64_dmg: Option<String>,
    pub macos_arm64_zip: Option<String>,
}

/// Lowercase 64-hex SHA-256 digests bound into the Ed25519-signed manifest for each release asset.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAssetDigests {
    pub linux_x86_64_deb: Option<String>,
    pub linux_arm64_deb: Option<String>,
    pub linux_x86_64_tar: Option<String>,
    pub linux_arm64_tar: Option<String>,
    pub macos_arm64_dmg: Option<String>,
    pub macos_arm64_zip: Option<String>,
}

/// Update channel label for an available release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateChannel {
    Stable,
    Beta,
}

impl UpdateChannel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Beta => "Beta",
        }
    }
}

/// A cryptographically verified release newer than the currently running Quarry installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub channel: UpdateChannel,
    pub version: AppVersion,
    pub entry: ReleaseChannelEntry,
}

impl AvailableUpdate {
    /// Returns the best matching download URL for `ctx`, falling back to `release_notes_url`.
    pub fn primary_action_url(&self, ctx: &InstallContext) -> &str {
        let arch = ctx.arch.as_str();
        let asset = match (ctx.install_method, arch) {
            (InstallMethod::LinuxDeb, "x86_64") => self.entry.assets.linux_x86_64_deb.as_deref(),
            (InstallMethod::LinuxDeb, "arm64") => self.entry.assets.linux_arm64_deb.as_deref(),
            (InstallMethod::LinuxTarball, "x86_64") => {
                self.entry.assets.linux_x86_64_tar.as_deref()
            }
            (InstallMethod::LinuxTarball, "arm64") => self.entry.assets.linux_arm64_tar.as_deref(),
            (InstallMethod::MacOsSparkleBundle | InstallMethod::MacOsUnpackaged, "arm64") => {
                self.entry.assets.macos_arm64_dmg.as_deref()
            }
            _ => None,
        };
        asset.unwrap_or(&self.entry.release_notes_url)
    }

    /// Returns the signed SHA-256 digest matching the user's Linux artifact, if present.
    pub fn primary_asset_sha256(&self, ctx: &InstallContext) -> Option<&str> {
        let arch = ctx.arch.as_str();
        match (ctx.install_method, arch) {
            (InstallMethod::LinuxDeb, "x86_64") => {
                self.entry.asset_sha256.linux_x86_64_deb.as_deref()
            }
            (InstallMethod::LinuxDeb, "arm64") => {
                self.entry.asset_sha256.linux_arm64_deb.as_deref()
            }
            (InstallMethod::LinuxTarball, "x86_64") => {
                self.entry.asset_sha256.linux_x86_64_tar.as_deref()
            }
            (InstallMethod::LinuxTarball, "arm64") => {
                self.entry.asset_sha256.linux_arm64_tar.as_deref()
            }
            (InstallMethod::MacOsSparkleBundle | InstallMethod::MacOsUnpackaged, "arm64") => {
                self.entry.asset_sha256.macos_arm64_dmg.as_deref()
            }
            _ => None,
        }
    }

    /// Returns a copyable install/upgrade command tailored to how Quarry was installed on Linux,
    /// constructed exclusively from the canonically validated `AppVersion`, allowlisted arch, and
    /// Ed25519-signed SHA-256 digest so downloaded files are verified before installing.
    pub fn recommended_command(&self, ctx: &InstallContext) -> Option<String> {
        let tag = self.version.display_tag();
        let arch = match ctx.arch.as_str() {
            "x86_64" => "x86_64",
            "arm64" => "arm64",
            _ => return None,
        };
        match ctx.install_method {
            InstallMethod::LinuxDeb => {
                let sha = self
                    .primary_asset_sha256(ctx)
                    .filter(|s| is_valid_sha256(s))?;
                let file = format!("Quarry-{tag}-linux-{arch}.deb");
                Some(format!(
                    "sudo sh -eu -c 'd=$(mktemp -d /tmp/quarry-update.XXXXXX); trap \"rm -rf -- \\\"\\$d\\\"\" EXIT; chmod 0755 \"$d\" && install -m 0644 -- \"$1\" \"$d/$1\" && printf \"%s  %s\\n\" \"$2\" \"$d/$1\" | sha256sum -c - && apt-get install \"$d/$1\"' _ '{file}' '{sha}'"
                ))
            }
            InstallMethod::LinuxArchPackage => Some("yay -Syu quarry-bin".to_string()),
            InstallMethod::LinuxTarball => {
                let sha = self
                    .primary_asset_sha256(ctx)
                    .filter(|s| is_valid_sha256(s))?;
                let file = format!("Quarry-{tag}-linux-{arch}.tar.gz");
                let dir_name = format!("Quarry-{tag}-linux-{arch}");
                match ctx.install_prefix.as_deref() {
                    Some(prefix) => {
                        let quoted = posix_shell_quote_path(prefix)?;
                        Some(format!(
                            "sh -eu -c 'd=$(mktemp -d /tmp/quarry-update.XXXXXX); trap \"rm -rf -- \\\"\\$d\\\"\" EXIT; cp -- \"$1\" \"$d/$1\" && printf \"%s  %s\\n\" \"$2\" \"$d/$1\" | sha256sum -c - && tar -xzf \"$d/$1\" -C \"$d\" && \"$d/$3/install.sh\" --prefix \"$4\"' _ '{file}' '{sha}' '{dir_name}' {quoted}"
                        ))
                    }
                    None => Some(format!(
                        "sh -eu -c 'd=$(mktemp -d /tmp/quarry-update.XXXXXX); trap \"rm -rf -- \\\"\\$d\\\"\" EXIT; cp -- \"$1\" \"$d/$1\" && printf \"%s  %s\\n\" \"$2\" \"$d/$1\" | sha256sum -c - && tar -xzf \"$d/$1\" -C \"$d\" && \"$d/$3/install.sh\"' _ '{file}' '{sha}' '{dir_name}'"
                    )),
                }
            }
            _ => None,
        }
    }

    /// Concise guidance line for the in-app update banner.
    pub fn install_guidance(&self, ctx: &InstallContext) -> String {
        match ctx.install_method {
            InstallMethod::LinuxDeb => format!(
                "Download the updated .deb for {} and install with apt.",
                ctx.arch
            ),
            InstallMethod::LinuxArchPackage => {
                "Update using your Arch package helper (for example: yay -Syu quarry-bin).".into()
            }
            InstallMethod::LinuxTarball => format!(
                "Download the updated Linux {} archive and run ./install.sh to upgrade.",
                ctx.arch
            ),
            InstallMethod::MacOsSparkleBundle => {
                "Install the update via Quarry > Check for Updates…".into()
            }
            _ => "Download the latest release from GitHub Releases.".into(),
        }
    }
}

/// Errors produced during signed update manifest fetching or verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckError {
    InvalidUrl(String),
    NoHttpClientAvailable,
    NetworkFailed(String),
    ResponseTooLarge,
    InvalidPublicKey,
    InvalidSignatureFormat,
    SignatureVerificationFailed,
    InvalidManifest(String),
}

impl fmt::Display for UpdateCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(reason) => write!(f, "Refused untrusted update URL: {reason}"),
            Self::NoHttpClientAvailable => write!(
                f,
                "Could not check for updates because neither curl nor wget is installed."
            ),
            Self::NetworkFailed(msg) => write!(f, "Could not reach the update feed: {msg}"),
            Self::ResponseTooLarge => {
                write!(f, "Update feed response exceeded the 64 KiB safety limit.")
            }
            Self::InvalidPublicKey => {
                write!(f, "Internal update signing public key is invalid.")
            }
            Self::InvalidSignatureFormat => {
                write!(f, "Update signature is malformed and was rejected.")
            }
            Self::SignatureVerificationFailed => {
                write!(
                    f,
                    "Update signature verification failed; refusing update metadata."
                )
            }
            Self::InvalidManifest(reason) => {
                write!(f, "Update manifest is invalid: {reason}")
            }
        }
    }
}

impl std::error::Error for UpdateCheckError {}

fn split_url_parts(url: &str) -> Result<(&str, &str, &str), UpdateCheckError> {
    if url.is_empty() || url.len() > 512 || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(UpdateCheckError::InvalidUrl(
            "URL contains invalid or control characters".into(),
        ));
    }
    if url.contains('?') || url.contains('#') {
        return Err(UpdateCheckError::InvalidUrl(
            "URL must not contain query parameters or fragments".into(),
        ));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(UpdateCheckError::InvalidUrl("URL is missing scheme".into()));
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(UpdateCheckError::InvalidUrl(
            "URL authority is malformed or contains userinfo".into(),
        ));
    }
    if path_has_traversal(path) {
        return Err(UpdateCheckError::InvalidUrl(
            "URL path contains forbidden traversal segments".into(),
        ));
    }
    Ok((scheme, authority, path))
}

fn path_has_traversal(path: &str) -> bool {
    if path.contains('\\') {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return true;
    }
    path.split('/').any(|seg| seg == "." || seg == "..")
}

/// Validates that an external link from a signed manifest is strictly HTTPS on an allowlisted
/// Quarry host with exact path boundaries and no query parameters, fragments, or path traversal.
pub fn validate_release_url(url: &str) -> Result<(), UpdateCheckError> {
    let (scheme, authority, path) = split_url_parts(url)?;
    if scheme != "https" {
        return Err(UpdateCheckError::InvalidUrl(
            "release URL must use https://".into(),
        ));
    }
    if authority.contains(':') {
        return Err(UpdateCheckError::InvalidUrl(
            "release URL must not specify an explicit port".into(),
        ));
    }
    let host = authority.to_ascii_lowercase();
    let allowed = match host.as_str() {
        "github.com" => {
            path == "/danchamorro/quarry/releases"
                || path.starts_with("/danchamorro/quarry/releases/")
        }
        "quarrycsv.com" | "updates.quarrycsv.com" => path.is_empty() || path.starts_with('/'),
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(UpdateCheckError::InvalidUrl(format!(
            "URL host or path is not in Quarry's release allowlist: {url}"
        )))
    }
}

/// Validates a manifest/signature feed URL before invoking `curl` or `wget`.
pub fn validate_feed_url(url: &str, allow_loopback_http: bool) -> Result<(), UpdateCheckError> {
    let (scheme, authority, _path) = split_url_parts(url)?;
    if scheme == "https" {
        return Ok(());
    }
    if allow_loopback_http && scheme == "http" && is_loopback_authority(authority) {
        return Ok(());
    }
    Err(UpdateCheckError::InvalidUrl(
        "update feed URL must use https://".into(),
    ))
}

fn is_loopback_http_url(url: &str) -> bool {
    split_url_parts(url)
        .is_ok_and(|(scheme, authority, _)| scheme == "http" && is_loopback_authority(authority))
}

fn is_loopback_authority(authority: &str) -> bool {
    let host_port = if let Some(rest) = authority.strip_prefix("[::1]") {
        if rest.is_empty() {
            return true;
        }
        rest.strip_prefix(':')
    } else if let Some((host, port)) = authority.split_once(':') {
        let lower = host.to_ascii_lowercase();
        if lower != "127.0.0.1" && lower != "localhost" {
            return false;
        }
        Some(port)
    } else {
        let lower = authority.to_ascii_lowercase();
        return lower == "127.0.0.1" || lower == "localhost";
    };
    let Some(port) = host_port else {
        return false;
    };
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

/// Verifies the detached Ed25519 signature over `manifest_bytes` (`verify_strict`), then parses
/// and validates every version and URL inside the manifest.
pub fn verify_and_parse_manifest(
    manifest_bytes: &[u8],
    signature_b64: &str,
    public_key_b64: &str,
) -> Result<UpdateManifest, UpdateCheckError> {
    if manifest_bytes.len() > MAX_UPDATE_MANIFEST_BYTES {
        return Err(UpdateCheckError::ResponseTooLarge);
    }
    let pk_bytes = BASE64_STANDARD
        .decode(public_key_b64.trim())
        .map_err(|_| UpdateCheckError::InvalidPublicKey)?;
    let pk_array: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| UpdateCheckError::InvalidPublicKey)?;
    let verifying_key =
        VerifyingKey::from_bytes(&pk_array).map_err(|_| UpdateCheckError::InvalidPublicKey)?;

    let sig_bytes = BASE64_STANDARD
        .decode(signature_b64.trim())
        .map_err(|_| UpdateCheckError::InvalidSignatureFormat)?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| UpdateCheckError::InvalidSignatureFormat)?;
    let signature = Signature::from_bytes(&sig_array);

    verifying_key
        .verify_strict(manifest_bytes, &signature)
        .map_err(|_| UpdateCheckError::SignatureVerificationFailed)?;

    let manifest: UpdateManifest = serde_json::from_slice(manifest_bytes)
        .map_err(|err| UpdateCheckError::InvalidManifest(err.to_string()))?;
    if manifest.schema_version != 1 {
        return Err(UpdateCheckError::InvalidManifest(format!(
            "unsupported schema_version {}",
            manifest.schema_version
        )));
    }
    if let Some(ref entry) = manifest.stable {
        validate_channel_entry(entry, false)?;
    }
    if let Some(ref entry) = manifest.beta {
        validate_channel_entry(entry, true)?;
    }
    Ok(manifest)
}

fn is_valid_sha256(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn posix_shell_quote_path(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let s = path.to_str()?;
    if s.is_empty() || s.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    Some(format!("'{}'", s.replace('\'', "'\\''")))
}

fn validate_channel_entry(
    entry: &ReleaseChannelEntry,
    expected_prerelease: bool,
) -> Result<(), UpdateCheckError> {
    let parsed = AppVersion::parse(&entry.version).ok_or_else(|| {
        UpdateCheckError::InvalidManifest(format!("invalid version string {:?}", entry.version))
    })?;
    if entry.version != parsed.to_string() {
        return Err(UpdateCheckError::InvalidManifest(format!(
            "version {:?} must be canonical SemVer without build metadata",
            entry.version
        )));
    }
    if entry.tag != parsed.display_tag() {
        return Err(UpdateCheckError::InvalidManifest(format!(
            "tag {:?} does not match canonical release tag {:?}",
            entry.tag,
            parsed.display_tag()
        )));
    }
    if parsed.is_prerelease() != expected_prerelease {
        return Err(UpdateCheckError::InvalidManifest(format!(
            "channel entry {:?} has mismatched prerelease status",
            entry.tag
        )));
    }
    validate_release_url(&entry.release_notes_url)?;
    for asset_url in [
        entry.assets.linux_x86_64_deb.as_deref(),
        entry.assets.linux_arm64_deb.as_deref(),
        entry.assets.linux_x86_64_tar.as_deref(),
        entry.assets.linux_arm64_tar.as_deref(),
        entry.assets.macos_arm64_dmg.as_deref(),
        entry.assets.macos_arm64_zip.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        validate_release_url(asset_url)?;
    }
    for (name, url, digest) in [
        (
            "linux_x86_64_deb",
            entry.assets.linux_x86_64_deb.as_deref(),
            entry.asset_sha256.linux_x86_64_deb.as_deref(),
        ),
        (
            "linux_arm64_deb",
            entry.assets.linux_arm64_deb.as_deref(),
            entry.asset_sha256.linux_arm64_deb.as_deref(),
        ),
        (
            "linux_x86_64_tar",
            entry.assets.linux_x86_64_tar.as_deref(),
            entry.asset_sha256.linux_x86_64_tar.as_deref(),
        ),
        (
            "linux_arm64_tar",
            entry.assets.linux_arm64_tar.as_deref(),
            entry.asset_sha256.linux_arm64_tar.as_deref(),
        ),
    ] {
        if url.is_some() && digest.is_none() {
            return Err(UpdateCheckError::InvalidManifest(format!(
                "missing signed SHA-256 digest for {name}"
            )));
        }
    }
    for digest in [
        entry.asset_sha256.linux_x86_64_deb.as_deref(),
        entry.asset_sha256.linux_arm64_deb.as_deref(),
        entry.asset_sha256.linux_x86_64_tar.as_deref(),
        entry.asset_sha256.linux_arm64_tar.as_deref(),
        entry.asset_sha256.macos_arm64_dmg.as_deref(),
        entry.asset_sha256.macos_arm64_zip.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !is_valid_sha256(digest) {
            return Err(UpdateCheckError::InvalidManifest(format!(
                "invalid SHA-256 digest {digest:?}"
            )));
        }
    }
    Ok(())
}

/// Selects the highest available update strictly newer than `current` from a verified manifest.
pub fn select_available_update(
    manifest: &UpdateManifest,
    current: &AppVersion,
    include_beta: bool,
) -> Option<AvailableUpdate> {
    let mut best: Option<AvailableUpdate> = None;

    let mut consider = |channel: UpdateChannel, entry: &ReleaseChannelEntry| {
        let Some(version) = AppVersion::parse(&entry.version) else {
            return;
        };
        if version <= *current {
            return;
        }
        let replace = match &best {
            None => true,
            Some(existing) => version > existing.version,
        };
        if replace {
            best = Some(AvailableUpdate {
                channel,
                version,
                entry: entry.clone(),
            });
        }
    };

    if let Some(ref stable) = manifest.stable {
        consider(UpdateChannel::Stable, stable);
    }
    if include_beta && let Some(ref beta) = manifest.beta {
        consider(UpdateChannel::Beta, beta);
    }
    best
}

/// Configuration for a manifest update check (production defaults or loopback test overrides).
#[derive(Clone, Debug)]
pub struct ManifestCheckConfig {
    pub manifest_url: String,
    pub signature_url: String,
    pub public_key_b64: String,
    pub allow_loopback_http: bool,
}

impl ManifestCheckConfig {
    /// Production configuration pointing at `https://updates.quarrycsv.com/latest.json`,
    /// with optional test-only environment overrides (`QUARRY_UPDATE_MANIFEST_URL`,
    /// `QUARRY_UPDATE_PUBLIC_KEY`, `QUARRY_UPDATE_TEST_ALLOW_HTTP=1`).
    pub fn from_env_or_default() -> Self {
        let manifest_url = std::env::var("QUARRY_UPDATE_MANIFEST_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| LINUX_MANIFEST_URL.to_string());
        let signature_url = std::env::var("QUARRY_UPDATE_SIGNATURE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if manifest_url == LINUX_MANIFEST_URL {
                    LINUX_SIGNATURE_URL.to_string()
                } else {
                    format!("{manifest_url}.sig")
                }
            });
        let public_key_b64 = std::env::var("QUARRY_UPDATE_PUBLIC_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| QUARRY_UPDATE_PUBLIC_KEY_B64.to_string());
        let allow_loopback_http = std::env::var("QUARRY_UPDATE_TEST_ALLOW_HTTP")
            .ok()
            .as_deref()
            == Some("1");
        Self {
            manifest_url,
            signature_url,
            public_key_b64,
            allow_loopback_http,
        }
    }
}

/// Fetches `latest.json` and `latest.json.sig` using the system's `curl` or `wget` binary
/// (keeping zero HTTP/TLS crates linked into Quarry) and cryptographically verifies the manifest
/// with Ed25519 before returning it.
pub fn fetch_and_verify_manifest(
    config: &ManifestCheckConfig,
) -> Result<UpdateManifest, UpdateCheckError> {
    validate_feed_url(&config.manifest_url, config.allow_loopback_http)?;
    validate_feed_url(&config.signature_url, config.allow_loopback_http)?;

    let manifest_bytes = fetch_bounded_bytes(
        &config.manifest_url,
        MAX_UPDATE_MANIFEST_BYTES,
        config.allow_loopback_http,
    )?;
    let sig_bytes = fetch_bounded_bytes(
        &config.signature_url,
        MAX_UPDATE_SIGNATURE_BYTES,
        config.allow_loopback_http,
    )?;
    let sig_str =
        std::str::from_utf8(&sig_bytes).map_err(|_| UpdateCheckError::InvalidSignatureFormat)?;
    verify_and_parse_manifest(&manifest_bytes, sig_str, &config.public_key_b64)
}

fn fetch_bounded_bytes(
    url: &str,
    max_bytes: usize,
    allow_loopback_http: bool,
) -> Result<Vec<u8>, UpdateCheckError> {
    match fetch_with_curl(url, max_bytes, allow_loopback_http) {
        Ok(bytes) => Ok(bytes),
        Err(FetchAttemptError::BinaryNotFound) => {
            match fetch_with_wget(url, max_bytes, allow_loopback_http) {
                Ok(bytes) => Ok(bytes),
                Err(FetchAttemptError::BinaryNotFound) => {
                    Err(UpdateCheckError::NoHttpClientAvailable)
                }
                Err(FetchAttemptError::Error(err)) => Err(err),
            }
        }
        Err(FetchAttemptError::Error(err)) => Err(err),
    }
}

enum FetchAttemptError {
    BinaryNotFound,
    Error(UpdateCheckError),
}

fn fetch_with_curl(
    url: &str,
    max_bytes: usize,
    allow_loopback_http: bool,
) -> Result<Vec<u8>, FetchAttemptError> {
    let proto = if allow_loopback_http && is_loopback_http_url(url) {
        "=http,https"
    } else {
        "=https"
    };
    let mut cmd = Command::new("curl");
    cmd.args([
        "--disable",
        "--silent",
        "--show-error",
        "--fail",
        "--location",
        "--max-redirs",
        "3",
        "--proto",
        proto,
        "--proto-redir",
        proto,
        "--tlsv1.2",
        "--connect-timeout",
        "5",
        "--max-time",
        "15",
        "--max-filesize",
        &max_bytes.to_string(),
        "--user-agent",
        "Quarry",
        "--",
        url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    run_bounded_fetch_command(cmd, max_bytes)
}

fn fetch_with_wget(
    url: &str,
    max_bytes: usize,
    allow_loopback_http: bool,
) -> Result<Vec<u8>, FetchAttemptError> {
    let mut cmd = Command::new("wget");
    cmd.args([
        "--no-config",
        "--quiet",
        "--output-document=-",
        "--tries=1",
        "--timeout=15",
        "--dns-timeout=5",
        "--connect-timeout=5",
        "--max-redirect=3",
        "--user-agent=Quarry",
    ]);
    if !(allow_loopback_http && is_loopback_http_url(url)) {
        cmd.args(["--https-only", "--secure-protocol=TLSv1_2"]);
    }
    cmd.args(["--", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    run_bounded_fetch_command(cmd, max_bytes)
}

fn run_bounded_fetch_command(
    mut cmd: Command,
    max_bytes: usize,
) -> Result<Vec<u8>, FetchAttemptError> {
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(FetchAttemptError::BinaryNotFound);
        }
        Err(err) => {
            return Err(FetchAttemptError::Error(UpdateCheckError::NetworkFailed(
                err.to_string(),
            )));
        }
    };

    let mut stdout_buf = Vec::new();
    let mut too_large = false;
    if let Some(stdout) = child.stdout.take() {
        let mut limited = stdout.take((max_bytes as u64).saturating_add(1));
        if let Err(err) = limited.read_to_end(&mut stdout_buf) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(FetchAttemptError::Error(UpdateCheckError::NetworkFailed(
                err.to_string(),
            )));
        }
        if stdout_buf.len() > max_bytes {
            too_large = true;
            let _ = child.kill();
        }
    }

    let mut stderr_buf = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        let _ = stderr.take(4096).read_to_end(&mut stderr_buf);
    }

    let status = child.wait().map_err(|err| {
        FetchAttemptError::Error(UpdateCheckError::NetworkFailed(err.to_string()))
    })?;

    if too_large {
        return Err(FetchAttemptError::Error(UpdateCheckError::ResponseTooLarge));
    }
    if !status.success() {
        let err_text = String::from_utf8_lossy(&stderr_buf).trim().to_string();
        let detail = if err_text.is_empty() {
            format!("HTTP client exited with status {status}")
        } else {
            err_text
        };
        return Err(FetchAttemptError::Error(UpdateCheckError::NetworkFailed(
            detail,
        )));
    }
    Ok(stdout_buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};

    fn test_keypair() -> (SigningKey, String) {
        // Deterministic test-only seed (never used in production).
        let seed: [u8; 32] = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
            0xff, 0x01, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0,
            0xd0, 0xe0, 0xf0, 0x02,
        ];
        let signing = SigningKey::from_bytes(&seed);
        let pub_b64 = BASE64_STANDARD.encode(signing.verifying_key().as_bytes());
        (signing, pub_b64)
    }

    fn sample_manifest_json() -> Vec<u8> {
        serde_json::to_vec_pretty(&UpdateManifest {
            schema_version: 1,
            generated_at: "2026-12-02T02:00:00Z".into(),
            stable: None,
            beta: Some(ReleaseChannelEntry {
                version: "0.2.0-beta.9".into(),
                tag: "v0.2.0-beta.9".into(),
                build: Some(520),
                published_at: "2026-12-02T02:00:00Z".into(),
                release_notes_url:
                    "https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.9".into(),
                summary: "Adds opt-in in-app update notifications.".into(),
                assets: ReleaseAssets {
                    linux_x86_64_deb: Some(
                        "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-x86_64.deb".into(),
                    ),
                    linux_arm64_deb: Some(
                        "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-arm64.deb".into(),
                    ),
                    linux_x86_64_tar: Some(
                        "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-x86_64.tar.gz".into(),
                    ),
                    linux_arm64_tar: Some(
                        "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-arm64.tar.gz".into(),
                    ),
                    macos_arm64_dmg: Some(
                        "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-macos-arm64.dmg".into(),
                    ),
                    macos_arm64_zip: Some(
                        "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-macos-arm64.zip".into(),
                    ),
                },
                asset_sha256: ReleaseAssetDigests {
                    linux_x86_64_deb: Some("1".repeat(64)),
                    linux_arm64_deb: Some("2".repeat(64)),
                    linux_x86_64_tar: Some("3".repeat(64)),
                    linux_arm64_tar: Some("4".repeat(64)),
                    macos_arm64_dmg: Some("5".repeat(64)),
                    macos_arm64_zip: Some("6".repeat(64)),
                },
            }),
        })
        .unwrap()
    }

    #[test]
    fn embedded_production_public_key_decodes_to_valid_ed25519_key() {
        let bytes = BASE64_STANDARD
            .decode(QUARRY_UPDATE_PUBLIC_KEY_B64)
            .expect("valid base64");
        let arr: [u8; 32] = bytes.try_into().expect("32-byte Ed25519 public key");
        VerifyingKey::from_bytes(&arr).expect("valid Ed25519 point");
    }

    #[test]
    fn app_version_semver_and_prerelease_ordering() {
        let b8 = AppVersion::parse("v0.2.0-beta.8").unwrap();
        let b9 = AppVersion::parse("0.2.0-beta.9").unwrap();
        let b10 = AppVersion::parse("v0.2.0-beta.10").unwrap();
        let rc1 = AppVersion::parse("0.2.0-rc.1").unwrap();
        let stable = AppVersion::parse("0.2.0").unwrap();
        let next = AppVersion::parse("1.0.0").unwrap();

        assert!(b8 < b9);
        assert!(b9 < b10);
        assert!(b10 < rc1);
        assert!(rc1 < stable);
        assert!(stable < next);
        assert!(b8.is_prerelease());
        assert!(!stable.is_prerelease());
        assert!(AppVersion::parse("0.2").is_none());
        assert!(AppVersion::parse("0.2.0-").is_none());
        assert!(AppVersion::parse("0.2.0-beta..1").is_none());
    }

    #[test]
    fn verify_and_parse_manifest_accepts_valid_and_rejects_tampering() {
        let (signing, pub_b64) = test_keypair();
        let payload = sample_manifest_json();
        let sig_b64 = BASE64_STANDARD.encode(signing.sign(&payload).to_bytes());

        let parsed = verify_and_parse_manifest(&payload, &sig_b64, &pub_b64).unwrap();
        assert_eq!(parsed.schema_version, 1);
        let beta = parsed.beta.as_ref().unwrap();
        assert_eq!(beta.version, "0.2.0-beta.9");

        // Tamper one byte of the manifest.
        let mut tampered = payload.clone();
        tampered[10] ^= 0x01;
        assert_eq!(
            verify_and_parse_manifest(&tampered, &sig_b64, &pub_b64),
            Err(UpdateCheckError::SignatureVerificationFailed)
        );

        // Wrong public key rejects.
        assert_eq!(
            verify_and_parse_manifest(&payload, &sig_b64, QUARRY_UPDATE_PUBLIC_KEY_B64),
            Err(UpdateCheckError::SignatureVerificationFailed)
        );

        // Malformed signature rejects.
        assert_eq!(
            verify_and_parse_manifest(&payload, "not-valid-base64!!!", &pub_b64),
            Err(UpdateCheckError::InvalidSignatureFormat)
        );
    }

    #[test]
    fn verify_manifest_rejects_untrusted_release_urls_even_when_signed() {
        let (signing, pub_b64) = test_keypair();
        let evil_manifest = serde_json::to_vec(&UpdateManifest {
            schema_version: 1,
            generated_at: "2026-12-02T02:00:00Z".into(),
            stable: Some(ReleaseChannelEntry {
                version: "1.0.0".into(),
                tag: "v1.0.0".into(),
                build: Some(999),
                published_at: "2026-12-02T02:00:00Z".into(),
                release_notes_url: "https://evil.example.com/quarry".into(),
                summary: "Bad link".into(),
                assets: ReleaseAssets::default(),
                asset_sha256: ReleaseAssetDigests::default(),
            }),
            beta: None,
        })
        .unwrap();
        let sig_b64 = BASE64_STANDARD.encode(signing.sign(&evil_manifest).to_bytes());
        assert!(matches!(
            verify_and_parse_manifest(&evil_manifest, &sig_b64, &pub_b64),
            Err(UpdateCheckError::InvalidUrl(_))
        ));
    }

    #[test]
    fn verify_manifest_requires_sha256_digests_for_linux_assets() {
        let (signing, pub_b64) = test_keypair();
        let missing_sha = serde_json::to_vec(&UpdateManifest {
            schema_version: 1,
            generated_at: "2026-12-02T02:00:00Z".into(),
            stable: None,
            beta: Some(ReleaseChannelEntry {
                version: "0.2.0-beta.9".into(),
                tag: "v0.2.0-beta.9".into(),
                build: Some(520),
                published_at: "2026-12-02T02:00:00Z".into(),
                release_notes_url:
                    "https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.9".into(),
                summary: "Missing digest".into(),
                assets: ReleaseAssets {
                    linux_arm64_deb: Some(
                        "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-arm64.deb".into(),
                    ),
                    ..Default::default()
                },
                asset_sha256: ReleaseAssetDigests::default(),
            }),
        })
        .unwrap();
        let sig_b64 = BASE64_STANDARD.encode(signing.sign(&missing_sha).to_bytes());
        assert!(matches!(
            verify_and_parse_manifest(&missing_sha, &sig_b64, &pub_b64),
            Err(UpdateCheckError::InvalidManifest(_))
        ));
    }

    #[test]
    fn select_available_update_respects_beta_toggle_and_picks_highest() {
        let manifest = UpdateManifest {
            schema_version: 1,
            generated_at: "2026-12-02T02:00:00Z".into(),
            stable: Some(ReleaseChannelEntry {
                version: "0.2.0".into(),
                tag: "v0.2.0".into(),
                build: Some(500),
                published_at: "2026-12-02T02:00:00Z".into(),
                release_notes_url: "https://github.com/danchamorro/quarry/releases/tag/v0.2.0"
                    .into(),
                summary: "Stable release".into(),
                assets: ReleaseAssets::default(),
                asset_sha256: ReleaseAssetDigests::default(),
            }),
            beta: Some(ReleaseChannelEntry {
                version: "0.3.0-beta.1".into(),
                tag: "v0.3.0-beta.1".into(),
                build: Some(600),
                published_at: "2026-12-02T03:00:00Z".into(),
                release_notes_url:
                    "https://github.com/danchamorro/quarry/releases/tag/v0.3.0-beta.1".into(),
                summary: "Next beta".into(),
                assets: ReleaseAssets::default(),
                asset_sha256: ReleaseAssetDigests::default(),
            }),
        };

        let cur = AppVersion::parse("0.2.0-beta.8").unwrap();
        let stable_only = select_available_update(&manifest, &cur, false).unwrap();
        assert_eq!(stable_only.channel, UpdateChannel::Stable);
        assert_eq!(stable_only.version, AppVersion::parse("0.2.0").unwrap());

        let with_beta = select_available_update(&manifest, &cur, true).unwrap();
        assert_eq!(with_beta.channel, UpdateChannel::Beta);
        assert_eq!(
            with_beta.version,
            AppVersion::parse("0.3.0-beta.1").unwrap()
        );

        let already_latest = AppVersion::parse("0.3.0-beta.1").unwrap();
        assert!(select_available_update(&manifest, &already_latest, true).is_none());
    }

    #[test]
    fn preferences_are_offline_by_default_and_prompt_on_second_packaged_launch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quarry/update-preferences");
        let packaged_ctx = InstallContext {
            current_version: AppVersion::parse("0.2.0-beta.8").unwrap(),
            current_build: Some(500),
            install_method: InstallMethod::MacOsSparkleBundle,
            arch: "arm64".into(),
            install_prefix: None,
        };
        let dev_ctx = InstallContext {
            current_version: AppVersion::parse("0.2.0-beta.8").unwrap(),
            current_build: None,
            install_method: InstallMethod::LinuxDevBuild,
            arch: "arm64".into(),
            install_prefix: None,
        };

        let mut prefs = UpdatePreferences::load_from(Some(path.clone()), true);
        assert!(!prefs.auto_check_enabled());
        assert!(prefs.include_beta_enabled(&packaged_ctx.current_version));
        assert!(!prefs.should_show_opt_in_prompt(&packaged_ctx));
        assert!(!prefs.should_run_background_check(&packaged_ctx, 1_800_000_000));

        // Dev build never increments or prompts.
        prefs.record_packaged_launch(&dev_ctx).unwrap();
        assert_eq!(prefs.launch_count, 0);
        assert!(!prefs.should_show_opt_in_prompt(&dev_ctx));

        // First packaged launch: stays completely quiet.
        prefs.record_packaged_launch(&packaged_ctx).unwrap();
        assert_eq!(prefs.launch_count, 1);
        assert!(!prefs.should_show_opt_in_prompt(&packaged_ctx));

        // Second packaged launch: shows one-time opt-in prompt (still 0 network calls!).
        prefs.record_packaged_launch(&packaged_ctx).unwrap();
        assert_eq!(prefs.launch_count, 2);
        assert!(prefs.should_show_opt_in_prompt(&packaged_ctx));
        assert!(!prefs.should_run_background_check(&packaged_ctx, 1_800_000_000));

        // User opts in -> prompt disappears and background check is eligible with 24h throttle.
        prefs.set_auto_check(true).unwrap();
        prefs.set_include_beta(false).unwrap();
        prefs
            .set_dismissed_version(Some("0.2.0-beta.9".into()))
            .unwrap();
        prefs.set_last_checked_unix(1_800_000_000).unwrap();

        let reloaded = UpdatePreferences::load_from(Some(path), true);
        assert!(reloaded.auto_check_enabled());
        assert!(!reloaded.include_beta_enabled(&packaged_ctx.current_version));
        assert!(!reloaded.should_show_opt_in_prompt(&packaged_ctx));
        assert!(!reloaded.should_run_background_check(&packaged_ctx, 1_800_000_000 + 3600));
        assert!(
            reloaded.should_run_background_check(
                &packaged_ctx,
                1_800_000_000 + AUTO_CHECK_INTERVAL_SECS
            )
        );
        assert_eq!(reloaded.dismissed_version.as_deref(), Some("0.2.0-beta.9"));
    }

    #[test]
    fn detect_linux_identifies_tarball_install_and_metadata_tag() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let bin = home.join(".local/bin/quarry-gpui");
        let meta = home.join(".local/share/doc/quarry/RELEASE_METADATA.json");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(meta.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"").unwrap();
        std::fs::write(
            &meta,
            r#"{"name":"Quarry","version":"0.2.0","tag":"v0.2.0-beta.8","architecture":"arm64"}"#,
        )
        .unwrap();

        let ctx = InstallContext::detect_linux(Some(&bin), "0.2.0", None, Some(home), "x86_64");
        assert_eq!(ctx.install_method, InstallMethod::LinuxTarball);
        assert_eq!(ctx.install_prefix, None);
        assert_eq!(
            ctx.current_version,
            AppVersion::parse("0.2.0-beta.8").unwrap()
        );
        assert_eq!(ctx.arch, "arm64");
        assert!(ctx.is_official_packaged_install());

        // Custom-prefix tarball install (`/opt/quarry`) preserves `--prefix` in upgrade command.
        let custom_prefix = dir.path().join("opt/quarry");
        let custom_bin = custom_prefix.join("bin/quarry-gpui");
        let custom_meta = custom_prefix.join("share/doc/quarry/RELEASE_METADATA.json");
        std::fs::create_dir_all(custom_bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(custom_meta.parent().unwrap()).unwrap();
        std::fs::write(&custom_bin, b"").unwrap();
        std::fs::write(
            &custom_meta,
            r#"{"name":"Quarry","version":"0.2.0","tag":"v0.2.0-beta.8","architecture":"arm64"}"#,
        )
        .unwrap();

        let custom_ctx =
            InstallContext::detect_linux(Some(&custom_bin), "0.2.0", None, Some(home), "x86_64");
        assert_eq!(custom_ctx.install_method, InstallMethod::LinuxTarball);
        assert_eq!(
            custom_ctx.install_prefix.as_deref(),
            Some(custom_prefix.as_path())
        );

        let manifest: UpdateManifest = serde_json::from_slice(&sample_manifest_json()).unwrap();
        let avail = select_available_update(&manifest, &custom_ctx.current_version, true).unwrap();
        let default_cmd = avail.recommended_command(&ctx).unwrap();
        assert!(
            default_cmd
                .contains("\"$d/$3/install.sh\"' _ 'Quarry-v0.2.0-beta.9-linux-arm64.tar.gz'")
                && !default_cmd.contains("--prefix"),
            "cmd={default_cmd}"
        );
        let custom_cmd = avail.recommended_command(&custom_ctx).unwrap();
        assert!(
            custom_cmd.contains("--prefix \"$4\"")
                && custom_cmd.ends_with(&format!(" '{}'", custom_prefix.display())),
            "cmd={custom_cmd}"
        );
    }

    #[test]
    fn feed_url_validation_blocks_plain_http_unless_loopback_test_mode() {
        assert!(validate_feed_url("https://updates.quarrycsv.com/latest.json", false).is_ok());
        assert!(validate_feed_url("http://updates.quarrycsv.com/latest.json", false).is_err());
        assert!(validate_feed_url("http://127.0.0.1:8080/latest.json", false).is_err());
        assert!(validate_feed_url("http://127.0.0.1:8080/latest.json", true).is_ok());
        assert!(validate_feed_url("http://example.com/latest.json", true).is_err());
        assert!(validate_feed_url("http://127.0.0.1@evil.com/latest.json", true).is_err());
        assert!(
            validate_feed_url("https://updates.quarrycsv.com/latest.json?id=1", false).is_err()
        );
        assert!(validate_feed_url("https://updates.quarrycsv.com/../secret", false).is_err());
    }

    #[test]
    fn release_url_validation_blocks_prefix_bypass_traversal_and_queries() {
        assert!(
            validate_release_url("https://github.com/danchamorro/quarry/releases/tag/v1.0.0")
                .is_ok()
        );
        assert!(validate_release_url("https://github.com/danchamorro/quarry/releases").is_ok());
        assert!(validate_release_url("https://updates.quarrycsv.com/latest.json").is_ok());
        for bad in [
            "https://github.com/danchamorro/quarry/releases-evil/foo",
            "https://github.com/danchamorro/quarry/releases/../../other/repo",
            "https://github.com/danchamorro/quarry/releases/%2e%2e/other",
            "https://github.com/danchamorro/quarry/releases/tag/v1.0.0?tracking=1",
            "https://github.com/danchamorro/quarry/releases/tag/v1.0.0#section",
            "https://github.com:443/danchamorro/quarry/releases/tag/v1.0.0",
            "https://user@github.com/danchamorro/quarry/releases/tag/v1.0.0",
            "http://github.com/danchamorro/quarry/releases/tag/v1.0.0",
        ] {
            assert!(
                validate_release_url(bad).is_err(),
                "expected URL to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn semver_rejects_leading_zero_prerelease_and_compares_large_numbers() {
        assert!(AppVersion::parse("1.0.0-01").is_none());
        assert!(AppVersion::parse("1.0.0-beta.01").is_none());
        assert!(AppVersion::parse("1.0.0+").is_none());
        assert!(AppVersion::parse("1.0.0+bad;cmd").is_none());

        let small = AppVersion::parse("1.0.0-9").unwrap();
        let huge = AppVersion::parse("1.0.0-999999999999999999999999999999").unwrap();
        assert!(huge > small);
    }

    #[test]
    fn manifest_rejects_tag_with_build_metadata_or_shell_injection() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let pk_b64 = BASE64_STANDARD.encode(signing_key.verifying_key().to_bytes());
        let bad_manifest = br#"{
  "schema_version": 1,
  "generated_at": "2026-12-01T12:00:00Z",
  "stable": null,
  "beta": {
    "version": "0.2.0-beta.9",
    "tag": "v0.2.0-beta.9+$(id)",
    "build": 901,
    "published_at": "2026-12-01T12:00:00Z",
    "release_notes_url": "https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.9",
    "summary": "Tampered tag",
    "assets": {}
  }
}"#;
        let sig = signing_key.sign(bad_manifest);
        let sig_b64 = BASE64_STANDARD.encode(sig.to_bytes());
        let err = verify_and_parse_manifest(bad_manifest, &sig_b64, &pk_b64).unwrap_err();
        assert!(matches!(err, UpdateCheckError::InvalidManifest(_)));
    }

    #[test]
    fn concurrent_preference_instances_preserve_opt_out_during_timestamp_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-preferences");

        let mut initial = UpdatePreferences::load_from(Some(path.clone()), true);
        initial.set_auto_check(true).unwrap();

        // Two separate processes load the same file while auto_check=true.
        let mut proc_a = UpdatePreferences::load_from(Some(path.clone()), true);
        let mut proc_b = UpdatePreferences::load_from(Some(path.clone()), true);

        // Process A opts out.
        proc_a.set_auto_check(false).unwrap();
        // Process B finishes a background check and records last_checked_unix.
        proc_b.set_last_checked_unix(1_800_000_999).unwrap();

        let reloaded = UpdatePreferences::load_from(Some(path), true);
        assert_eq!(reloaded.auto_check, Some(false));
        assert_eq!(reloaded.last_checked_unix, Some(1_800_000_999));
        // Process B's in-memory cache also reflects the merged committed opt-out.
        assert_eq!(proc_b.auto_check, Some(false));
    }
}
