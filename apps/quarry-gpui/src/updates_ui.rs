//! GPUI update orchestration, macOS Sparkle 2 global handle, opt-in prompt dialog,
//! Update Settings dialog, and Linux/fallback update-available banner.

use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme, Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
};
use gpui_kit::{prelude::*, *};
use quarry_workbench::{
    AvailableUpdate, InstallContext, ManifestCheckConfig, UPDATE_FEED_BASE_URL,
    current_unix_timestamp, fetch_and_verify_manifest, validate_release_url,
};

use crate::operations::{DialogAnchor, open_menu_dialog};
use crate::workbench::WorkbenchController;

#[cfg(target_os = "macos")]
use crate::sparkle_macos::SparkleBridge;

/// App-wide handle to macOS Sparkle 2 (or a no-op stub on non-macOS targets).
pub struct AppSparkleHandle {
    #[cfg(target_os = "macos")]
    bridge: Option<SparkleBridge>,
    #[cfg(target_os = "macos")]
    init_error: Option<String>,
}

impl Global for AppSparkleHandle {}

impl AppSparkleHandle {
    pub fn init(
        auto_check: bool,
        include_beta: bool,
        relaunch_wakeup: Arc<dyn Fn() + Send + Sync>,
        cx: &mut App,
    ) {
        #[cfg(target_os = "macos")]
        {
            let (bridge, init_error) =
                match SparkleBridge::try_initialize(auto_check, include_beta, relaunch_wakeup) {
                    Ok(bridge) => (bridge, None),
                    Err(error) => {
                        eprintln!("Quarry Sparkle updater unavailable: {error}");
                        (None, Some(error))
                    }
                };
            cx.set_global(Self { bridge, init_error });
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (auto_check, include_beta, relaunch_wakeup);
            cx.set_global(Self {});
        }
    }

    pub fn is_active(cx: &App) -> bool {
        #[cfg(target_os = "macos")]
        {
            cx.try_global::<Self>()
                .is_some_and(|handle| handle.bridge.is_some())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            false
        }
    }

    #[cfg(target_os = "macos")]
    pub fn init_error(cx: &App) -> Option<String> {
        cx.try_global::<Self>().and_then(|h| h.init_error.clone())
    }

    #[cfg(not(target_os = "macos"))]
    pub fn init_error(_cx: &App) -> Option<String> {
        None
    }

