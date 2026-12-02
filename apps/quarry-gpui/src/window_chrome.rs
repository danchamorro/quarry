use gpui_kit::{Decorations, WindowControls};

#[cfg(not(target_os = "macos"))]
use std::rc::Rc;

#[cfg(not(target_os = "macos"))]
use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent,
    ParentElement, Render, Styled, Window, WindowControlArea,
    component::{
        ActiveTheme, Icon, IconName, InteractiveElementExt as _, Sizable,
        button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants},
        menu::AppMenuBar,
        window_corner_radii,
    },
    div,
    prelude::FluentBuilder as _,
    px, rgb, transparent_black,
};

#[cfg(not(target_os = "macos"))]
type CloseWindowCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Compact height (px) for the in-window menu bar when the compositor provides
/// server-side decorations (for example Hyprland/Omarchy or KDE SSD).
#[cfg(not(target_os = "macos"))]
pub(crate) const LINUX_SERVER_MENU_BAR_HEIGHT_PX: f32 = 28.0;

/// Integrated titlebar + menu bar height (px) when running under client-side
/// decorations (for example Ubuntu GNOME Wayland).
#[cfg(not(target_os = "macos"))]
pub(crate) const LINUX_CLIENT_TITLE_BAR_HEIGHT_PX: f32 = 32.0;

#[cfg(not(target_os = "macos"))]
const WINDOW_CONTROL_WIDTH_PX: f32 = 34.0;

/// Resolved visibility policy for Linux client-side window chrome.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxChromePolicy {
    pub client_decorated: bool,
    pub show_minimize: bool,
    pub show_maximize: bool,
    pub is_maximized: bool,
    pub show_close: bool,
    pub show_window_menu: bool,
}

/// Computes which client-side window controls to render on Linux from the
/// compositor's active decoration mode and advertised `xdg_toplevel` capabilities.
///
/// Under `Decorations::Server` (such as Hyprland/Omarchy, KDE, or X11 with WM
/// titlebars) all controls stay hidden so we never stack duplicate buttons.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn linux_chrome_policy(
    decorations: Decorations,
    controls: WindowControls,
    is_maximized: bool,
) -> LinuxChromePolicy {
    let client_decorated = matches!(decorations, Decorations::Client { .. });
    LinuxChromePolicy {
        client_decorated,
        show_minimize: client_decorated && controls.minimize,
        show_maximize: client_decorated && controls.maximize,
        is_maximized,
        show_close: client_decorated,
        show_window_menu: client_decorated && controls.window_menu,
    }
}

/// Formats the window title consistently across OS titlebars and Linux CSD chrome.
pub(crate) fn format_window_title(filename: Option<&str>, dirty: bool) -> String {
    match filename {
        Some(name) if !name.is_empty() => {
            format!("{name}{} · Quarry", if dirty { " *" } else { "" })
        }
        _ => "Quarry".to_owned(),
    }
}

#[cfg(not(target_os = "macos"))]
struct TitleBarDragState {
    should_move: bool,
}

#[cfg(not(target_os = "macos"))]
impl Render for TitleBarDragState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy)]
enum WindowControlKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[cfg(not(target_os = "macos"))]
impl WindowControlKind {
    fn id(self) -> &'static str {
        match self {
            Self::Minimize => "window-control-minimize",
            // Keep a stable ID across Maximize/Restore so keyboard focus persists after toggling.
            Self::Maximize | Self::Restore => "window-control-maximize",
            Self::Close => "window-control-close",
        }
    }

    fn aria_label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimize window",
            Self::Maximize => "Maximize window",
            Self::Restore => "Restore window",
            Self::Close => "Close window",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Minimize => IconName::WindowMinimize,
            Self::Maximize => IconName::WindowMaximize,
            Self::Restore => IconName::WindowRestore,
            Self::Close => IconName::WindowClose,
        }
    }

    fn is_close(self) -> bool {
        matches!(self, Self::Close)
    }
}

