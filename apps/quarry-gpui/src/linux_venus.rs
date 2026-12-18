//! Mesa Venus could take the same ring lock twice while uploading a shader
//! in an Apple Silicon VM, before GPUI could show a window or try OpenGL.
//! Upstream fix: https://docs.mesa3d.org/relnotes/26.2.6.html

use std::ffi::{OsStr, OsString};
use std::process::Command;

const DISABLE: &str = "VK_LOADER_DRIVERS_DISABLE";
const VIRTIO: &str = "virtio_icd*";
const FALLBACK: &str = "QUARRY_VENUS_FALLBACK";
const DRIVER_OVERRIDES: &[&str] = &[
    DISABLE,
    "VK_LOADER_DRIVERS_SELECT",
    "VK_LOADER_DRIVER_ID_FILTER",
    "VK_DRIVER_FILES",
    "VK_ADD_DRIVER_FILES",
    "VK_ICD_FILENAMES",
    "MESA_VK_DEVICE_SELECT",
    "DRI_PRIME",
    "ZED_DEVICE_ID",
];

fn should_restart(
    env: impl Fn(&str) -> Option<OsString>,
    product: impl FnOnce() -> Option<String>,
    probe: impl FnOnce() -> bool,
) -> bool {
    // A launcher can leave an override present but empty. Only a nonempty
    // selection takes precedence, including our own exclusion after exec.
    if DRIVER_OVERRIDES
        .iter()
        .any(|key| env(key).is_some_and(|value| !value.is_empty()))
    {
        return false;
    }
    product().is_some_and(|name| name.trim() == "Apple Virtualization Generic Platform") && probe()
}

/// Preserve even an identical user-supplied exclusion when launching a browser.
pub(super) fn restore_browser_environment(
    command: &mut Command,
    env: impl Fn(&str) -> Option<OsString>,
) {
    if env(FALLBACK).as_deref() == Some(OsStr::new("1")) {
        command.env_remove(FALLBACK);
        if env(DISABLE).as_deref() == Some(OsStr::new(VIRTIO)) {
            command.env_remove(DISABLE);
        }
    }
}

