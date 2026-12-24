//! Single resolver for Quarry's two on-disk preference layouts, shared by the desktop app and CLI.
//!
//! `ConfigLayout::AppSupport` is `~/Library/Application Support/Quarry` on macOS,
//! `%APPDATA%\Quarry` on Windows, and the XDG `quarry` directory elsewhere.
//! `ConfigLayout::Xdg` is the XDG `quarry` directory on every Unix, including macOS,
//! and `%APPDATA%\quarry` on Windows.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigLayout {
    AppSupport,
    Xdg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigOs {
    Macos,
    Windows,
    Unix,
}

#[derive(Clone, Debug, Default)]
pub struct ConfigRoots {
    pub config_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
}

impl ConfigRoots {
    pub fn from_env() -> Self {
        Self {
            config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            home: std::env::var_os("HOME").map(PathBuf::from),
            appdata: std::env::var_os("APPDATA").map(PathBuf::from),
        }
    }
}

pub fn current_os() -> ConfigOs {
    if cfg!(target_os = "macos") {
        ConfigOs::Macos
    } else if cfg!(target_os = "windows") {
        ConfigOs::Windows
    } else {
        ConfigOs::Unix
    }
}

pub fn preference_file(
    layout: ConfigLayout,
    os: ConfigOs,
    file_name: &str,
    roots: &ConfigRoots,
) -> Option<PathBuf> {
    let file_name = bare_file_name(file_name)?;
    match (layout, os) {
        (ConfigLayout::AppSupport, ConfigOs::Macos) => roots
            .home
            .as_deref()
            .filter(|root| root.is_absolute())
            .map(|root| {
                root.join("Library/Application Support/Quarry")
                    .join(file_name)
            }),
        (_, ConfigOs::Windows) => {
            let folder = match layout {
                ConfigLayout::AppSupport => "Quarry",
                ConfigLayout::Xdg => "quarry",
            };
            roots
                .appdata
                .as_deref()
                .filter(|root| root.is_absolute())
                .map(|root| root.join(folder).join(file_name))
        }
        (ConfigLayout::AppSupport, ConfigOs::Unix)
        | (ConfigLayout::Xdg, ConfigOs::Macos | ConfigOs::Unix) => {
            xdg_quarry_dir(roots).map(|dir| dir.join(file_name))
        }
    }
}

fn xdg_quarry_dir(roots: &ConfigRoots) -> Option<PathBuf> {
    let (root, components) = managed_xdg_dir(roots, ConfigOs::Unix)?;
    Some(components.iter().fold(root, |dir, name| dir.join(name)))
}

/// Splits the [`ConfigLayout::Xdg`] directory into the user's own root and the components
/// Quarry creates beneath it.
///
/// Callers that open files must follow symbolic links only in the root, so the two parts
/// are returned separately for [`crate::ContainedDir::open_directory_under_root`].
pub fn managed_xdg_dir(
    roots: &ConfigRoots,
    os: ConfigOs,
) -> Option<(PathBuf, &'static [&'static str])> {
    let absolute = |root: &Option<PathBuf>| {
        root.as_deref()
            .filter(|r| r.is_absolute())
            .map(Path::to_path_buf)
    };
    if os == ConfigOs::Windows {
        return absolute(&roots.appdata).map(|root| (root, ["quarry"].as_slice()));
    }
    if let Some(root) = absolute(&roots.config_home) {
        return Some((root, ["quarry"].as_slice()));
    }
    absolute(&roots.home).map(|root| (root, [".config", "quarry"].as_slice()))
}

fn bare_file_name(file_name: &str) -> Option<&str> {
    if file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains('\0')
    {
        None
    } else {
        Some(file_name)
    }
}