#[cfg(not(target_os = "macos"))]
fn render_window_control_button(
    kind: WindowControlKind,
    on_close_window: Option<CloseWindowCallback>,
    cx: &App,
) -> AnyElement {
    let (hover_bg, active_bg) = if kind.is_close() {
        (
            cx.theme().danger.opacity(0.22),
            cx.theme().danger.opacity(0.34),
        )
    } else {
        (cx.theme().secondary_hover, cx.theme().secondary_active)
    };

    let variant = ButtonCustomVariant::new(cx)
        .color(transparent_black())
        .foreground(cx.theme().foreground)
        .hover(hover_bg)
        .active(active_bg);

    Button::new(kind.id())
        .custom(variant)
        .small()
        .compact()
        .rounded(ButtonRounded::None)
        .icon(Icon::new(kind.icon()).small())
        .accessibility_label(kind.aria_label())
        .tooltip(kind.aria_label())
        .w(px(WINDOW_CONTROL_WIDTH_PX))
        .h_full()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            match kind {
                WindowControlKind::Minimize => window.minimize_window(),
                WindowControlKind::Maximize | WindowControlKind::Restore => window.zoom_window(),
                WindowControlKind::Close => {
                    if let Some(ref on_close) = on_close_window {
                        on_close(window, cx);
                    } else {
                        window.remove_window();
                    }
                }
            }
        })
        .into_any_element()
}