fn affected_driver(vendor: u32, driver: &str, info: &str) -> bool {
    if vendor != 0x106b || driver != "venus" {
        return false;
    }
    // Driver strings include distro revisions, e.g. "Mesa 26.0.8-1ubuntu0.3".
    let Some(version) = info.strip_prefix("Mesa 26.") else {
        return false;
    };
    let Some((minor, patch)) = version.split_once('.') else {
        return false;
    };
    let patch = patch.split(['-', ' ', '+', '~']).next().unwrap_or_default();
    let patch = match patch.split_once('.') {
        Some((patch, revision)) if revision.parse::<u32>().is_ok() => patch,
        Some(_) => return false,
        None => patch,
    };
    matches!(
        (minor.parse::<u32>(), patch.parse::<u32>()),
        (Ok(0 | 1), Ok(_)) | (Ok(2), Ok(0..=5))
    )
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn has_affected_adapter() -> bool {
    // Keep wgpu aligned with GPUI. Only query metadata here, then drop the
    // adapters and instance before restarting or creating the real renderer.
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        flags: wgpu::InstanceFlags::empty(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = gpui_kit::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    adapters.iter().any(|adapter| {
        let info = adapter.get_info();
        affected_driver(info.vendor, &info.driver, &info.driver_info)
    })
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub(super) fn prepare_graphics() {
    use std::{env, fs, os::unix::process::CommandExt};

    if !should_restart(
        |key| env::var_os(key),
        || fs::read_to_string("/sys/class/dmi/id/product_name").ok(),
        has_affected_adapter,
    ) {
        return;
    }

    // The loader has already read its environment. Replace this process once
    // with just the VirtIO ICD excluded, leaving GPUI free to use VirGL.
    // The DISABLE check above prevents recursion and honors user overrides.
    // Linux derives the process name from the exec path. Executing the procfs
    // link directly would rename Quarry to `exe` in process monitors.
    let error = match env::current_exe() {
        Ok(path) => {
            let mut args = env::args_os();
            Command::new(path)
                .arg0(args.next().unwrap_or_default())
                .args(args)
                .env(DISABLE, VIRTIO)
                .env(FALLBACK, "1")
                .exec()
        }
        Err(error) => error,
    };
    eprintln!("Quarry could not restart without the affected Venus driver: {error}");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_affected_apple_venus_drivers() {
        for info in [
            "Mesa 26.0.0",
            "Mesa 26.0.0-rc1",
            "Mesa 26.0.8-1ubuntu0.3",
            "Mesa 26.0.8~kisak1",
            "Mesa 26.1.9",
            "Mesa 26.2.0",
            "Mesa 26.2.4-1ubuntu1~26.04.1",
            "Mesa 26.2.4~26.04.1",
            "Mesa 26.2.5",
            "Mesa 26.2.5+git123",
            "Mesa 26.2.5.1",
        ] {
            assert!(affected_driver(0x106b, "venus", info), "{info}");
        }
    }

    #[test]
    fn leaves_fixed_unknown_and_unrelated_drivers_alone() {
        for info in [
            "Mesa 26.2.6",
            "Mesa 26.2.6.1",
            "Mesa 26.2.6~26.04.1",
            "Mesa 26.2.10-1ubuntu1",
            "Mesa 26.3.1-arch1.3",
            "Mesa 27.0.0",
            "Mesa 25.3.4",
            "Mesa 26.2",
            "Mesa 26.2.x",
            "Mesa 26.2.5a",
            "Mesa 26.2.5.x",
            "?",
        ] {
            assert!(!affected_driver(0x106b, "venus", info), "{info}");
        }
        assert!(!affected_driver(0x106b, "asahi", "Mesa 26.0.8"));
        assert!(!affected_driver(0x10005, "llvmpipe", "Mesa 26.0.8"));
        assert!(!affected_driver(0x8086, "venus", "Mesa 26.0.8"));
    }

    #[test]
    fn only_probes_apple_guests_and_only_restarts_for_affected_drivers() {
        for name in [None, Some("Other Platform".into())] {
            assert!(!should_restart(
                |_| None,
                || name,
                || panic!("unexpected probe")
            ));
        }
        let guest = || Some(" Apple Virtualization Generic Platform\n".into());
        assert!(!should_restart(|_| None, guest, || false));
        assert!(should_restart(|_| None, guest, || true));
    }

    #[test]
    fn restarted_process_skips_both_dmi_and_vulkan() {
        assert!(!should_restart(
            |key| (key == DISABLE).then(|| VIRTIO.into()),
            || panic!("already restarted"),
            || panic!("already restarted"),
        ));
    }

    #[test]
    fn empty_overrides_allow_recovery_and_nonempty_ones_skip_the_probe() {
        for &key in DRIVER_OVERRIDES {
            let guest = || Some("Apple Virtualization Generic Platform".into());
            assert!(should_restart(
                |name| (name == key).then(OsString::new),
                guest,
                || true,
            ));
            assert!(!should_restart(
                |name| (name == key).then(|| VIRTIO.into()),
                guest,
                || panic!("unexpected probe with {key}"),
            ));
        }
    }

    #[test]
    fn browser_inherits_manual_driver_choices_but_not_quarrys_fallback() {
        let mut manual = Command::new("xdg-open");
        restore_browser_environment(&mut manual, |key| (key == DISABLE).then(|| VIRTIO.into()));
        assert_eq!(manual.get_envs().count(), 0);

        let mut automatic = Command::new("xdg-open");
        restore_browser_environment(&mut automatic, |key| match key {
            DISABLE => Some(VIRTIO.into()),
            FALLBACK => Some("1".into()),
            _ => None,
        });
        for key in [FALLBACK, DISABLE] {
            assert!(
                automatic
                    .get_envs()
                    .any(|entry| entry == (OsStr::new(key), None))
            );
        }
    }
}