    pub fn sync_preferences(auto_check: bool, include_beta: bool, cx: &App) {
        #[cfg(target_os = "macos")]
        {
            if let Some(handle) = cx.try_global::<Self>()
                && let Some(ref bridge) = handle.bridge
            {
                bridge.sync_preferences(auto_check, include_beta);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (auto_check, include_beta, cx);
        }
    }

    pub fn set_has_unsaved_or_busy_work(dirty_or_busy: bool, cx: &App) {
        #[cfg(target_os = "macos")]
        {
            if let Some(handle) = cx.try_global::<Self>()
                && let Some(ref bridge) = handle.bridge
            {
                bridge.set_has_unsaved_or_busy_work(dirty_or_busy);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (dirty_or_busy, cx);
        }
    }

    pub fn take_relaunch_review_needed(cx: &App) -> bool {
        #[cfg(target_os = "macos")]
        {
            cx.try_global::<Self>()
                .and_then(|h| h.bridge.as_ref())
                .is_some_and(SparkleBridge::take_relaunch_review_needed)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            false
        }
    }

    pub fn invoke_pending_relaunch_install(cx: &App) -> bool {
        #[cfg(target_os = "macos")]
        {
            cx.try_global::<Self>()
                .and_then(|h| h.bridge.as_ref())
                .is_some_and(SparkleBridge::invoke_pending_relaunch_install)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            false
        }
    }

    pub fn defer_pending_relaunch(cx: &App) -> bool {
        #[cfg(target_os = "macos")]
        {
            cx.try_global::<Self>()
                .and_then(|h| h.bridge.as_ref())
                .is_some_and(SparkleBridge::defer_pending_relaunch)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            false
        }
    }
}

/// Validates `url` against Quarry's HTTPS release allowlist before opening it with the OS browser.
pub fn open_external_url_validated(url: &str) -> Result<(), String> {
    validate_release_url(url).map_err(|err| err.to_string())?;
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .arg(url)
            .spawn()
            .map_err(|err| format!("Could not open URL in browser: {err}"))?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let mut command = Command::new("xdg-open");
        #[cfg(target_arch = "aarch64")]
        crate::linux_venus::restore_browser_environment(&mut command, |key| std::env::var_os(key));
        command
            .arg(url)
            .spawn()
            .map_err(|err| format!("Could not open URL in browser: {err}"))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Err(format!(
            "Automatic browser opening is not configured on this platform: {url}"
        ))
    }
}

/// Triggers an interactive or background update check.
///
/// - On macOS with a Sparkle-enabled `.app` bundle, routes through Sparkle 2 (which handles
///   native dialogs, EdDSA + Developer ID verification, download, and Install & Relaunch).
/// - On Linux (or non-Sparkle builds when triggered manually), spawns a background thread to
///   fetch and Ed25519-verify `https://updates.quarrycsv.com/latest.json` without blocking UI.
pub fn trigger_update_check(
    controller: Entity<WorkbenchController>,
    interactive: bool,
    cx: &mut App,
) {
    let (auto_check, include_beta, is_packaged, already_checking) = {
        let c = controller.read(cx);
        (
            c.update_prefs.auto_check_enabled(),
            c.update_prefs
                .include_beta_enabled(&c.install_context.current_version),
            c.install_context.is_official_packaged_install(),
            c.update_check_in_progress,
        )
    };

    if !interactive && (!auto_check || !is_packaged) {
        return;
    }

    AppSparkleHandle::sync_preferences(auto_check, include_beta, cx);

    #[cfg(target_os = "macos")]
    {
        if let Some(handle) = cx.try_global::<AppSparkleHandle>()
            && let Some(ref bridge) = handle.bridge
        {
            let status_msg = if interactive {
                match bridge.check_for_updates_interactive() {
                    crate::sparkle_macos::SparkleCheckOutcome::StartedSparkleCheck => {
                        Some("Opened Sparkle updater.".into())
                    }
                    crate::sparkle_macos::SparkleCheckOutcome::InvokedDeferredInstall => {
                        Some("Installing downloaded update and relaunching…".into())
                    }
                    crate::sparkle_macos::SparkleCheckOutcome::ResumedUnsavedReview => Some(
                        "Save or discard unsaved edits to finish installing the downloaded update."
                            .into(),
                    ),
                }
            } else {
                bridge.check_for_updates_in_background();
                None
            };
            let now = current_unix_timestamp();
            controller.update(cx, |c, cx| {
                let _ = c.update_prefs.set_last_checked_unix(now);
                if let Some(msg) = status_msg {
                    c.update_status_message = Some(msg);
                }
                cx.notify();
            });
            return;
        }
    }

    if already_checking {
        return;
    }

    // Check if running a source/dev build without a test feed override: allow manual checks
    // against the live signed manifest too (so users on source builds can still check manually),
    // while background checks stay blocked above for non-packaged builds.
    let dispatch_unix = current_unix_timestamp();
    controller.update(cx, |c, cx| {
        c.update_check_in_progress = true;
        if !interactive {
            // Advance throttle timestamp on background dispatch so offline/failed checks still
            // respect the 24-hour background interval instead of retrying on every launch.
            let _ = c.update_prefs.set_last_checked_unix(dispatch_unix);
        } else {
            c.update_status_message = Some("Checking for updates…".into());
        }
        cx.notify();
    });

    let config = ManifestCheckConfig::from_env_or_default();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("quarry-update-check".into())
        .spawn(move || {
            let result = fetch_and_verify_manifest(&config);
            let _ = tx.send(result);
        })
        .ok();

    let target = controller.clone();
    cx.spawn(async move |cx| {
        let result = loop {
            match rx.try_recv() {
                Ok(res) => break res,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(50))
                        .await;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    break Err(quarry_workbench::UpdateCheckError::NetworkFailed(
                        "Update check worker terminated unexpectedly.".into(),
                    ));
                }
            }
        };
        let now = current_unix_timestamp();
        cx.update(|cx| {
            target.update(cx, |c, cx| {
                c.apply_manifest_check_result(interactive, result, now, cx);
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

/// One-time ask-before-first-check dialog shown on the second launch of an official packaged
/// Quarry installation when `auto_check` is still unset. Zero network traffic occurs before
/// the user clicks "Check Automatically".
pub fn open_update_opt_in_dialog(
    controller: Entity<WorkbenchController>,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let on_closed = Rc::new(on_closed);
    let anchor = DialogAnchor::new(cx);

    window.open_dialog(cx, move |dialog, _, _cx| {
        let on_closed = Rc::clone(&on_closed);
        let controller_accept = controller.clone();
        let controller_decline = controller.clone();
        let anchor_el = anchor.clone();
        let anchor_accept = anchor.clone();
        let anchor_decline = anchor.clone();

        dialog
            .title("Automatic Update Checks")
            .w(px(460.))
            .overlay_closable(false)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .id("update-opt-in-heading")
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Would you like Quarry to check for updates automatically?"),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child(format!(
                                    "Quarry collects zero telemetry and never sends your files or device details. Update checks only fetch a signed static feed from {UPDATE_FEED_BASE_URL}."
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(cx.theme().muted_foreground)
                                .child("You can change this anytime in Quarry > Update Settings…"),
                        ),
                )
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("update-opt-in-decline")
                            .label("Don't Check")
                            .small()
                            .on_click(move |_, window, cx| {
                                let (committed_auto, committed_beta) =
                                    controller_decline.update(cx, |c, cx| {
                                        let _ = c.decline_update_opt_in(cx);
                                        (
                                            c.update_prefs.auto_check_enabled(),
                                            c.update_prefs.include_beta_enabled(
                                                &c.install_context.current_version,
                                            ),
                                        )
                                    });
                                AppSparkleHandle::sync_preferences(
                                    committed_auto,
                                    committed_beta,
                                    cx,
                                );
                                anchor_decline.cancel(window, cx);
                            }),
                    )
                    .child(anchor_el.element())
                    .child(
                        Button::new("update-opt-in-accept")
                            .label("Check Automatically")
                            .primary()
                            .small()
                            .on_click(move |_, window, cx| {
                                let (saved_ok, committed_auto, committed_beta) =
                                    controller_accept.update(cx, |c, cx| {
                                        let ok = c.accept_update_opt_in(cx).is_ok();
                                        (
                                            ok,
                                            c.update_prefs.auto_check_enabled(),
                                            c.update_prefs.include_beta_enabled(
                                                &c.install_context.current_version,
                                            ),
                                        )
                                    });
                                AppSparkleHandle::sync_preferences(
                                    committed_auto,
                                    committed_beta,
                                    cx,
                                );
                                if saved_ok && committed_auto {
                                    trigger_update_check(controller_accept.clone(), false, cx);
                                }
                                anchor_accept.cancel(window, cx);
                            }),
                    ),
            )
            .on_close(move |_, window, cx| {
                on_closed(window, cx);
            })
    });
}

/// Update Settings dialog (`Quarry > Update Settings…` / Command Palette).
pub fn open_update_settings_dialog(
    controller: Entity<WorkbenchController>,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let on_closed = Rc::new(on_closed);
    let anchor = DialogAnchor::new(cx);

    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed = Rc::clone(&on_closed);
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();

        let (
            version_text,
            install_label,
            auto_check,
            include_beta,
            checking,
            status_text,
            pref_error,
            sparkle_error,
            available_summary,
        ) = {
            let c = controller.read(cx);
            let cur = &c.install_context.current_version;
            let available = c.available_update.as_ref().map(|u| {
                format!(
                    "Update available: {} ({}) — {}",
                    u.entry.tag,
                    u.channel.label(),
                    u.install_guidance(&c.install_context)
                )
            });
            (
                cur.display_tag(),
                c.install_context.install_method.label().to_string(),
                c.update_prefs.auto_check_enabled(),
                c.update_prefs.include_beta_enabled(cur),
                c.update_check_in_progress,
                c.update_status_message.clone(),
                c.update_prefs.load_error.clone(),
                AppSparkleHandle::init_error(cx),
                available,
            )
        };

        let c_auto = controller.clone();
        let c_beta = controller.clone();
        let c_check = controller.clone();

        dialog
            .title("Update Settings")
            .w(px(480.))
            .overlay_closable(true)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let c_auto = c_auto.clone();
                let c_beta = c_beta.clone();
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "Zero telemetry · Offline by default. When enabled or triggered manually, Quarry only fetches a signed static feed from {UPDATE_FEED_BASE_URL}."
                            )),
                    )
                    .child(
                        div()
                            .p_2()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().secondary)
                            .text_size(px(11.))
                            .child(format!(
                                "Installed version: {version_text}\nInstall type: {install_label}"
                            )),
                    )
                    .child(
                        Checkbox::new("update-settings-auto-toggle")
                            .label("Check for updates automatically")
                            .checked(auto_check)
                            .on_click(move |checked, window, cx| {
                                let enabled = *checked;
                                let (committed_auto, committed_beta) = c_auto.update(cx, |c, cx| {
                                    let _ = c.set_auto_update_checks(enabled, cx);
                                    (
                                        c.update_prefs.auto_check_enabled(),
                                        c.update_prefs.include_beta_enabled(
                                            &c.install_context.current_version,
                                        ),
                                    )
                                });
                                AppSparkleHandle::sync_preferences(
                                    committed_auto,
                                    committed_beta,
                                    cx,
                                );
                                window.refresh();
                            }),
                    )
                    .child(
                        Checkbox::new("update-settings-beta-toggle")
                            .label("Include beta releases")
                            .checked(include_beta)
                            .on_click(move |checked, window, cx| {
                                let beta = *checked;
                                let (committed_auto, committed_beta) = c_beta.update(cx, |c, cx| {
                                    let _ = c.set_include_beta_updates(beta, cx);
                                    (
                                        c.update_prefs.auto_check_enabled(),
                                        c.update_prefs.include_beta_enabled(
                                            &c.install_context.current_version,
                                        ),
                                    )
                                });
                                AppSparkleHandle::sync_preferences(
                                    committed_auto,
                                    committed_beta,
                                    cx,
                                );
                                window.refresh();
                            }),
                    );

                if let Some(ref summary) = available_summary {
                    col = col.child(
                        div()
                            .id("update-settings-available")
                            .p_2()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(cx.theme().primary)
                            .text_size(px(11.))
                            .child(summary.clone()),
                    );
                } else if let Some(ref status) = status_text {
                    col = col.child(
                        div()
                            .id("update-settings-status")
                            .text_size(px(11.))
                            .text_color(cx.theme().muted_foreground)
                            .child(status.clone()),
                    );
                }

                if let Some(ref err) = pref_error {
                    col = col.child(
                        div()
                            .text_size(px(11.))
                            .text_color(cx.theme().danger)
                            .child(err.clone()),
                    );
                }

                if let Some(ref err) = sparkle_error {
                    col = col.child(
                        div()
                            .text_size(px(11.))
                            .text_color(cx.theme().danger)
                            .child(err.clone()),
                    );
                }

                content.child(col)
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("update-settings-check-now")
                            .label(if checking { "Checking…" } else { "Check Now" })
                            .disabled(checking)
                            .small()
                            .on_click(move |_, _, cx| {
                                trigger_update_check(c_check.clone(), true, cx);
                            }),
                    )
                    .child(anchor_el.element())
                    .child(
                        Button::new("update-settings-close")
                            .label("Close")
                            .primary()
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    ),
            )
            .on_close(move |_, window, cx| {
                on_closed(window, cx);
            })
    });
}