/// Renders the Linux top bar containing the application menu bar and, when the
/// compositor uses client-side decorations (e.g., GNOME Wayland), integrated
/// window dragging, double-click maximize/restore, right-click window menu,
/// document title, and accessible minimize/maximize/close controls.
#[cfg(not(target_os = "macos"))]
pub(crate) fn render_linux_top_bar(
    menu_bar: Entity<AppMenuBar>,
    title: String,
    chrome_bg_hex: u32,
    on_close_window: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let policy = linux_chrome_policy(
        window.window_decorations(),
        window.window_controls(),
        window.is_maximized(),
    );
    render_linux_top_bar_with_policy(
        policy,
        menu_bar,
        title,
        chrome_bg_hex,
        on_close_window,
        window,
        cx,
    )
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn render_linux_top_bar_with_policy(
    policy: LinuxChromePolicy,
    menu_bar: Entity<AppMenuBar>,
    title: String,
    chrome_bg_hex: u32,
    on_close_window: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if !policy.client_decorated {
        return div()
            .id("linux-menu-bar")
            .h(px(LINUX_SERVER_MENU_BAR_HEIGHT_PX))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(rgb(chrome_bg_hex))
            .child(menu_bar)
            .into_any_element();
    }

    let drag_state = window.use_state(cx, |_, _| TitleBarDragState { should_move: false });
    let radii = window_corner_radii(window, cx);
    let on_close: CloseWindowCallback = Rc::new(on_close_window);

    let mut controls = div()
        .id("window-controls")
        .flex()
        .items_center()
        .flex_shrink_0()
        .h_full()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            // Prevent window-move drag from starting when pressing a window control button.
            window.prevent_default();
            cx.stop_propagation();
        });
    if policy.show_minimize {
        controls = controls.child(render_window_control_button(
            WindowControlKind::Minimize,
            None,
            cx,
        ));
    }
    if policy.show_maximize {
        let kind = if policy.is_maximized {
            WindowControlKind::Restore
        } else {
            WindowControlKind::Maximize
        };
        controls = controls.child(render_window_control_button(kind, None, cx));
    }
    if policy.show_close {
        controls = controls.child(render_window_control_button(
            WindowControlKind::Close,
            Some(on_close),
            cx,
        ));
    }

    div()
        .id("linux-title-bar")
        .h(px(LINUX_CLIENT_TITLE_BAR_HEIGHT_PX))
        .flex_shrink_0()
        .flex()
        .items_center()
        .overflow_hidden()
        .rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .border_b_1()
        .border_color(cx.theme().border)
        .bg(rgb(chrome_bg_hex))
        .when(policy.show_maximize, |el| {
            el.on_double_click(|_, window, _| {
                if !window.default_prevented() {
                    window.zoom_window();
                }
            })
        })
        .on_mouse_down_out(window.listener_for(&drag_state, |state, _, _, _| {
            state.should_move = false;
        }))
        .on_mouse_down(
            MouseButton::Left,
            window.listener_for(&drag_state, |state, _, window, _| {
                state.should_move = !window.default_prevented();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            window.listener_for(&drag_state, |state, _, _, _| {
                state.should_move = false;
            }),
        )
        .on_mouse_move(window.listener_for(
            &drag_state,
            |state, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    state.should_move = false;
                    return;
                }
                if state.should_move {
                    state.should_move = false;
                    cx.stop_active_drag(window);
                    window.start_window_move();
                }
            },
        ))
        .child(
            div()
                .id("linux-title-bar-drag")
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .pl_1()
                .window_control_area(WindowControlArea::Drag)
                .when(policy.show_window_menu, |el| {
                    el.on_mouse_down(MouseButton::Right, |ev, window, _| {
                        window.show_window_menu(ev.position);
                    })
                })
                .child(div().flex_1().min_w_0().h_full().child(menu_bar))
                .child(
                    div()
                        .id("linux-window-title")
                        .max_w(px(300.))
                        .px_3()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(title),
                ),
        )
        .child(controls)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Tiling;

    #[test]
    fn server_decorations_hide_all_client_window_controls() {
        let policy = linux_chrome_policy(
            Decorations::Server,
            WindowControls {
                maximize: true,
                minimize: true,
                fullscreen: true,
                window_menu: true,
            },
            false,
        );
        assert!(!policy.client_decorated);
        assert!(!policy.show_minimize);
        assert!(!policy.show_maximize);
        assert!(!policy.show_close);
        assert!(!policy.show_window_menu);
    }

    #[test]
    fn client_decorations_honor_compositor_capabilities_and_always_offer_close() {
        let gnome_floating = linux_chrome_policy(
            Decorations::Client {
                tiling: Tiling::default(),
            },
            WindowControls {
                maximize: true,
                minimize: true,
                fullscreen: true,
                window_menu: true,
            },
            false,
        );
        assert!(gnome_floating.client_decorated);
        assert!(gnome_floating.show_minimize);
        assert!(gnome_floating.show_maximize);
        assert!(!gnome_floating.is_maximized);
        assert!(gnome_floating.show_close);
        assert!(gnome_floating.show_window_menu);

        let gnome_maximized = linux_chrome_policy(
            Decorations::Client {
                tiling: Tiling::tiled(),
            },
            WindowControls {
                maximize: true,
                minimize: true,
                fullscreen: true,
                window_menu: true,
            },
            true,
        );
        assert!(gnome_maximized.client_decorated);
        assert!(gnome_maximized.show_maximize);
        assert!(gnome_maximized.is_maximized);
        assert!(gnome_maximized.show_close);

        let minimal_tiling_csd = linux_chrome_policy(
            Decorations::Client {
                tiling: Tiling::tiled(),
            },
            WindowControls {
                maximize: false,
                minimize: false,
                fullscreen: false,
                window_menu: false,
            },
            false,
        );
        assert!(minimal_tiling_csd.client_decorated);
        assert!(!minimal_tiling_csd.show_minimize);
        assert!(!minimal_tiling_csd.show_maximize);
        assert!(!minimal_tiling_csd.show_window_menu);
        assert!(minimal_tiling_csd.show_close);
    }

    #[test]
    fn format_window_title_handles_empty_clean_and_dirty_states() {
        assert_eq!(format_window_title(None, false), "Quarry");
        assert_eq!(format_window_title(Some(""), true), "Quarry");
        assert_eq!(
            format_window_title(Some("sales.csv"), false),
            "sales.csv · Quarry"
        );
        assert_eq!(
            format_window_title(Some("sales.csv"), true),
            "sales.csv * · Quarry"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui_kit::test]
    fn client_close_button_invokes_close_callback_instead_of_bypassing_confirmation(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{Modifiers, point, size};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CsdHarness {
            menu_bar: Entity<AppMenuBar>,
            policy: LinuxChromePolicy,
            close_calls: Arc<AtomicUsize>,
        }

        impl Render for CsdHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let close_calls = Arc::clone(&self.close_calls);
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(render_linux_top_bar_with_policy(
                        self.policy,
                        self.menu_bar.clone(),
                        "ubuntu.csv * · Quarry".to_owned(),
                        0x202020,
                        move |_, _| {
                            close_calls.fetch_add(1, Ordering::SeqCst);
                        },
                        window,
                        cx,
                    ))
            }
        }

        cx.update(gpui_kit::init);
        let close_calls = Arc::new(AtomicUsize::new(0));
        let policy = linux_chrome_policy(
            Decorations::Client {
                tiling: Tiling::default(),
            },
            WindowControls {
                maximize: true,
                minimize: true,
                fullscreen: true,
                window_menu: true,
            },
            false,
        );
        let calls_for_view = Arc::clone(&close_calls);
        let (_view, vcx) = cx.add_window_view(move |_window, cx| CsdHarness {
            menu_bar: AppMenuBar::new(cx),
            policy,
            close_calls: calls_for_view,
        });
        vcx.simulate_resize(size(px(900.), px(600.)));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // Close button occupies the rightmost 34px of the 32px-tall top bar.
        let close_pos = point(px(900. - 17.), px(16.));
        vcx.simulate_mouse_move(close_pos, None, Modifiers::none());
        vcx.simulate_mouse_down(close_pos, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(close_pos, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();

        assert_eq!(close_calls.load(Ordering::SeqCst), 1);
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui_kit::test]
    fn client_close_button_is_keyboard_focusable_and_activates_on_enter(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        use gpui_kit::FocusHandle;
        use gpui_kit::component::Root;
        use gpui_kit::{KeyDownEvent, KeyUpEvent, Keystroke, VisualTestContext, size};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn press_key(vcx: &mut VisualTestContext, key: &'static str) {
            let keystroke = Keystroke::parse(key).expect("valid test keystroke");
            vcx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            vcx.simulate_event(KeyUpEvent { keystroke });
            vcx.run_until_parked();
            vcx.update(|window, cx| window.draw(cx).clear(cx));
        }

        struct CsdKeyboardHarness {
            focus_handle: FocusHandle,
            menu_bar: Entity<AppMenuBar>,
            policy: LinuxChromePolicy,
            close_calls: Arc<AtomicUsize>,
        }

        impl Render for CsdKeyboardHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let close_calls = Arc::clone(&self.close_calls);
                div()
                    .id("csd-keyboard-harness")
                    .track_focus(&self.focus_handle)
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(render_linux_top_bar_with_policy(
                        self.policy,
                        self.menu_bar.clone(),
                        "ubuntu.csv * · Quarry".to_owned(),
                        0x202020,
                        move |_, _| {
                            close_calls.fetch_add(1, Ordering::SeqCst);
                        },
                        window,
                        cx,
                    ))
            }
        }

        cx.update(gpui_kit::init);
        let close_calls = Arc::new(AtomicUsize::new(0));
        // Only Close enabled so Tab lands deterministically on the Close window control button.
        let policy = linux_chrome_policy(
            Decorations::Client {
                tiling: Tiling::default(),
            },
            WindowControls {
                maximize: false,
                minimize: false,
                fullscreen: false,
                window_menu: false,
            },
            false,
        );
        let calls_for_view = Arc::clone(&close_calls);
        let mut harness_focus = None;
        let (_root, vcx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            harness_focus = Some(focus_handle.clone());
            let calls = Arc::clone(&calls_for_view);
            let harness = cx.new(|cx| CsdKeyboardHarness {
                focus_handle,
                menu_bar: AppMenuBar::new(cx),
                policy,
                close_calls: calls,
            });
            Root::new(harness, window, cx)
        });
        let harness_focus = harness_focus.expect("harness focus handle");
        vcx.simulate_resize(size(px(900.), px(600.)));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.activate_window();
            harness_focus.focus(window, cx);
            window.draw(cx).clear(cx);
        });

        press_key(vcx, "tab");
        vcx.update(|window, cx| {
            assert!(
                window.focused(cx).is_some() && !harness_focus.is_focused(window),
                "Tab should move focus to the CSD Close window control button"
            );
        });
        press_key(vcx, "enter");
        assert_eq!(close_calls.load(Ordering::SeqCst), 1);

        press_key(vcx, "space");
        assert_eq!(close_calls.load(Ordering::SeqCst), 2);
    }
}
