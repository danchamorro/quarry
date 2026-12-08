//! Single resolver for Quarry's two on-disk preference layouts.
//!
//! `ConfigLayout::AppSupport` is `~/Library/Application Support/Quarry` on macOS,
//! `%APPDATA%\Quarry` on Windows, and the XDG `quarry` directory elsewhere.
//! `ConfigLayout::Xdg` is the XDG `quarry` directory on every Unix, including macOS,
//! and `%APPDATA%\quarry` on Windows.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigLayout {
    AppSupport,
    Xdg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigOs {
    Macos,
    Windows,
    Unix,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ConfigRoots {
    pub config_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
}

impl ConfigRoots {
    pub(crate) fn from_env() -> Self {
        Self {
            config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            home: std::env::var_os("HOME").map(PathBuf::from),
            appdata: std::env::var_os("APPDATA").map(PathBuf::from),
        }
    }
}

pub(crate) fn current_os() -> ConfigOs {
    if cfg!(target_os = "macos") {
        ConfigOs::Macos
    } else if cfg!(target_os = "windows") {
        ConfigOs::Windows
    } else {
        ConfigOs::Unix
    }
}

pub(crate) fn preference_file(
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

pub(crate) fn storage_preferences_file() -> Option<PathBuf> {
    storage_preferences_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn storage_preferences_file_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(ConfigLayout::AppSupport, os, "storage-preferences", roots)
}

pub(crate) fn update_preferences_file() -> Option<PathBuf> {
    update_preferences_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn update_preferences_file_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(ConfigLayout::AppSupport, os, "update-preferences", roots)
}

pub(crate) fn whitespace_preferences_file() -> Option<PathBuf> {
    whitespace_preferences_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn whitespace_preferences_file_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(ConfigLayout::AppSupport, os, "view-preferences", roots)
}

pub(crate) fn word_wrap_preferences_file() -> Option<PathBuf> {
    word_wrap_preferences_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn word_wrap_preferences_file_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(ConfigLayout::AppSupport, os, "word-wrap-preferences", roots)
}

pub(crate) fn vim_preferences_file() -> Option<PathBuf> {
    vim_preferences_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn vim_preferences_file_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(
        ConfigLayout::AppSupport,
        os,
        "vim-motions-preference",
        roots,
    )
}

pub(crate) fn theme_preferences_file() -> Option<PathBuf> {
    theme_preferences_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn theme_preferences_file_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(ConfigLayout::Xdg, os, "theme-preferences", roots)
}

pub(crate) fn custom_themes_dir() -> Option<PathBuf> {
    custom_themes_dir_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn custom_themes_dir_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(ConfigLayout::Xdg, os, "themes", roots)
}

pub(crate) fn keymap_file() -> Option<PathBuf> {
    keymap_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn keymap_file_in(roots: &ConfigRoots, os: ConfigOs) -> Option<PathBuf> {
    preference_file(ConfigLayout::Xdg, os, "keymap.toml", roots)
}

pub(crate) fn semantic_tint_preferences_file() -> Option<PathBuf> {
    semantic_tint_preferences_file_in(&ConfigRoots::from_env(), current_os())
}

pub(crate) fn semantic_tint_preferences_file_in(
    roots: &ConfigRoots,
    os: ConfigOs,
) -> Option<PathBuf> {
    preference_file(ConfigLayout::Xdg, os, "view-preferences", roots)
}

fn xdg_quarry_dir(roots: &ConfigRoots) -> Option<PathBuf> {
    roots
        .config_home
        .as_deref()
        .filter(|root| root.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            roots
                .home
                .as_deref()
                .filter(|root| root.is_absolute())
                .map(|root| root.join(".config"))
        })
        .map(|root| root.join("quarry"))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(config_home: Option<&str>, home: Option<&str>, appdata: Option<&str>) -> ConfigRoots {
        ConfigRoots {
            config_home: config_home.map(PathBuf::from),
            home: home.map(PathBuf::from),
            appdata: appdata.map(PathBuf::from),
        }
    }

    #[test]
    fn app_support_and_xdg_layouts_stay_distinct() {
        // `is_absolute` follows the host, so the Windows fixture uses a host-absolute root.
        let appdata_root = if cfg!(windows) {
            "C:/Users/ada/AppData/Roaming"
        } else {
            "/Users/ada/AppData/Roaming"
        };
        let win = roots(None, None, Some(appdata_root));
        #[cfg(unix)]
        let mac_home = roots(None, Some("/Users/ada"), None);
        #[cfg(unix)]
        let mac_xdg = roots(Some("/Users/ada/xdg"), Some("/Users/ada"), None);
        #[cfg(unix)]
        let unix_home = roots(None, Some("/home/ada"), None);
        #[cfg(unix)]
        let unix_xdg = roots(Some("/home/ada/xdg"), Some("/home/ada"), None);

        let app_support = [
            storage_preferences_file_in,
            update_preferences_file_in,
            whitespace_preferences_file_in,
            word_wrap_preferences_file_in,
            vim_preferences_file_in,
        ];
        let xdg = [
            theme_preferences_file_in,
            custom_themes_dir_in,
            keymap_file_in,
            semantic_tint_preferences_file_in,
        ];
        let app_support_names = [
            "storage-preferences",
            "update-preferences",
            "view-preferences",
            "word-wrap-preferences",
            "vim-motions-preference",
        ];
        let xdg_names = [
            "theme-preferences",
            "themes",
            "keymap.toml",
            "view-preferences",
        ];

        for (resolve, name) in app_support.into_iter().zip(app_support_names) {
            assert_eq!(
                resolve(&win, ConfigOs::Windows),
                Some(PathBuf::from(appdata_root).join("Quarry").join(name))
            );
            assert_eq!(
                resolve(&roots(None, Some("relative"), None), ConfigOs::Unix),
                None
            );
            #[cfg(unix)]
            {
                assert_eq!(
                    resolve(&mac_home, ConfigOs::Macos),
                    Some(PathBuf::from(format!(
                        "/Users/ada/Library/Application Support/Quarry/{name}"
                    )))
                );
                assert_eq!(
                    resolve(&unix_home, ConfigOs::Unix),
                    Some(PathBuf::from(format!("/home/ada/.config/quarry/{name}")))
                );
                assert_eq!(
                    resolve(&unix_xdg, ConfigOs::Unix),
                    Some(PathBuf::from(format!("/home/ada/xdg/quarry/{name}")))
                );
            }
        }

        for (resolve, name) in xdg.into_iter().zip(xdg_names) {
            assert_eq!(
                resolve(&win, ConfigOs::Windows),
                Some(PathBuf::from(appdata_root).join("quarry").join(name))
            );
            #[cfg(unix)]
            {
                assert_eq!(
                    resolve(&mac_home, ConfigOs::Macos),
                    Some(PathBuf::from(format!("/Users/ada/.config/quarry/{name}")))
                );
                assert_eq!(
                    resolve(&mac_xdg, ConfigOs::Macos),
                    Some(PathBuf::from(format!("/Users/ada/xdg/quarry/{name}")))
                );
                assert_eq!(
                    resolve(&unix_xdg, ConfigOs::Unix),
                    Some(PathBuf::from(format!("/home/ada/xdg/quarry/{name}")))
                );
            }
        }
    }

    #[test]
    fn relative_config_home_falls_back_to_absolute_home() {
        let home = if cfg!(windows) {
            "C:/Users/ada"
        } else {
            "/home/ada"
        };
        let with_home = roots(Some("relative"), Some(home), None);
        assert_eq!(
            whitespace_preferences_file_in(&with_home, ConfigOs::Unix),
            Some(
                PathBuf::from(home)
                    .join(".config")
                    .join("quarry")
                    .join("view-preferences")
            )
        );
        let no_home = roots(Some("relative"), None, None);
        assert_eq!(
            whitespace_preferences_file_in(&no_home, ConfigOs::Unix),
            None
        );
    }

    #[test]
    fn hand_rolled_config_paths_fail_outside_this_module() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        collect_offenders(&root, &mut offenders);
        assert!(
            offenders.is_empty(),
            "build Quarry config paths with config_paths::preference_file (ConfigLayout::AppSupport or ConfigLayout::Xdg), not a copied env block. Offenders: {offenders:?}"
        );
    }

    fn collect_offenders(dir: &Path, offenders: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_offenders(&path, offenders);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            if path.file_name().and_then(|name| name.to_str()) == Some("config_paths.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (line_no, line) in text.lines().enumerate() {
                if line.contains("Library/Application Support/Quarry")
                    || line.contains("var_os(\"XDG_CONFIG_HOME\")")
                    || line.contains("var_os(\"APPDATA\")")
                {
                    offenders.push(format!(
                        "{}:{}",
                        path.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")))
                            .unwrap_or(&path)
                            .display(),
                        line_no + 1
                    ));
                }
            }
        }
    }
}