/// Non-blocking top banner rendered when a cryptographically verified newer release is available.
pub fn render_update_available_banner(
    controller: Entity<WorkbenchController>,
    update: &AvailableUpdate,
    ctx: &InstallContext,
    tokens: &quarry_workbench::theme::Palette,
    copied_command: bool,
    cx: &App,
) -> AnyElement {
    let banner_bg = rgb(tokens.chrome.to_rgb_hex());
    let border_color = cx.theme().border;
    let accent = cx.theme().primary;
    let text_color = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;

    let primary_url = update.primary_action_url(ctx).to_string();
    let notes_url = update.entry.release_notes_url.clone();
    let guidance = update.install_guidance(ctx);
    let recommended_cmd = update.recommended_command(ctx);
    let headline = format!(
        "Quarry {} ({}) is available",
        update.entry.tag,
        update.channel.label()
    );
    let detail = if update.entry.summary.trim().is_empty() {
        guidance
    } else {
        format!("{} {}", update.entry.summary.trim(), guidance)
    };

    let c_open = controller.clone();
    let c_notes = controller.clone();
    let c_copy = controller.clone();
    let c_dismiss = controller.clone();

    let mut actions = div().flex().items_center().gap_2().flex_shrink_0();

    actions = actions.child(
        Button::new("update-banner-open-url")
            .label("Download")
            .primary()
            .xsmall()
            .on_click(move |_, _, cx| {
                if let Err(err) = open_external_url_validated(&primary_url) {
                    c_open.update(cx, |c, cx| {
                        c.update_status_message = Some(err);
                        cx.notify();
                    });
                }
            }),
    );

    if notes_url != update.primary_action_url(ctx) {
        actions = actions.child(
            Button::new("update-banner-release-notes")
                .label("Release Notes")
                .xsmall()
                .on_click(move |_, _, cx| {
                    if let Err(err) = open_external_url_validated(&notes_url) {
                        c_notes.update(cx, |c, cx| {
                            c.update_status_message = Some(err);
                            cx.notify();
                        });
                    }
                }),
        );
    }

    if let Some(cmd) = recommended_cmd {
        actions = actions.child(
            Button::new("update-banner-copy-cmd")
                .label(if copied_command {
                    "Copied Command"
                } else {
                    "Copy Update Command"
                })
                .xsmall()
                .on_click(move |_, _, cx| {
                    crate::bump_clipboard_generation(cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                    c_copy.update(cx, |c, cx| {
                        c.update_command_copied = true;
                        cx.notify();
                    });
                }),
        );
    }

    actions = actions.child(
        Button::new("update-banner-dismiss")
            .label("Dismiss")
            .xsmall()
            .on_click(move |_, _, cx| {
                c_dismiss.update(cx, |c, cx| {
                    let _ = c.dismiss_available_update(cx);
                });
            }),
    );

    div()
        .id("update-available-banner")
        .role(Role::Status)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_1p5()
        .bg(banner_bg)
        .border_b_1()
        .border_color(border_color)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .w(px(8.))
                        .h(px(8.))
                        .rounded(px(4.))
                        .bg(accent)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(text_color)
                        .flex_shrink_0()
                        .child(headline),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(muted)
                        .truncate()
                        .child(detail),
                ),
        )
        .child(actions)
        .into_any_element()
}
