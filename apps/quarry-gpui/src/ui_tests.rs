use std::time::{Duration, Instant};

use gpui_kit::base::test_support::snapshots;
use gpui_kit::component::Root;
use gpui_kit::component::table::TableDelegate;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    App, AppContext, ClipboardItem, Entity, Focusable, InputEvent, KeyDownEvent, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
    TestAppContext, TouchPhase, Window, WindowHandle, point, px, size,
};
use quarry_core::{HeaderMode, OpenOptions};
use quarry_workbench::{ResidencyState, WorkbenchSchedulerConfig};

use super::QuarryWindow;
use super::menus::{bind_shortcuts, install_menus};
use super::workbench::{CloseReviewAction, MAX_EDIT_BYTES, WorkbenchController};

#[cfg(target_os = "macos")]
const PRIMARY_MOD: &str = "cmd";
#[cfg(not(target_os = "macos"))]
const PRIMARY_MOD: &str = "ctrl";

fn init_test_app(cx: &mut TestAppContext) -> Entity<WorkbenchController> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        let config = WorkbenchSchedulerConfig {
            index_cache_enabled: false,
            ..Default::default()
        };
        WorkbenchController::reset_for_test(cx, config)
    })
}

fn open_test_window(
    cx: &mut TestAppContext,
    controller: &Entity<WorkbenchController>,
) -> (WindowHandle<Root>, Entity<QuarryWindow>) {
    let window_id = cx.update(|cx| controller.update(cx, |c, _| c.allocate_window()));
    let mut view = None;
    let controller_clone = controller.clone();
    let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
        let quarry =
            cx.new(|cx| QuarryWindow::new(window_id, controller_clone.clone(), window, cx));
        view = Some(quarry.clone());
        Root::new(quarry, window, cx)
    });
    cx.update(|cx| {
        controller.update(cx, |c, _| c.register_window_handle(window_id, handle));
    });
    (handle, view.unwrap())
}

fn wait_for_ui(
    cx: &mut TestAppContext,
    handle: WindowHandle<Root>,
    controller: &Entity<WorkbenchController>,
    view: &Entity<QuarryWindow>,
    mut ready: impl FnMut(&QuarryWindow, &mut Window, &mut App) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let done = cx
            .update_window(handle.into(), |_, window, cx| {
                controller.update(cx, |c, cx| c.poll_background(cx));
                view.update(cx, |quarry, cx| quarry.sync_from_controller(window, cx));
                window.render_frame(cx);
                view.update(cx, |quarry, cx| ready(quarry, window, cx))
            })
            .unwrap();
        if done {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "GPUI window did not become ready"
        );
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[gpui_kit::test]
fn quit_shortcut_works_before_any_control_is_clicked(cx: &mut TestAppContext) {
    let controller = init_test_app(cx);
    let (handle, _) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.focused(cx).is_some(),
            "the window starts with an action focus path"
        );
        window.blur(cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle.into(), &format!("{PRIMARY_MOD}-q"));
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            controller.read(cx).scheduler().total_tabs() == 0,
            "Cmd+Q must finalize cleanly before clicking any control"
        );
    });
}

#[gpui_kit::test]
fn cell_editor_is_visible_applies_through_real_ui_and_undo_restores_source(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.csv");
    let mut headers = vec!["name".to_string(), "value".to_string()];
    headers.extend((2..40).map(|column| format!("field{column}")));
    let mut original = headers.join(",") + "\n";
    for row in 0..80 {
        let mut fields = vec![
            if row == 0 {
                "first".to_string()
            } else {
                format!("row{row}")
            },
            (row + 1).to_string(),
        ];
        fields.extend((2..40).map(|column| format!("{row}:{column}")));
        original.push_str(&(fields.join(",") + "\n"));
    }
    std::fs::write(&source, &original).unwrap();
    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |quarry, cx| {
            quarry.open_paths_direct(
                vec![source.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry.snapshot(cx).is_some_and(|i| i.index_done)
            && quarry.table.read(cx).delegate().cell_at(0, 1, cx) == Some((1, 0))
    });

    cx.update_window(handle.into(), |_, window, cx| {
        let column = window.find(("col-header", 1usize)).bounds();
        let row = window.find(("row", 0usize)).bounds();
        let position = point(column.center().x, row.center().y);
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        for click_count in 1..=2 {
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Default::default(),
                    click_count,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Default::default(),
                    click_count,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        }
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, window, _| {
        quarry.editing && window.try_find("apply-cell-edit").is_some()
    });
    cx.update_window(handle.into(), |_, window, cx| {
        let input = snapshots(window)
            .into_iter()
            .find(|element| element.label() == Some("Cell value"))
            .expect("the dialog must render its accessible cell editor");
        assert!(input.visible());
        assert_eq!(input.value(), Some("first"));
        window
            .within("dialog")
            .click(input.path().last().unwrap().clone(), cx);
        window.press(&format!("{PRIMARY_MOD}-a"), cx);
        cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(MAX_EDIT_BYTES + 1)));
        window.press(&format!("{PRIMARY_MOD}-v"), cx);
        window.click("apply-cell-edit", cx);
        assert!(
            window.find("cell-edit-error").visible(),
            "oversized edits need a visible explanation"
        );
        window
            .within("dialog")
            .click(input.path().last().unwrap().clone(), cx);
        window.press(&format!("{PRIMARY_MOD}-a"), cx);
        cx.write_to_clipboard(ClipboardItem::new_string("edited".to_string()));
        window.press(&format!("{PRIMARY_MOD}-v"), cx);
        window.click("apply-cell-edit", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, window, cx| {
        !quarry.editing
            && window.try_find("apply-cell-edit").is_none()
            && quarry
                .snapshot(cx)
                .is_some_and(|info| info.dirty && info.can_undo)
    });

    // Save As copy, verify disk contents and unchanged source, then Undo back to clean.
    let copy_path = directory.path().join("edited-copy.csv");
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                let win = view.read(cx).window_id;
                let doc_id = c.scheduler().active_document(win);
                c.start_save_active(win, doc_id, Some(copy_path.clone()), None, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry.snapshot(cx).is_some_and(|info| !info.saving)
    });
    assert!(
        std::fs::read_to_string(&copy_path)
            .unwrap()
            .contains("edited,1,")
    );
    assert_eq!(std::fs::read_to_string(&source).unwrap(), original);

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("undo", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry
            .snapshot(cx)
            .is_some_and(|info| !info.dirty && info.can_redo)
    });
}

#[gpui_kit::test]
fn apply_cell_edit_requires_a_loaded_source_field_in_a_data_row(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("ragged.csv");
    let mut records = String::from("Report\nname,value\nshort\nempty,\n");
    for _ in 0..5_000 {
        records.push_str("full,value\n");
    }
    std::fs::write(&source, records).unwrap();
    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |quarry, cx| {
            quarry.open_paths_direct(
                vec![source],
                OpenOptions {
                    delimiter: Some(b','),
                    header_mode: HeaderMode::FirstRow,
                    header_offset_rows: 1,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry.snapshot(cx).is_some_and(|info| info.index_done)
            && quarry.table.read(cx).delegate().cell_at(0, 1, cx) == Some((2, 0))
    });
    cx.update(|cx| {
        let window = view.read(cx).window_id;
        controller.update(cx, |controller, cx| {
            let id = controller.scheduler().active_document(window).unwrap();
            let doc = controller.active_document(window).unwrap();
            assert_eq!(doc.source_cell(2, 0), Some(b"short".as_slice()));
            assert_eq!(doc.source_cell(2, 1), None);
            assert_eq!(doc.source_cell(3, 1), Some(b"".as_slice()));
            assert_eq!(doc.source_cell(5_000, 0), None);
            let cached_row = doc.viewport_start + doc.visible_rows as u64;
            assert_eq!(doc.source_cell(cached_row, 0), Some(b"full".as_slice()));
            let revision = doc.edit_revision;
            for (row, column, reason) in [
                (2, 1, "missing field in a ragged row"),
                (0, 0, "preamble row"),
                (1, 0, "header row"),
                (5_000, 0, "row outside the loaded buffer"),
            ] {
                assert_eq!(
                    controller
                        .apply_cell_edit(window, id, row, column, "edited".into(), cx)
                        .unwrap_err(),
                    "This row has no cell in this file column.",
                    "{reason}"
                );
            }
            let doc = controller.active_document(window).unwrap();
            assert_eq!(doc.edit_revision, revision);
            assert!(!doc.is_dirty() && !doc.can_undo());
            controller
                .apply_cell_edit(window, id, 3, 1, "filled".into(), cx)
                .unwrap();
            controller
                .apply_cell_edit(window, id, 3, 1, String::new(), cx)
                .unwrap();
            assert!(!controller.active_document(window).unwrap().is_dirty());
            controller
                .apply_cell_edit(window, id, cached_row, 0, "cached edit".into(), cx)
                .unwrap();
            assert_eq!(
                controller
                    .active_document(window)
                    .unwrap()
                    .effective_cell(cached_row, 0),
                Some(b"cached edit".as_slice())
            );
        });
    });
}

#[gpui_kit::test]
fn horizontal_scroll_supports_pixels_lines_and_shift_wheel(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("wide.csv");
    let headers: Vec<String> = (0..40).map(|col| format!("col_{col}")).collect();
    let mut csv = headers.join(",") + "\n";
    for row in 0..20 {
        let fields: Vec<String> = (0..40).map(|col| format!("r{row}_c{col}")).collect();
        csv.push_str(&(fields.join(",") + "\n"));
    }
    std::fs::write(&source, csv).unwrap();
    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |quarry, cx| {
            quarry.open_paths_direct(
                vec![source.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry.snapshot(cx).is_some_and(|i| i.index_done)
            && quarry.table.read(cx).delegate().cell_at(0, 1, cx) == Some((1, 0))
    });

    cx.update_window(handle.into(), |_, window, cx| {
        assert!(window.try_find(("col-header", 16usize)).is_none());
        window.scroll("table", ScrollDelta::Pixels(point(px(-1400.), px(0.))), cx);
        let after_pixels = f32::from(
            view.read(cx)
                .table
                .read(cx)
                .horizontal_scroll_handle
                .offset()
                .x,
        );
        assert!(after_pixels < -500.0);

        window.scroll("table", ScrollDelta::Lines(point(-6.0, 0.0)), cx);
        let after_lines = f32::from(
            view.read(cx)
                .table
                .read(cx)
                .horizontal_scroll_handle
                .offset()
                .x,
        );
        assert!(after_lines < after_pixels);

        let table_center = window.find("table").bounds().center();
        window.dispatch_event(
            ScrollEvent {
                position: table_center,
                delta: ScrollDelta::Lines(point(0.0, -8.0)),
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
                touch_phase: TouchPhase::Moved,
                ..ScrollEvent::default()
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        let after_shift = f32::from(
            view.read(cx)
                .table
                .read(cx)
                .horizontal_scroll_handle
                .offset()
                .x,
        );
        assert!(after_shift < after_lines);
    })
    .unwrap();
}

#[gpui_kit::test]
fn nested_select_switches_directly_to_another_toolbar_panel_in_one_click_with_focus(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("panels.csv");
    std::fs::write(&source, "city,count\nReno,10\nAustin,20\n").unwrap();
    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |quarry, cx| {
            quarry.open_paths_direct(
                vec![source.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry.snapshot(cx).is_some_and(|i| i.index_done)
            && quarry.table.read(cx).delegate().cell_at(0, 1, cx) == Some((1, 0))
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("format-popover", 0usize), cx);
        assert!(window.find("format-delimiter").visible());
        window.click("format-delimiter", cx);
        window.render_frame(cx);

        window.click(("columns-popover", 0usize), cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find("auto-fit-columns")
                .is_some_and(|el| el.visible()),
            "switching from an open nested Select to Columns must take only one click"
        );
        assert!(window.try_find("format-delimiter").is_none());
        assert!(window.focused(cx).is_some());

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("auto-fit-columns").is_none());
        assert!(window.focused(cx).is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn accessibility_exposes_grid_cell_labels_and_restores_focus_after_editor(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("a11y.csv");
    std::fs::write(
        &source,
        "city,population,notes\nReno,264165,\nAustin,961855,TX\n",
    )
    .unwrap();
    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |quarry, cx| {
            quarry.open_paths_direct(
                vec![source.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry.snapshot(cx).is_some_and(|i| i.index_done)
            && quarry.table.read(cx).delegate().cell_at(0, 1, cx) == Some((1, 0))
    });

    cx.update_window(handle.into(), |_, window, cx| {
        let table = view.read(cx).table.read(cx);
        assert_eq!(
            table.delegate().cell_label(0, 0, cx).as_deref(),
            Some("Row 1")
        );
        assert_eq!(
            table.delegate().cell_label(0, 1, cx).as_deref(),
            Some("city: Reno")
        );
        assert_eq!(
            table.delegate().cell_label(0, 3, cx).as_deref(),
            Some("notes: empty")
        );
        assert_eq!(table.delegate().cell_label(500, 1, cx), None);
        assert!(
            snapshots(window)
                .iter()
                .any(|el| el.label() == Some("a11y.csv data grid")),
            "data grid must expose an accessible label naming the active file"
        );
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |quarry, cx| quarry.edit_cell(0, 1, window, cx));
        window.render_frame(cx);
        assert!(window.find("cancel-cell-edit").visible());
        window.click("cancel-cell-edit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let table_focus = view.read(cx).table.focus_handle(cx);
        assert!(
            table_focus.contains_focused(window, cx),
            "closing the cell editor must restore keyboard focus to the data grid"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_window_move_tab_alias_routing_and_cross_window_quit_review(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let file_a = directory.path().join("alpha.csv");
    let file_b = directory.path().join("beta.csv");
    let alias_a = directory.path().join("alpha-hardlink.csv");
    std::fs::write(&file_a, "name,val\nA,1\n").unwrap();
    std::fs::write(&file_b, "name,val\nB,2\n").unwrap();
    std::fs::hard_link(&file_a, &alias_a).unwrap();

    let controller = init_test_app(cx);
    let (h1, v1) = open_test_window(cx, &controller);
    let (h2, v2) = open_test_window(cx, &controller);
    let w1 = cx.update(|cx| v1.read(cx).window_id);
    let w2 = cx.update(|cx| v2.read(cx).window_id);

    // Open both files in Window 1 lazily, then move `beta.csv` to Window 2.
    cx.update_window(h1.into(), |_, window, cx| {
        v1.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![file_a.clone(), file_b.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, h1, &controller, &v1, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.index_done && i.filename == "alpha.csv")
    });

    let tab_b = cx.update(|cx| controller.read(cx).scheduler().tabs_in_window(w1)[1]);
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.move_tab_to_window(tab_b, w2, cx))
            .unwrap();
    });
    wait_for_ui(cx, h2, &controller, &v2, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.index_done && i.filename == "beta.csv")
    });

    // Opening hard-link alias of alpha.csv in Window 2 must route back to Window 1's owner.
    let (owner_win, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(w2, vec![alias_a.clone()], OpenOptions::default(), None, cx)
            })
            .unwrap()
    });
    assert_eq!(
        owner_win, w1,
        "hard-link alias must resolve to owning Window 1"
    );
    assert_eq!(
        cx.update(|cx| controller.read(cx).scheduler().total_tabs()),
        2
    );

    // Dirty both documents across the two windows, request Quit, then Keep Editing (Cancel):
    // both dirty documents must stay open and intact.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                let doc1 = c.scheduler().active_document(w1).unwrap();
                let doc2 = c.scheduler().active_document(w2).unwrap();
                // Mismatched doc IDs must be rejected without modifying the active document.
                assert!(
                    c.apply_cell_edit(w1, doc2, 1, 0, "wrong".into(), cx)
                        .is_err()
                );
                assert!(
                    c.rename_header_active(w1, doc2, 0, "wrong".into(), cx)
                        .is_err()
                );
                assert!(c.start_save_active(w1, Some(doc2), None, None, cx).is_err());
                c.apply_cell_edit(w1, doc1, 1, 0, "A-mod".into(), cx)
            })
            .unwrap();
        controller
            .update(cx, |c, cx| {
                let doc2 = c.scheduler().active_document(w2).unwrap();
                c.apply_cell_edit(w2, doc2, 1, 0, "B-mod".into(), cx)
            })
            .unwrap();
    });
    let review = cx.update(|cx| controller.update(cx, |c, cx| c.request_quit(cx)));
    let token = match review {
        CloseReviewAction::ConfirmTab {
            review_token,
            window_id,
            ..
        } => {
            assert_eq!(window_id, w1);
            review_token
        }
        other => panic!("expected ConfirmTab for w1, got {other:?}"),
    };
    // Overlapping close request from Window 2 must wait instead of overwriting Window 1's review.
    let overlap = cx.update(|cx| controller.update(cx, |c, cx| c.request_close_window(w2, cx)));
    assert!(matches!(overlap, CloseReviewAction::Wait { .. }));
    cx.update(|cx| controller.update(cx, |c, cx| c.cancel_close_review(Some(token), cx)));
    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.dirty_tabs().len(), 2);
        assert_eq!(sched.total_tabs(), 2);
    });

    // Quit must wait while another window has an active unapplied editor dialog open.
    cx.update(|cx| controller.update(cx, |c, cx| c.set_window_editing(w2, true, cx)));
    let blocked_quit = cx.update(|cx| controller.update(cx, |c, cx| c.request_quit(cx)));
    assert!(matches!(blocked_quit, CloseReviewAction::Wait { .. }));
    cx.update(|cx| controller.update(cx, |c, cx| c.set_window_editing(w2, false, cx)));

    // Close Window 2 after approving discard; Window 1's dirty document must survive cleanly.
    let w2_review = cx.update(|cx| controller.update(cx, |c, cx| c.request_close_window(w2, cx)));
    let w2_token = match w2_review {
        CloseReviewAction::ConfirmTab {
            review_token,
            window_id,
            ..
        } => {
            assert_eq!(window_id, w2);
            review_token
        }
        other => panic!("expected ConfirmTab for w2, got {other:?}"),
    };
    let done =
        cx.update(|cx| controller.update(cx, |c, cx| c.approve_discard_in_review(w2_token, cx)));
    assert_eq!(done, CloseReviewAction::Proceed);
    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.total_tabs(), 1);
        assert_eq!(sched.dirty_tabs().len(), 1);
        assert!(sched.active_document(w1).is_some());
    });
}

#[gpui_kit::test]
fn bulk_lazy_open_and_header_rename_copy_whitespace_work(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for idx in 0..15 {
        let p = directory.path().join(format!("bulk_{idx:02}.csv"));
        std::fs::write(&p, format!("city,note\nReno,hello  world_{idx}\n")).unwrap();
        paths.push(p);
    }

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                paths.clone(),
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.total_tabs(), 15);
        assert_eq!(sched.hydrated_count(), 1);
        assert_eq!(sched.stub_count(), 14);
        assert_eq!(
            sched.residency(sched.tabs_in_window(win_id)[14]),
            Some(ResidencyState::Stub)
        );
    });

    // Rename header, select cell, copy, toggle Show All Whitespace, and confirm clean state.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                let doc_id = c.scheduler().active_document(win_id).unwrap();
                c.rename_header_active(win_id, doc_id, 0, "town".into(), cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.headers.first().map(String::as_str) == Some("town") && i.dirty)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        let target = view.read(cx).table.read(cx).delegate().cell_at(0, 1, cx);
        controller.update(cx, |c, _| {
            c.set_active_selection(
                win_id,
                target.map(|(r, c)| quarry_workbench::GridSelection::Cell { row: r, column: c }),
            );
        });
        let copied = controller.read(cx).copy_active_selection(win_id).unwrap();
        assert_eq!(copied, "Reno");
        window.click("toggle-whitespace", cx);
        assert!(controller.read(cx).show_all_whitespace());
    })
    .unwrap();
}

#[gpui_kit::test]
fn in_place_save_reloads_and_multi_tab_close_review_advances_after_save(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let file_a = directory.path().join("first.csv");
    let file_b = directory.path().join("second.csv");
    std::fs::write(&file_a, "name,val\nA,1\n").unwrap();
    std::fs::write(&file_b, "name,val\nB,2\n").unwrap();

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // Track controller notifications to verify the finishing poll tick notifies observers.
    let notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notified_flag = notified.clone();
    let _observer = cx.update(|cx| {
        cx.observe(&controller, move |_, _| {
            notified_flag.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    });

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![file_a.clone(), file_b.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    let before_poll = notified.load(std::sync::atomic::Ordering::SeqCst);
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.index_done && i.filename == "first.csv")
    });
    assert!(
        notified.load(std::sync::atomic::Ordering::SeqCst) > before_poll,
        "controller must notify observers when indexing finishes cleanly"
    );

    // Dirty both tabs in the same window.
    let tab_a = cx.update(|cx| controller.read(cx).scheduler().tabs_in_window(win_id)[0]);
    let tab_b = cx.update(|cx| controller.read(cx).scheduler().tabs_in_window(win_id)[1]);
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.apply_cell_edit(win_id, tab_a, 1, 0, "A-saved".into(), cx)
            })
            .unwrap();
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, tab_b, cx))
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.index_done && i.filename == "second.csv")
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.apply_cell_edit(win_id, tab_b, 1, 0, "B-dirty".into(), cx)
            })
            .unwrap();
    });

    // Verify cancelling a window review after approving Discard on tab 1 revokes tab 1's approval.
    let first_review =
        cx.update(|cx| controller.update(cx, |c, cx| c.request_close_window(win_id, cx)));
    let first_token = match first_review {
        CloseReviewAction::ConfirmTab { review_token, .. } => review_token,
        other => panic!("expected ConfirmTab, got {other:?}"),
    };
    let second_review =
        cx.update(|cx| controller.update(cx, |c, cx| c.approve_discard_in_review(first_token, cx)));
    let second_token = match second_review {
        CloseReviewAction::ConfirmTab { review_token, .. } => review_token,
        other => panic!("expected ConfirmTab for second tab, got {other:?}"),
    };
    assert!(cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .tab(tab_a)
            .unwrap()
            .close_ready
    }));
    cx.update(|cx| controller.update(cx, |c, cx| c.cancel_close_review(Some(second_token), cx)));
    assert!(
        !cx.update(|cx| controller
            .read(cx)
            .scheduler()
            .tab(tab_a)
            .unwrap()
            .close_ready),
        "cancelling window review must revoke earlier discard approvals"
    );

    // Request closing the window: first dirty tab prompts Save / Discard / Keep Editing.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.close_window_requested(window, cx));
        window.render_frame(cx);
        assert!(window.find("close-save").visible());
        window.click("close-save", cx);
    })
    .unwrap();

    // Once the first tab finishes saving, the second dirty tab must become active AND its
    // close-review confirmation dialog must be presented automatically.
    wait_for_ui(cx, handle, &controller, &view, |q, window, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.filename == "second.csv" && i.dirty)
            && q.confirming
            && window.find("close-discard").visible()
    });
    assert!(
        std::fs::read_to_string(&file_a)
            .unwrap()
            .contains("A-saved")
    );

    // Keep Editing cancels cleanly; first tab is already clean & reloaded on disk.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("close-keep-editing", cx);
    })
    .unwrap();
    let tab_a = cx.update(|cx| controller.read(cx).scheduler().tabs_in_window(win_id)[0]);
    assert!(!cx.update(|cx| controller.read(cx).scheduler().tab_is_dirty(tab_a)));
}

#[gpui_kit::test]
fn find_replace_and_numeric_filter_export_work_through_gpui_ui(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("find_filter.csv");
    std::fs::write(
        &source,
        "item,price,tag\napple,10,fruit\nbanana,25,fruit\ncarrot,5,veg\napple pie,40,dessert\n",
    )
    .unwrap();

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![source.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    // Open Find bar via toolbar button and verify Find & Replace controls appear.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-find", cx);
        window.render_frame(cx);
        assert!(window.find("find-next").visible());
        assert!(window.find("close-find-bar").visible());
        window.click("toggle-replace-row", cx);
        window.render_frame(cx);
        assert!(window.find("replace-all").visible());
    })
    .unwrap();

    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.find_next_active(
                    win_id,
                    b"apple".to_vec(),
                    quarry_core::CaseSensitivity::Insensitive,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.search_running && i.search_status.is_some())
            && q.table.read(cx).selected_cell() == Some((0, 1))
    });

    // Replace Current on first "apple" -> "pear", then Replace All "fruit" -> "produce".
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.replace_current_active(
                    win_id,
                    b"apple".to_vec(),
                    b"pear".to_vec(),
                    quarry_core::CaseSensitivity::Insensitive,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| !i.search_running && i.dirty)
    });
    let doc_id = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(win_id)
            .unwrap()
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.replace_all_active(
                    win_id,
                    doc_id,
                    b"fruit".to_vec(),
                    b"produce".to_vec(),
                    quarry_core::CaseSensitivity::Sensitive,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done)
            && controller
                .read(cx)
                .active_document(win_id)
                .and_then(|d| d.effective_cell(1, 2))
                == Some(b"produce".as_slice())
    });

    // Close Find bar, apply numeric Between filter [10..30], export filtered rows, then clear.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("close-find-bar", cx);
    })
    .unwrap();
    let query = quarry_core::FilterQuery {
        predicates: vec![quarry_core::FilterPredicate {
            column: 1,
            operator: quarry_core::FilterOperator::Between,
            value: b"10".to_vec(),
            upper_bound: Some(b"30".to_vec()),
        }],
        case_sensitivity: quarry_core::CaseSensitivity::Insensitive,
    };
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.start_filter_active(win_id, query, cx))
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.filter_active && i.filter_done && i.can_export_filtered)
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).snapshot(cx).unwrap().available_rows),
        2
    );

    let export_path = directory.path().join("between-export.csv");
    let current_doc = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(win_id)
            .unwrap()
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_filtered_export_active(win_id, current_doc, export_path.clone(), cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| !i.export_running)
    });
    let exported = std::fs::read_to_string(&export_path).unwrap();
    assert!(exported.contains("pear,10,produce"));
    assert!(exported.contains("banana,25,produce"));
    assert!(!exported.contains("carrot"));
    assert!(!exported.contains("apple pie"));
}

#[gpui_kit::test]
fn sort_duplicates_cleanup_and_structural_ops_work_through_gpui_ui(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("structured.csv");
    std::fs::write(
        &source,
        "code,score,label\n  z-1  ,30,hi\na-2,10,dup\na-2,10,dup\nb-3,20,mid\n",
    )
    .unwrap();

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![source.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    // 1. Clean Selected Columns (Trim col 0) via dialog UI.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-cleanup", cx);
        window.render_frame(cx);
        assert!(window.find("apply-cleanup").visible());
        window.click("apply-cleanup", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done)
            && controller
                .read(cx)
                .active_document(win_id)
                .and_then(|d| d.effective_cell(1, 0))
                == Some(b"z-1".as_slice())
    });

    // 2. Find & Remove Duplicates via dialog UI + Duplicate Preview confirmation banner.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-duplicates", cx);
        window.render_frame(cx);
        assert!(window.find("apply-duplicates").visible());
        window.click("apply-duplicates", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, window, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.duplicate_preview.is_some())
            && window.find("confirm-remove-duplicates").visible()
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("confirm-remove-duplicates", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.duplicate_preview.is_none() && i.total_rows == 3 && i.index_done)
    });

    // 3. Sort Rows via dialog UI (defaults to col 0 Text Ascending -> a-2, b-3, z-1).
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-sort", cx);
        window.render_frame(cx);
        assert!(window.find("apply-sort").visible());
        window.click("apply-sort", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done)
            && controller
                .read(cx)
                .active_document(win_id)
                .and_then(|d| d.effective_cell(1, 0))
                == Some(b"a-2".as_slice())
    });

    // 4. Split col 0 on "-" -> produces 4 columns ("a", "2", ...), then Combine cols 0+1 on "_".
    let doc_id = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(win_id)
            .unwrap()
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_split_column_active(win_id, doc_id, 0, b"-".to_vec(), cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done && i.headers.len() == 4)
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_combine_columns_active(win_id, doc_id, vec![0, 1], b"_".to_vec(), cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done && i.headers.len() == 3)
            && controller
                .read(cx)
                .active_document(win_id)
                .and_then(|d| d.effective_cell(1, 0))
                == Some(b"a_2".as_slice())
    });

    // 5. Insert 1 row at position 1, then select row 1 and delete it.
    let mut insert_dlg = quarry_workbench::StructuralDialog::insert_rows(0);
    insert_dlg.count = "1".into();
    insert_dlg.position = "1".into();
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_insert_rows_active(win_id, doc_id, &insert_dlg, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done && i.total_rows == 4)
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.select_row_active(win_id, 1, false, false, cx);
            c.start_delete_selected_rows_active(win_id, cx).unwrap();
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done && i.total_rows == 3)
    });

    // 6. Move col 2 to position 0, then delete col 0.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_move_columns_active(win_id, doc_id, vec![2], 0, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| {
            !i.structural_running
                && i.index_done
                && i.headers.first().map(String::as_str) == Some("label")
        })
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_delete_selected_columns_active(win_id, vec![0], cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done && i.headers.len() == 2)
    });
}

#[gpui_kit::test]
fn find_escape_header_column_default_and_cross_tab_reveal_isolation(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path_a = directory.path().join("tab-a.csv");
    let path_b = directory.path().join("tab-b.csv");
    std::fs::write(&path_a, "col_a,col_b\nfoo,1\nbar,2\n").unwrap();
    std::fs::write(&path_b, "x,y\n10,20\n30,40\n").unwrap();

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_a.clone(), path_b.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });
    let tabs = cx.update(|cx| controller.read(cx).tabs_for_window(win_id));
    assert_eq!(tabs.len(), 2);
    let doc_a = tabs[0].id;
    let doc_b = tabs[1].id;

    // 1. Escape closes the Find & Replace bar from both Find and Replace inputs and restores grid focus.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-find", cx);
        window.render_frame(cx);
        assert!(view.read(cx).find_bar.read(cx).is_open());
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!view.read(cx).find_bar.read(cx).is_open());
        assert!(
            view.read(cx)
                .table
                .focus_handle(cx)
                .contains_focused(window, cx)
        );

        view.update(cx, |q, cx| {
            q.find_bar.update(cx, |bar, cx| {
                bar.open_find(true, window, cx);
                bar.focus_replace_for_test(window, cx);
            });
        });
        window.render_frame(cx);
        assert!(view.read(cx).find_bar.read(cx).is_open());
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!view.read(cx).find_bar.read(cx).is_open());
        assert!(
            view.read(cx)
                .table
                .focus_handle(cx)
                .contains_focused(window, cx)
        );
    })
    .unwrap();

    // 2. Selecting a column header overrides an earlier selected cell for dialog defaults.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.table.update(cx, |t, cx| t.set_selected_cell(0, 1, cx));
        });
        controller.update(cx, |c, cx| {
            c.select_column_active(win_id, 1, false, false, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_selected_column(cx), 1);
    })
    .unwrap();

    // 3. A pending search reveal for Tab A must NOT move Tab B's selection, and applies once Tab A wakes.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, doc_b, cx))
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.document_id == doc_b && i.index_done)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.table.update(cx, |t, cx| t.set_selected_cell(0, 1, cx));
        });
        controller.update(cx, |c, cx| {
            c.queue_pending_reveal_cell_for_test(doc_a, (2, 1));
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
    })
    .unwrap();
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, doc_a, cx))
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.document_id == doc_a)
            && q.table.read(cx).selected_cell() == Some((1, 2))
    });
}

/// Minimal RFC 1952 gzip encoder using uncompressed DEFLATE stored blocks (BTYPE=00)
/// so UI tests can exercise real `.gz` streaming without adding `flate2` to `quarry-gpui`.
fn encode_stored_gzip(data: &[u8]) -> Vec<u8> {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^= 0xffff_ffff;

    let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];
    let mut offset = 0;
    loop {
        let remaining = data.len().saturating_sub(offset);
        let chunk_len = remaining.min(65_535);
        let is_final = offset + chunk_len >= data.len();
        out.push(u8::from(is_final));
        let len = chunk_len as u16;
        let nlen = !len;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&data[offset..offset + chunk_len]);
        offset += chunk_len;
        if is_final {
            break;
        }
    }
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

fn finish_workflow_in_grid(
    cx: &mut TestAppContext,
    handle: WindowHandle<Root>,
    view: &Entity<QuarryWindow>,
    button: &'static str,
    expected_path: &std::path::Path,
) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(button, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(
            window, cx
        ));
        let q = view.read(cx);
        assert_eq!(q.snapshot(cx).unwrap().path, expected_path);
        assert!(!q.editing, "{button} left the window in edit mode");
        assert!(
            q.table.focus_handle(cx).is_focused(window),
            "{button} left keyboard focus outside the grid"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle.into(), &format!("{PRIMARY_MOD}-k"));
    cx.run_until_parked();
    assert!(cx.update(|cx| view.read(cx).command_palette.read(cx).is_open()));
    cx.simulate_keystrokes(handle.into(), "escape");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn combine_and_four_mode_join_with_open_tab_lease_work_through_gpui_ui(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let part_a = dir.path().join("part_a.csv");
    let part_b = dir.path().join("part_b.csv");
    std::fs::write(&part_a, "id,k2,name\n1,a,Alice\n2,b,Bob\n").unwrap();
    std::fs::write(&part_b, "id,k2,name\n3,c,Cara\n").unwrap();

    let extra_path = dir.path().join("extra.csv");
    std::fs::write(&extra_path, "id,k2,score\n1,a,95\n1,b,80\n").unwrap();

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1. Combine Files dialog via welcome button -> check -> reject .gz -> write combined CSV.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("welcome-combine").visible());
        assert!(window.find("welcome-join").visible());
        window.click("welcome-combine", cx);
        window.render_frame(cx);
        assert!(window.find("combine-check").visible());
    })
    .unwrap();

    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.combine_add_paths(vec![part_a.clone(), part_b.clone()], cx);
            c.combine_start_check(cx);
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).combine();
        !wf.busy() && wf.plan.is_some()
    });

    // Reject .gz destination early.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.combine_prepare_destination(dir.path().join("bad.csv.gz"), cx);
        });
    });
    assert!(cx.update(|cx| controller.read(cx).combine().destination.is_none()));

    let combined_out = dir.path().join("combined.csv");
    let sub_dir = dir.path().join("sub");
    std::fs::create_dir_all(&sub_dir).unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.combine_prepare_destination(combined_out.clone(), cx);
        });
    });
    // Non-existent alias `/dir/sub/../combined.csv` must be detected as reserved before creation.
    assert!(cx.update(|cx| {
        controller
            .read(cx)
            .path_reserved(&sub_dir.join("../combined.csv"))
    }));
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).combine();
        !wf.busy() && wf.space.is_some()
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| c.combine_start_write(cx));
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).combine();
        !wf.busy() && wf.result.is_some()
    });
    assert_eq!(
        std::fs::read_to_string(&combined_out).unwrap(),
        "id,k2,name\n1,a,Alice\n2,b,Bob\n3,c,Cara\n"
    );

    // The Welcome screen has no table to focus until the result opens.
    assert!(cx.update(|cx| view.read(cx).snapshot(cx).is_none()));
    finish_workflow_in_grid(cx, handle, &view, "combine-open-result", &combined_out);

    // 2. Open part_a in a tab, open Join Files, bind open tab -> verify DocumentLease blocks close.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![part_a.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });
    let doc_id = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(win_id)
            .unwrap()
    });

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_join_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("join-preview").visible());
    })
    .unwrap();

    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.join_set_open_tab_side(0, doc_id, cx).unwrap();
            c.join_set_file_side(1, extra_path.clone(), cx).unwrap();
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        let wf = controller.read(cx).join();
        !wf.busy()
            && wf.headers[0].is_some()
            && wf.headers[1].is_some()
            && q.snapshot(cx).is_some_and(|i| i.join_reserved)
    });

    // Closing the leased tab must be rejected while Join holds its DocumentLease.
    let close_attempt = cx
        .update(|cx| controller.update(cx, |c, cx| c.request_close_tab(win_id, doc_id, false, cx)));
    assert!(matches!(close_attempt, CloseReviewAction::Wait { .. }));

    // Choose k2 from both menus. Opening either picker must preserve the current key.
    for (side, id) in ["join-key-main", "join-key-add"].into_iter().enumerate() {
        cx.update_window(handle.into(), |_, window, cx| {
            window.click((id, 0usize), cx);
            window.render_frame(cx);
            assert_eq!(
                controller.read(cx).join().keys[0][side],
                0,
                "opening the picker must not change the selected column"
            );
            window.press("down", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| controller.read(cx).join().keys[0][side]), 1);
    }
    // Adding a condition chooses the unused id columns and keeps k2 as the first pair.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("join-add-key", cx);
        window.render_frame(cx);
        assert_eq!(controller.read(cx).join().keys, [[1, 1], [0, 0]]);
    })
    .unwrap();

    for (mode, expected_rows) in [
        (quarry_core::JoinMode::Inner, 1u64),
        (quarry_core::JoinMode::Left, 2),
        (quarry_core::JoinMode::Right, 2),
        (quarry_core::JoinMode::Full, 3),
    ] {
        cx.update(|cx| {
            controller.update(cx, |c, cx| {
                c.join_set_mode(mode, cx);
                c.join_start_analysis(cx);
            });
        });
        wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
            let wf = controller.read(cx).join();
            !wf.busy() && wf.plan.is_some()
        });
        let rows = cx.update(|cx| {
            controller
                .read(cx)
                .join()
                .plan
                .as_ref()
                .unwrap()
                .analysis()
                .output_rows
        });
        assert_eq!(rows, expected_rows, "mode {mode:?}");
    }

    let joined_out = dir.path().join("joined.csv");
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.join_prepare_destination(joined_out.clone(), cx).unwrap();
            c.join_start_write(cx).unwrap();
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        let wf = controller.read(cx).join();
        !wf.busy() && wf.result.is_some() && q.snapshot(cx).is_some_and(|i| !i.join_reserved)
    });
    assert!(joined_out.exists());

    finish_workflow_in_grid(cx, handle, &view, "join-open-result", &joined_out);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_join_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("join-close").visible());
        window.click("join-close", cx);
        window.render_frame(cx);
    })
    .unwrap();
    let close_after = cx
        .update(|cx| controller.update(cx, |c, cx| c.request_close_tab(win_id, doc_id, false, cx)));
    assert_eq!(close_after, CloseReviewAction::Proceed);
}

#[gpui_kit::test]
fn gzip_streaming_lifecycle_preview_decompress_and_save_as_uncompressed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let gz_path = dir.path().join("sales.csv.gz");
    let payload = b"id,amount\n1,100\n2,200\n3,300\n";
    std::fs::write(&gz_path, encode_stored_gzip(payload)).unwrap();

    let scratch = tempfile::tempdir().unwrap();
    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                working_directory: scratch.path().to_path_buf(),
                custom_working_directory: true,
                index_cache_enabled: false,
                defer_gzip_decompression: true,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![gz_path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.find("gzip-start-decompress").visible());
        assert!(window.find("gzip-preview-only").visible());
        // Switch to Preview Only first.
        window.click("gzip-preview-only", cx);
        window.render_frame(cx);
        assert!(window.find("gzip-preview-reload").visible());
        // Reload from Disk must respect the shared two-writer cap.
        {
            let slots = controller
                .read(cx)
                .scheduler()
                .decompression_slots()
                .clone();
            let _s1 = slots.claim();
            let _s2 = slots.claim();
            let blocked = controller.update(cx, |c, cx| c.reload_active_tab(win_id, cx));
            assert!(
                blocked.is_err(),
                "reloading a compressed tab must fail while both write slots are occupied"
            );
        }
        // Reload from Disk triggers full decompression once slots are free.
        window.click("gzip-preview-reload", cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| {
            i.is_compressed && !i.compressed_pending && !i.compressed_preview && i.index_done
        })
    });

    // Compressed documents are read-only (Save disabled) but Save As is enabled,
    // and retained_storage_paths() includes the private decompressed copy.
    cx.update(|cx| {
        let q = view.read(cx);
        assert!(!q.command_enabled(quarry_workbench::CommandId::Save, cx));
        assert!(q.command_enabled(quarry_workbench::CommandId::SaveAs, cx));
        let retained = controller.read(cx).scheduler().retained_storage_paths();
        assert!(
            !retained.is_empty(),
            "completed gzip private copy must be counted in retained_storage_paths()"
        );
    });

    // Reject .gz Save As destination, then write uncompressed copy.
    let bad_save = cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.start_save_active(win_id, None, Some(dir.path().join("out.csv.gz")), None, cx)
        })
    });
    assert!(bad_save.is_err());

    let uncompressed_copy = dir.path().join("sales.csv");
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_save_active(win_id, None, Some(uncompressed_copy.clone()), None, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| !i.saving) && uncompressed_copy.exists()
    });
    assert_eq!(
        std::fs::read_to_string(&uncompressed_copy).unwrap(),
        "id,amount\n1,100\n2,200\n3,300\n"
    );
}

#[gpui_kit::test]
fn inspect_jump_releases_the_window(cx: &mut TestAppContext) {
    check_inspect_exit(cx, false);
}

#[gpui_kit::test]
fn inspect_open_recovery_releases_the_window(cx: &mut TestAppContext) {
    check_inspect_exit(cx, true);
}

fn check_inspect_exit(cx: &mut TestAppContext, recover: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("short.csv");
    let output = dir.path().join("recovered.csv");
    std::fs::write(&path, "name,id\nAlice,1\nbad\nBob,2\n").unwrap();
    let (controller, handle, view) = setup_window(cx, vec![path.clone()]);
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_inspect_dialog_now(window, cx));
        window.render_frame(cx);
        window.click("inspect-run", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        controller.read(cx).inspect().report.is_some()
    });
    if recover {
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("inspect-select-all", cx);
            controller.update(cx, |c, cx| {
                c.inspect_start_recovery(output.clone(), cx).unwrap();
            });
        })
        .unwrap();
        wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
            controller.read(cx).inspect().recovery_result.is_some()
        });
        finish_workflow_in_grid(cx, handle, &view, "inspect-open-recovered", &output);
    } else {
        finish_workflow_in_grid(cx, handle, &view, "inspect-jump", &path);
    }
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_inspect_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("inspect-run").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn inspect_does_not_offer_a_jump_to_a_tab_in_another_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("uneven.csv");
    std::fs::write(&path, "name,id\nAlice,1\nbad\nBob,2\n").unwrap();
    let (controller, handle, view) = setup_window(cx, vec![path]);
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    cx.update_window(handle.into(), |_, w, cx| {
        view.update(cx, |q, cx| q.open_inspect_dialog_now(w, cx));
        w.render_frame(cx);
        w.click("inspect-run", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        controller.read(cx).inspect().report.is_some()
    });
    cx.update_window(handle.into(), |_, w, cx| {
        assert!(w.find("inspect-jump").visible());
        w.click("inspect-close", cx);
    })
    .unwrap();
    let (second, other) = open_test_window(cx, &controller);
    cx.update_window(second.into(), |_, w, cx| {
        other.update(cx, |q, cx| q.open_inspect_dialog_now(w, cx));
        w.render_frame(cx);
        assert!(w.find("inspect-close").visible());
        assert!(
            !snapshots(w)
                .iter()
                .any(|e| e.label() == Some("Jump to Row"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn inspect_stopped_scan_shows_coverage_and_the_reason(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unclosed.csv");
    let warnings = 1_001;
    let last_shown = 999;
    std::fs::write(
        &path,
        format!("a,⟦b⟧\n{}1,\"bad\n2,3\n", "short\n".repeat(warnings)),
    )
    .unwrap();
    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_inspect_dialog_now(window, cx));
        controller.update(cx, |c, cx| {
            c.inspect_configure_path(path.clone(), cx);
            c.inspect_set_options(
                quarry_workbench::DelimiterMode::Comma,
                HeaderMode::FirstRow,
                None,
                cx,
            );
        });
        window.render_frame(cx);
        window.click("inspect-run", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        controller.read(cx).inspect().report.is_some()
    });
    cx.update_window(handle.into(), |_, window, cx| {
        let report = controller.read(cx).inspect().report.as_ref().unwrap();
        assert_eq!(report.status, quarry_core::InspectionStatus::Stopped);
        assert_eq!(report.total_findings, (warnings + 1) as u64);
        assert_eq!(report.findings.len(), last_shown + 1);
        let summary = window.find("inspect-summary");
        let text = summary.label().unwrap_or_default();
        assert!(
            summary.visible() && text.contains("Stopped") && text.contains("bytes"),
            "{text}"
        );
        assert!(text.contains("1,002 findings (1,000 shown)"), "{text}");
        assert_eq!(controller.read(cx).inspect().focused, last_shown);
        let list = window.find("inspect-findings-list").bounds();
        let active = window.find(("inspect-focus", last_shown)).bounds();
        assert!(
            list.contains(&active.center()),
            "selected finding {active:?} is outside the list {list:?}"
        );
        let detail = window.find("inspect-finding-detail");
        assert!(detail.visible());
        assert!(detail.label().unwrap().contains("closing quote"));
        assert!(
            detail.bounds().size.height > px(40.),
            "multiline finding was clipped"
        );
        assert_eq!(window.find("inspect-recover").disabled(), Some(true));
        assert_eq!(window.find("inspect-select-all").disabled(), Some(true));
        window.click(("inspect-focus", last_shown - 1), cx);
        window.render_frame(cx);
        window.render_frame(cx);
        // The marker must be visible, even with literal brackets in the input.
        // Every line in this fixture is short enough to occupy one display line.
        let preview = &controller.read(cx).inspect().preview.as_ref().unwrap().text;
        let marked = preview.lines().position(|s| s.contains("⟦s⟧hort")).unwrap();
        let viewport = window.find("inspect-source-preview").bounds();
        let content = window.find("inspect-preview-text").bounds();
        let height = content.size.height / preview.lines().count() as f32;
        let y = content.top() + height * marked as f32;
        assert!(
            y >= viewport.top() && y + height <= viewport.bottom(),
            "source marker at {y:?} is outside the preview {viewport:?}"
        );
        assert!(
            window
                .find("inspect-finding-detail")
                .label()
                .unwrap()
                .contains("Uneven row")
        );
        assert!(
            window
                .find("inspect-summary")
                .label()
                .unwrap()
                .contains("Stopped")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn inspect_cancelled_scan_keeps_findings_read_only(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("partial.csv");
    let (handle, view, controller) = json_grid_fixture(cx, &path, "a,b\n1,2\nshort\n3,4\n");
    cx.update_window(handle.into(), |_, w, cx| {
        view.update(cx, |q, cx| q.open_inspect_dialog_now(w, cx));
        w.render_frame(cx);
        w.click("inspect-run", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        controller.read(cx).inspect().report.is_some()
    });
    cx.update_window(handle.into(), |_, w, cx| {
        // Model a cancellation after the uneven record without racing the worker.
        assert!(w.find(("inspect-omit", 0usize)).visible());
        controller.update(cx, |c, cx| {
            let report = c.inspection_report_mut_for_test();
            report.status = quarry_core::InspectionStatus::Cancelled;
            report.bytes_scanned = 14;
            report.records = 3;
            cx.notify();
        });
        w.render_frame(cx);
        let summary = w.find("inspect-summary");
        let text = summary.label().unwrap();
        assert!(
            text.contains("Cancelled") && text.contains("14 of 18 bytes"),
            "{text}"
        );
        assert!(w.find(("inspect-focus", 0usize)).visible());
        assert!(w.try_find(("inspect-omit", 0usize)).is_none());
        assert_eq!(w.find("inspect-select-all").disabled(), Some(true));
        assert_eq!(w.find("inspect-recover").disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn inspect_recovery_temporary_storage_and_about_dialog_work_through_gpui_ui(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let uneven = dir.path().join("uneven.csv");
    std::fs::write(&uneven, "a,b\n1,2\n3,4,5\n6,7\n").unwrap();
    let pref_file = dir.path().join("prefs/storage-preferences");
    let custom_scratch = dir.path().join("custom-scratch");
    std::fs::create_dir_all(&custom_scratch).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test_with_prefs(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
            quarry_workbench::StoragePreferences::load_from(Some(pref_file.clone()), true),
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![uneven.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    // 1. Inspect File & Recovery dialog -> inspect -> select eligible -> jump & recover.
    let (second_handle, second_view) = open_test_window(cx, &controller);
    let second_win_id = cx.update(|cx| second_view.read(cx).window_id);

    // Multi-file open failure on an empty window must preserve the failed file path and options
    // so the user can launch Inspect File directly from the error banner.
    let missing_batch_file = dir.path().join("missing-first.csv");
    let batch_opts = OpenOptions {
        header_mode: HeaderMode::FirstRow,
        ..OpenOptions::default()
    };
    let batch_err = cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.open_paths(
                second_win_id,
                vec![missing_batch_file.clone(), uneven.clone()],
                batch_opts,
                Some(quarry_core::Encoding::Utf8),
                cx,
            )
            .unwrap_err()
        })
    });
    let failed = batch_err
        .inspection_target
        .as_ref()
        .expect("multi-file open failure should retain inspection_target");
    assert_eq!(failed.path, missing_batch_file);
    assert_eq!(failed.encoding, Some(quarry_core::Encoding::Utf8));
    assert_eq!(failed.options.header_mode, HeaderMode::FirstRow);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_inspect_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("inspect-run").visible());
        window.click("inspect-run", cx);
    })
    .unwrap();
    // Opening Inspect from a second window while Window 1 owns it must NOT steal/reconfigure it.
    cx.update_window(second_handle.into(), |_, window, cx| {
        second_view.update(cx, |q, cx| q.open_inspect_dialog_now(window, cx));
        assert!(!second_view.read(cx).editing);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).inspect();
        !wf.busy() && wf.report.as_ref().is_some_and(|r| !r.findings.is_empty())
    });

    let recovered = dir.path().join("recovered.csv");
    let sub_dir = dir.path().join("sub");
    std::fs::create_dir_all(&sub_dir).unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.inspect_select_all_eligible(cx);
            assert!(c.inspect_jump_to_finding(win_id, 0, cx));
            // Attempting recovery to an alias of the open source file must be blocked.
            let open_alias = sub_dir.join("..").join("uneven.csv");
            assert!(c.inspect_start_recovery(open_alias, cx).is_err());
            c.inspect_start_recovery(recovered.clone(), cx).unwrap();
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).inspect();
        !wf.busy() && wf.recovery_result.is_some()
    });
    assert_eq!(
        std::fs::read_to_string(&recovered).unwrap(),
        "a,b\n1,2\n6,7\n"
    );

    // Changing parsing options must invalidate the completed report so stale recovery cannot run.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.inspect_set_options(
                quarry_workbench::DelimiterMode::Tab,
                HeaderMode::FirstRow,
                None,
                cx,
            );
            assert!(c.inspect().report.is_none());
            assert!(c.inspect().selected.is_empty());
        });
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("inspect-close", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // 2. Temporary Storage & Index Cache dialog -> set custom folder (persisted) -> toggle cache.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.temporary_storage_action(&crate::menus::TemporaryStorage, window, cx)
        });
        window.render_frame(cx);
        assert!(window.find("storage-choose-folder").visible());
        assert!(window.find("storage-clear-cache").visible());
    })
    .unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.set_scratch_directory(custom_scratch.clone(), cx).unwrap();
            c.set_index_cache_enabled(false, cx).unwrap();
            assert!(!c.index_cache_enabled());
        });
    });
    let reloaded = quarry_workbench::StoragePreferences::load_from(Some(pref_file), true);
    assert_eq!(
        reloaded.scratch_directory.as_deref(),
        Some(custom_scratch.as_path())
    );
    assert_eq!(reloaded.index_cache_enabled, Some(false));
    assert!(!reloaded.index_cache_enabled());
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.reset_scratch_directory(cx).unwrap();
            assert!(!c.custom_working_directory());
        });
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("storage-close", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // 3. About Quarry dialog -> verify title and Copy Build Details.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.about_quarry_action(&crate::menus::AboutQuarry, window, cx)
        });
        window.render_frame(cx);
        assert!(window.find("about-copy-details").visible());
        window.click("about-copy-details", cx);
        window.click("about-close", cx);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn themes_dark_omarchy_persistence_and_tabular_figures_work_through_gpui_ui(
    cx: &mut gpui_kit::TestAppContext,
) {
    // 1. Verify OpenType `tnum` tabular figures are configured for grid cells.
    let features = crate::grid::tabular_font_features();
    assert_eq!(features.tag_value_list(), &[("tnum".to_owned(), 1)]);

    let home = tempfile::tempdir().unwrap();
    let pref_file = home.path().join("quarry-config/theme-preferences");
    let omarchy_dir = home.path().join(".local/state/omarchy/current/theme");
    std::fs::create_dir_all(&omarchy_dir).unwrap();
    std::fs::write(
        home.path().join(".local/state/omarchy/current/theme.name"),
        "tokyo-night\n",
    )
    .unwrap();
    std::fs::write(
        home.path()
            .join(".local/state/omarchy/current/theme.generation"),
        "gen-1\n",
    )
    .unwrap();
    std::fs::write(
        omarchy_dir.join("colors.toml"),
        r##"
mode = "dark"
accent = "#7aa2f7"
selection = "#292e42"
muted = "#414868"
background = "#1a1b26"
dark_background = "#13141c"
lighter_background = "#24283b"
foreground = "#a9b1d6"
dark_foreground = "#565f89"
bright_foreground = "#c0caf5"
red = "#f7768e"
yellow = "#e0af68"
green = "#9ece6a"
cyan = "#449dab"
"##,
    )
    .unwrap();

    let csv_dir = tempfile::tempdir().unwrap();
    let sample = csv_dir.path().join("numbers.csv");
    std::fs::write(
        &sample,
        "item,amount,pct\nalpha,1234.50,12.5%\nbeta,9.00,100%\n",
    )
    .unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test_with_theme(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
            quarry_workbench::ThemePreferences::load_from(Some(pref_file.clone()), true),
            Some(home.path().to_path_buf()),
        )
    });
    let (handle, view) = open_test_window(cx, &controller);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![sample.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    // 2. Switch to Dark mode via action and verify GPUI ThemeMode, persisted preference, and
    //    that an existing active file-operation notice is never overwritten by theme changes.
    let win_id = cx.update(|cx| view.read(cx).window_id);
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.set_window_message(
                win_id,
                Some(quarry_workbench::AppMessage::error(
                    "Save failed: disk full",
                )),
                cx,
            );
        });
    });
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.theme_dark_action(&crate::menus::ThemeDark, window, cx)
        });
        window.render_frame(cx);
        assert!(gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(controller.read(cx).active_palette(), quarry_workbench::DARK);
        assert_eq!(
            gpui_kit::component::Theme::global(cx).colors.danger,
            gpui_kit::rgb(quarry_workbench::DARK.error_text.to_rgb_hex()).into()
        );
        assert_eq!(
            controller
                .read(cx)
                .window_message(win_id)
                .map(|m| m.text.as_str()),
            Some("Save failed: disk full"),
            "theme switching must not overwrite file-operation notices"
        );
    })
    .unwrap();
    let persisted = quarry_workbench::ThemePreferences::load_from(Some(pref_file.clone()), true);
    assert_eq!(
        persisted.preference,
        quarry_workbench::ThemePreference::Dark
    );

    // 3. Switch to Light mode via action.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.theme_light_action(&crate::menus::ThemeLight, window, cx)
        });
        window.render_frame(cx);
        assert!(!gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(
            controller.read(cx).active_palette(),
            quarry_workbench::LIGHT
        );
    })
    .unwrap();

    // 4. Switch to Omarchy sync and verify live Tokyo Night palette + live generation reload.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.theme_omarchy_action(&crate::menus::ThemeOmarchy, window, cx)
        });
        window.render_frame(cx);
        assert!(gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(
            controller.read(cx).resolved_theme().source_label,
            "Omarchy (tokyo-night)"
        );
        assert_eq!(
            controller.read(cx).active_palette().canvas,
            quarry_workbench::Rgba::rgb(0x1a, 0x1b, 0x26)
        );
    })
    .unwrap();

    // Update Omarchy generation + light theme on disk and verify live reload detects it.
    std::fs::write(
        home.path().join(".local/state/omarchy/current/theme.name"),
        "rose-pine-dawn\n",
    )
    .unwrap();
    std::fs::write(
        home.path()
            .join(".local/state/omarchy/current/theme.generation"),
        "gen-2\n",
    )
    .unwrap();
    std::fs::write(
        omarchy_dir.join("colors.toml"),
        "mode = \"light\"\nbackground = \"#faf4ed\"\nforeground = \"#575279\"\naccent = \"#286983\"\n",
    )
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        let updated = controller
            .update(cx, |c, cx| c.reload_omarchy_theme_now(cx))
            .expect("omarchy generation change should trigger reload");
        crate::apply_resolved_theme(&updated, cx);
        window.render_frame(cx);
        assert!(!gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(updated.source_label, "Omarchy (rose-pine-dawn)");
        assert!(quarry_workbench::palette_meets_wcag_aa(&updated.palette));
    })
    .unwrap();

    // If a new generation is observed while colors.toml is temporarily missing, fallback occurs
    // without caching that generation, so the next poll recovers once colors.toml reappears.
    std::fs::remove_file(omarchy_dir.join("colors.toml")).unwrap();
    std::fs::write(
        home.path()
            .join(".local/state/omarchy/current/theme.generation"),
        "gen-3\n",
    )
    .unwrap();
    cx.update(|cx| {
        let fallback = controller
            .update(cx, |c, cx| c.reload_omarchy_theme_now(cx))
            .expect("missing colors.toml should transition to fallback");
        assert!(fallback.warning.is_some());
        assert!(controller.read(cx).theme_warning().is_some());
    });
    std::fs::write(
        omarchy_dir.join("colors.toml"),
        "mode = \"dark\"\nbackground = \"#1a1b26\"\nforeground = \"#c0caf5\"\naccent = \"#7aa2f7\"\n",
    )
    .unwrap();
    cx.update(|cx| {
        let recovered = controller
            .update(cx, |c, cx| c.reload_omarchy_theme_now(cx))
            .expect("subsequent reload should recover once colors.toml is ready");
        assert!(recovered.warning.is_none());
        assert!(
            controller.read(cx).theme_warning().is_none(),
            "Omarchy fallback warning must clear automatically when sync recovers"
        );
        assert_eq!(
            recovered.palette.canvas,
            quarry_workbench::Rgba::rgb(0x1a, 0x1b, 0x26)
        );
    });
}

#[gpui_kit::test]
fn two_hundred_tabs_across_four_windows_stay_bounded_and_preserve_dirty_work(
    cx: &mut gpui_kit::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::with_capacity(200);
    for idx in 0..200 {
        let p = dir.path().join(format!("table_{idx:03}.csv"));
        std::fs::write(
            &p,
            format!(
                "id,category,amount\n1,alpha,{}\n2,beta,{}\n",
                idx * 10,
                idx * 20
            ),
        )
        .unwrap();
        paths.push(p);
    }

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                max_hydrated_tabs: 4,
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });

    // Open 4 windows and distribute 50 files lazily into each window (200 total tabs).
    let mut windows = Vec::new();
    for win_idx in 0..4 {
        let (handle, view) = open_test_window(cx, &controller);
        let chunk = paths[win_idx * 50..(win_idx + 1) * 50].to_vec();
        cx.update_window(handle.into(), |_, window, cx| {
            view.update(cx, |q, cx| {
                q.open_paths_direct(chunk, OpenOptions::default(), None, window, cx);
            });
        })
        .unwrap();
        windows.push((handle, view));
    }

    for (handle, view) in &windows {
        wait_for_ui(cx, *handle, &controller, view, |q, _, cx| {
            q.snapshot(cx).is_some_and(|i| i.index_done)
        });
    }

    // Verify 200 total tabs, >= 1 hydrated tab in EVERY window simultaneously, and FD budget < 128.
    let window_ids: Vec<_> = windows
        .iter()
        .map(|(_, view)| cx.update(|cx| view.read(cx).window_id))
        .collect();
    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.total_tabs(), 200);
        assert!(sched.hydrated_count() >= 4);
        assert!(sched.hydrated_count() <= 8);
        for &wid in &window_ids {
            assert!(
                sched.tabs_in_window(wid).into_iter().any(|id| {
                    sched.residency(id) == Some(quarry_workbench::ResidencyState::Hydrated)
                }),
                "window {wid:?} must keep at least one hydrated tab"
            );
        }
        assert!(sched.fd_budget().snapshot().peak_reserved < 128);
        assert!(sched.fd_budget().snapshot().total_reserved < 128);
    });

    // Make one tab in Window 1 dirty, switch through 12 other tabs in Window 1 to trigger
    // dormancy eviction, then switch back and confirm the unsaved edit survived intact.
    let (w1_handle, w1_view) = windows[0].clone();
    let w1_id = cx.update(|cx| w1_view.read(cx).window_id);
    let w1_tabs = cx.update(|cx| controller.read(cx).scheduler().tabs_in_window(w1_id));
    assert_eq!(w1_tabs.len(), 50);
    let dirty_doc = w1_tabs[0];
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.apply_cell_edit(w1_id, dirty_doc, 1, 1, "EDITED_200".into(), cx)
                .unwrap();
        });
    });
    for &tab_id in &w1_tabs[1..12] {
        cx.update(|cx| {
            controller.update(cx, |c, cx| {
                c.activate_tab(w1_id, tab_id, cx).unwrap();
            });
        });
        wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
            q.snapshot(cx)
                .is_some_and(|i| i.document_id == tab_id && i.index_done)
        });
    }
    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(
            sched.residency(dirty_doc),
            Some(quarry_workbench::ResidencyState::DormantDirty),
            "dirty tab must have been evicted to DormantDirty before wake verification"
        );
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.activate_tab(w1_id, dirty_doc, cx).unwrap();
        });
    });
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.document_id == dirty_doc && i.dirty && i.index_done)
    });
    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.total_tabs(), 200);
        assert!(sched.fd_budget().snapshot().peak_reserved < 128);
        let tab = sched.tab(dirty_doc).unwrap();
        let doc = tab.document.as_ref().unwrap();
        assert!(doc.is_dirty());
        assert_eq!(
            doc.cell_edits.get(&(1, 1)).map(|v| v.as_slice()),
            Some(b"EDITED_200".as_slice())
        );
    });
}

#[test]
fn file_url_and_launch_arg_parsing_handles_finder_paths_and_rejects_remote_urls() {
    use std::ffi::OsString;
    use std::path::PathBuf;

    assert_eq!(
        crate::file_url_to_path("file:///Users/test/My%20Data%20%231.csv"),
        Some(PathBuf::from("/Users/test/My Data #1.csv"))
    );
    assert_eq!(
        crate::file_url_to_path("FILE://LOCALHOST/tmp/caf%C3%A9.csv?ignored=1#frag"),
        Some(PathBuf::from("/tmp/café.csv"))
    );
    assert_eq!(
        crate::file_url_to_path("https://example.com/data.csv"),
        None
    );
    assert_eq!(
        crate::file_url_to_path("file://evil.example/data.csv"),
        None
    );
    assert_eq!(crate::file_url_to_path("file://aééééé/data.csv"), None);
    assert_eq!(crate::file_url_to_path("ééééééé"), None);
    assert_eq!(crate::file_url_to_path("file:///tmp/bad%2"), None);
    assert_eq!(crate::file_url_to_path("file:///tmp/bad%ZZ.csv"), None);
    assert_eq!(crate::file_url_to_path("file:///tmp/null%00.csv"), None);

    let filtered = crate::filter_launch_paths([
        OsString::from("-psn_0_12345"),
        OsString::from("/tmp/first.csv"),
        OsString::from("/tmp/second.csv"),
    ]);
    assert_eq!(
        filtered,
        vec![
            PathBuf::from("/tmp/first.csv"),
            PathBuf::from("/tmp/second.csv"),
        ]
    );
}

#[test]
fn about_dialog_info_plist_parser_reads_quarry_metadata_and_rejects_foreign_bundles() {
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>io.github.danchamorro.quarry</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleVersion</key>
    <string>214</string>
    <key>QuarryArchitecture</key>
    <string>arm64</string>
    <key>QuarryGitRevision</key>
    <string>b3afd22baf1a89d23505e0b4cf6ab4b6f2611dfc</string>
    <key>QuarrySourceStatus</key>
    <string>clean</string>
</dict>
</plist>"#;
    let info = crate::workflows_ui::parse_info_plist(plist, "io.github.danchamorro.quarry")
        .expect("matching bundle id must parse");
    assert_eq!(info.version.as_deref(), Some("0.1.0"));
    assert_eq!(info.build.as_deref(), Some("214"));
    assert_eq!(info.architecture.as_deref(), Some("arm64"));
    assert_eq!(
        info.revision.as_deref(),
        Some("b3afd22baf1a89d23505e0b4cf6ab4b6f2611dfc")
    );
    assert_eq!(info.source_status.as_deref(), Some("clean"));
    let formatted = crate::workflows_ui::format_build_details(&info);
    assert!(formatted.contains("Quarry 0.1.0"));
    assert!(formatted.contains("Build: 214"));
    assert!(formatted.contains("Revision: b3afd22baf1a89d23505e0b4cf6ab4b6f2611dfc"));
    assert!(formatted.contains("Source status: clean"));
    assert!(!formatted.contains("GPUI preview"));

    let foreign = plist.replace("io.github.danchamorro.quarry", "com.example.other");
    assert!(
        crate::workflows_ui::parse_info_plist(&foreign, "io.github.danchamorro.quarry").is_none()
    );
}

#[gpui_kit::test]
fn two_dirty_docs_in_two_windows_close_original_edit_and_save_survivor(
    cx: &mut gpui_kit::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path_a = dir.path().join("alpha.csv");
    let path_b = dir.path().join("beta.csv");
    std::fs::write(&path_a, "id,val\n1,orig_a\n").unwrap();
    std::fs::write(&path_b, "id,val\n1,orig_b\n").unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });

    let (w1_handle, w1_view) = open_test_window(cx, &controller);
    let (w2_handle, w2_view) = open_test_window(cx, &controller);
    let w1_id = cx.update(|cx| w1_view.read(cx).window_id);
    let w2_id = cx.update(|cx| w2_view.read(cx).window_id);

    cx.update_window(w1_handle.into(), |_, window, cx| {
        w1_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_a.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.update_window(w2_handle.into(), |_, window, cx| {
        w2_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_b.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });
    wait_for_ui(cx, w2_handle, &controller, &w2_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    let doc_a = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(w1_id)
            .unwrap()
    });
    let doc_b = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(w2_id)
            .unwrap()
    });

    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.apply_cell_edit(w1_id, doc_a, 1, 1, "dirty_a".into(), cx)
                .unwrap();
            c.apply_cell_edit(w2_id, doc_b, 1, 1, "dirty_b_1".into(), cx)
                .unwrap();
        });
    });

    // Request closing Window 1 -> prompts for doc_a -> Discard closes Window 1 cleanly.
    let review = cx.update(|cx| controller.update(cx, |c, cx| c.request_close_window(w1_id, cx)));
    let review_token = match review {
        crate::workbench::CloseReviewAction::ConfirmTab {
            review_token,
            window_id,
            document_id,
            ..
        } => {
            assert_eq!(window_id, w1_id);
            assert_eq!(document_id, doc_a);
            review_token
        }
        other => panic!("expected ConfirmTab for dirty doc_a, got {other:?}"),
    };
    let next = cx
        .update(|cx| controller.update(cx, |c, cx| c.approve_discard_in_review(review_token, cx)));
    assert!(matches!(next, crate::workbench::CloseReviewAction::Proceed));
    // `sync_from_controller` reacts to `cx.notify()` and closes Window 1 cleanly.
    cx.update(|cx| {
        assert!(
            controller.read(cx).window_handle(w1_id).is_none(),
            "Window 1 handle must be unregistered once closed"
        );
        assert!(
            controller
                .read(cx)
                .scheduler()
                .tabs_in_window(w1_id)
                .is_empty()
        );
        assert_eq!(
            controller.read(cx).scheduler().tabs_in_window(w2_id),
            vec![doc_b]
        );
    });

    // Survivor Window 2 still owns dirty doc_b; make another edit and save it to disk.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.apply_cell_edit(w2_id, doc_b, 1, 1, "dirty_b_final".into(), cx)
                .unwrap();
            c.start_save_active(w2_id, Some(doc_b), None, None, cx)
                .unwrap();
        });
    });
    wait_for_ui(cx, w2_handle, &controller, &w2_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| !i.saving && !i.dirty)
    });

    assert_eq!(
        std::fs::read_to_string(&path_a).unwrap(),
        "id,val\n1,orig_a\n"
    );
    assert_eq!(
        std::fs::read_to_string(&path_b).unwrap(),
        "id,val\n1,dirty_b_final\n"
    );
}

#[gpui_kit::test]
fn quit_cancelled_at_second_dirty_prompt_preserves_survivor_work_and_undo_history(
    cx: &mut gpui_kit::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path_a = dir.path().join("first.csv");
    let path_b = dir.path().join("second.csv");
    std::fs::write(&path_a, "id,val\n1,a0\n").unwrap();
    std::fs::write(&path_b, "id,val\n1,b0\n").unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });

    let (w1_handle, w1_view) = open_test_window(cx, &controller);
    let (w2_handle, w2_view) = open_test_window(cx, &controller);
    let w1_id = cx.update(|cx| w1_view.read(cx).window_id);
    let w2_id = cx.update(|cx| w2_view.read(cx).window_id);

    cx.update_window(w1_handle.into(), |_, window, cx| {
        w1_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_a.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.update_window(w2_handle.into(), |_, window, cx| {
        w2_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_b.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });
    wait_for_ui(cx, w2_handle, &controller, &w2_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    let doc_a = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(w1_id)
            .unwrap()
    });
    let doc_b = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(w2_id)
            .unwrap()
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.apply_cell_edit(w1_id, doc_a, 1, 1, "a1".into(), cx)
                .unwrap();
            c.apply_cell_edit(w2_id, doc_b, 1, 1, "b1".into(), cx)
                .unwrap();
            c.apply_cell_edit(w2_id, doc_b, 1, 1, "b2".into(), cx)
                .unwrap();
        });
    });

    // Cmd+Q starts unified cross-window quit review -> prompts on first dirty doc.
    let first_prompt = cx.update(|cx| controller.update(cx, |c, cx| c.request_quit(cx)));
    let (token_1, doc_1) = match first_prompt {
        crate::workbench::CloseReviewAction::ConfirmTab {
            review_token,
            document_id,
            ..
        } => (review_token, document_id),
        other => panic!("expected first ConfirmTab during quit, got {other:?}"),
    };
    let expected_survivor = if doc_1 == doc_a { doc_b } else { doc_a };
    let survivor_window = if expected_survivor == doc_b {
        w2_id
    } else {
        w1_id
    };

    // Discard the first dirty doc -> review advances to the second dirty doc.
    let second_prompt =
        cx.update(|cx| controller.update(cx, |c, cx| c.approve_discard_in_review(token_1, cx)));
    let (token_2, doc_2) = match second_prompt {
        crate::workbench::CloseReviewAction::ConfirmTab {
            review_token,
            document_id,
            ..
        } => (review_token, document_id),
        other => panic!("expected second ConfirmTab during quit, got {other:?}"),
    };
    assert_eq!(doc_2, expected_survivor);

    // Cancel ("Keep Editing") at the second dirty prompt!
    cx.update(|cx| {
        controller.update(cx, |c, cx| c.cancel_close_review(Some(token_2), cx));
    });

    cx.update(|cx| {
        assert!(!controller.update(cx, |c, _| c.take_quit_complete().0));
        let sched = controller.read(cx).scheduler();
        let tab = sched
            .tab(expected_survivor)
            .expect("survivor tab must remain open");
        let doc = tab
            .document
            .as_ref()
            .expect("survivor doc must stay intact");
        assert!(doc.is_dirty());
        if expected_survivor == doc_b {
            assert_eq!(
                doc.cell_edits.get(&(1, 1)).map(|v| v.as_slice()),
                Some(b"b2".as_slice())
            );
        }
    });

    // Verify Undo & Redo history survived intact on doc_b (the second dirty doc).
    if expected_survivor == doc_b {
        cx.update(|cx| {
            // `redo = false` -> Undo restores edit 1 (`b1`).
            controller
                .update(cx, |c, cx| c.undo_redo_active(survivor_window, false, cx))
                .unwrap();
            let doc = controller
                .read(cx)
                .scheduler()
                .tab(doc_b)
                .unwrap()
                .document
                .as_ref()
                .unwrap();
            assert_eq!(
                doc.cell_edits.get(&(1, 1)).map(|v| v.as_slice()),
                Some(b"b1".as_slice())
            );
            // `redo = true` -> Redo restores edit 2 (`b2`).
            controller
                .update(cx, |c, cx| c.undo_redo_active(survivor_window, true, cx))
                .unwrap();
            let doc = controller
                .read(cx)
                .scheduler()
                .tab(doc_b)
                .unwrap()
                .document
                .as_ref()
                .unwrap();
            assert_eq!(
                doc.cell_edits.get(&(1, 1)).map(|v| v.as_slice()),
                Some(b"b2".as_slice())
            );
        });
    }
}

#[gpui_kit::test]
fn save_as_targets_originating_document_across_focus_change(cx: &mut gpui_kit::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path_a = dir.path().join("source_a.csv");
    let path_b = dir.path().join("source_b.csv");
    let path_c = dir.path().join("source_c.csv");
    let copy_a = dir.path().join("source_a-copy.csv");
    let copy_wrong = dir.path().join("source_a-wrong.csv");
    std::fs::write(&path_a, "id,val\n1,alpha\n").unwrap();
    std::fs::write(&path_b, "id,val\n1,beta\n").unwrap();
    std::fs::write(&path_c, "id,val\n1,gamma\n").unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });

    let (w1_handle, w1_view) = open_test_window(cx, &controller);
    let (w2_handle, w2_view) = open_test_window(cx, &controller);
    let w1_id = cx.update(|cx| w1_view.read(cx).window_id);
    let w2_id = cx.update(|cx| w2_view.read(cx).window_id);
    cx.update_window(w1_handle.into(), |_, window, cx| {
        w1_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_a.clone(), path_c.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.update_window(w2_handle.into(), |_, window, cx| {
        w2_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_b.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    let w1_tabs = cx.update(|cx| controller.read(cx).scheduler().tabs_in_window(w1_id));
    assert_eq!(w1_tabs.len(), 2);
    let (doc_a, doc_c) = (w1_tabs[0], w1_tabs[1]);

    cx.update(|cx| {
        controller.update(cx, |c, cx| c.activate_tab(w1_id, doc_a, cx).unwrap());
    });
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.document_id == doc_a && i.index_done)
    });
    wait_for_ui(cx, w2_handle, &controller, &w2_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.apply_cell_edit(w1_id, doc_a, 1, 1, "ALPHA_EDITED".into(), cx)
                .unwrap();
        });
    });

    // 1. Open the real Save As picker on Window 1 (`doc_a`), shift OS focus to Window 2
    // while the picker is still pending, then complete the picker and verify the callback
    // writes `doc_a`'s edited rows (not Window 2's document).
    cx.update_window(w1_handle.into(), |_, window, cx| {
        w1_view.update(cx, |q, cx| q.choose_save_destination(None, window, cx));
    })
    .unwrap();
    assert!(
        cx.did_prompt_for_new_path(),
        "choose_save_destination must invoke the native new-path picker"
    );
    cx.update_window(w2_handle.into(), |_, window, _| window.activate_window())
        .unwrap();
    let doc_b = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(w2_id)
            .unwrap()
    });
    assert_ne!(doc_b, doc_a);
    let copy_a_for_picker = copy_a.clone();
    cx.simulate_new_path_selection(move |_| Some(copy_a_for_picker));
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
        !q.confirming
            && controller
                .read(cx)
                .scheduler()
                .tab(doc_a)
                .is_some_and(|t| !t.document_writing())
            && copy_a.exists()
    });
    assert_eq!(
        std::fs::read_to_string(&copy_a).unwrap(),
        "id,val\n1,ALPHA_EDITED\n"
    );

    // 2. Open the real Save As picker on Window 1 (`doc_a`), switch Window 1's active tab to
    // `doc_c` before the picker resolves, and verify the picker callback rejects cleanly
    // instead of writing `doc_c` to `doc_a`'s chosen destination.
    cx.update_window(w1_handle.into(), |_, window, cx| {
        w1_view.update(cx, |q, cx| q.choose_save_destination(None, window, cx));
    })
    .unwrap();
    assert!(cx.did_prompt_for_new_path());
    cx.update(|cx| {
        controller.update(cx, |c, cx| c.activate_tab(w1_id, doc_c, cx).unwrap());
    });
    let copy_wrong_for_picker = copy_wrong.clone();
    cx.simulate_new_path_selection(move |_| Some(copy_wrong_for_picker));
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, _| {
        !q.confirming
    });
    assert!(!copy_wrong.exists());
    let warning_text = cx.update(|cx| {
        controller
            .read(cx)
            .window_message(w1_id)
            .map(|msg| msg.text.clone())
    });
    assert!(
        warning_text
            .as_deref()
            .is_some_and(|t| t.contains("active document changed")),
        "expected active-document-changed warning, got {warning_text:?}"
    );
}

#[gpui_kit::test]
fn external_open_urls_routes_hardlink_alias_to_owning_window(cx: &mut gpui_kit::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let orig_path = dir.path().join("owned.csv");
    let alias_path = dir.path().join("hardlink_alias.csv");
    let other_path = dir.path().join("other.csv");
    let fresh_path = dir.path().join("fresh.csv");
    std::fs::write(&orig_path, "id,name\n1,Owned\n").unwrap();
    std::fs::hard_link(&orig_path, &alias_path).unwrap();
    std::fs::write(&other_path, "id,name\n2,Other\n").unwrap();
    std::fs::write(&fresh_path, "id,name\n3,Fresh\n").unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });

    let (w1_handle, w1_view) = open_test_window(cx, &controller);
    let (w2_handle, w2_view) = open_test_window(cx, &controller);
    let w1_id = cx.update(|cx| w1_view.read(cx).window_id);
    let w2_id = cx.update(|cx| w2_view.read(cx).window_id);

    cx.update_window(w1_handle.into(), |_, window, cx| {
        w1_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![orig_path.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.update_window(w2_handle.into(), |_, window, cx| {
        w2_view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![other_path.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });
    wait_for_ui(cx, w2_handle, &controller, &w2_view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });
    let doc_orig = cx.update(|cx| {
        controller
            .read(cx)
            .scheduler()
            .active_document(w1_id)
            .unwrap()
    });

    // Simulate Finder opening the hard-link alias while Window 2 is the active/preferred window.
    let alias_url = format!("file://{}", alias_path.display());
    let parsed_alias = crate::file_url_to_path(&alias_url).expect("file URL must parse");
    let route = cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.open_external_paths(Some(w2_id), vec![parsed_alias], cx)
        })
    });
    assert_eq!(
        route.expect("external open should return outcome").unwrap(),
        (w1_id, doc_orig),
        "hard-link alias must route back to Window 1's existing tab"
    );
    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.total_tabs(), 2, "must not duplicate hard-linked file");
        assert_eq!(sched.active_document(w1_id), Some(doc_orig));
    });

    // Opening a brand-new file via external open opens it in the active window (Window 2).
    let fresh_outcome = cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.open_external_paths(Some(w2_id), vec![fresh_path.clone()], cx)
        })
    });
    let (opened_win, opened_doc) = fresh_outcome.unwrap().unwrap();
    assert_eq!(opened_win, w2_id);
    cx.update(|cx| {
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.total_tabs(), 3);
        assert_eq!(sched.active_document(w2_id), Some(opened_doc));
    });

    // While Window 2 has an unapplied cell editor open, preferred external routing skips it
    // in favor of non-editing Window 1, and directly targeting editing Window 2 preserves its
    // active tab instead of swapping the document out from under the open editor.
    let blocked_path = dir.path().join("blocked_while_editing.csv");
    std::fs::write(&blocked_path, "id,name\n4,Blocked\n").unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, cx| c.set_window_editing(w2_id, true, cx));
        assert_eq!(
            controller
                .read(cx)
                .preferred_window_for_external_open(Some(w2_handle.into())),
            Some(w1_id),
            "preferred external target should pick a non-editing window when active window is editing"
        );
        let blocked = controller.update(cx, |c, cx| {
            c.open_external_paths(Some(w2_id), vec![blocked_path.clone()], cx)
        });
        assert!(
            blocked.expect("outcome").is_err(),
            "opening a new file directly into an editing window must be rejected"
        );
        let sched = controller.read(cx).scheduler();
        assert_eq!(sched.total_tabs(), 3);
        assert_eq!(
            sched.active_document(w2_id),
            Some(opened_doc),
            "editing window must keep its active document untouched"
        );
        // Existing hard-link alias owned by non-editing Window 1 still routes cleanly.
        let alias_routed = controller.update(cx, |c, cx| {
            c.open_external_paths(Some(w2_id), vec![alias_path.clone()], cx)
        });
        assert_eq!(alias_routed.unwrap().unwrap(), (w1_id, doc_orig));
        controller.update(cx, |c, cx| c.set_window_editing(w2_id, false, cx));
    });

    // Opening a modal operation dialog (Sort Rows) in Window 2 also registers it as editing so
    // Finder external opens skip Window 2 and never switch the document underneath the dialog.
    cx.update_window(w2_handle.into(), |_, window, cx| {
        w2_view.update(cx, |q, cx| {
            q.sort_rows_action(&crate::menus::SortRows, window, cx)
        });
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            controller
                .read(cx)
                .preferred_window_for_external_open(Some(w2_handle.into())),
            Some(w1_id),
            "preferred external target must skip a window with an open Sort dialog"
        );
        let blocked = controller.update(cx, |c, cx| {
            c.open_external_paths(Some(w2_id), vec![blocked_path.clone()], cx)
        });
        assert!(blocked.expect("outcome").is_err());
        assert_eq!(
            controller.read(cx).scheduler().active_document(w2_id),
            Some(opened_doc)
        );
    });
    cx.update_window(w2_handle.into(), |_, window, cx| {
        window.dispatch_action(Box::new(gpui_kit::component::dialog::Cancel), cx);
    })
    .unwrap();
    wait_for_ui(cx, w2_handle, &controller, &w2_view, |q, _, _| !q.editing);
    cx.update(|cx| {
        assert_eq!(
            controller
                .read(cx)
                .preferred_window_for_external_open(Some(w2_handle.into())),
            Some(w2_id),
            "closing the Sort dialog must restore Window 2 as eligible for external opens"
        );
    });

    // If Window 1 owns inactive tab `doc_orig` while editing a second tab, an external open
    // of `alias_path` from preferred Window 2 reports the warning on Window 1 without stealing
    // the warning/activation back onto Window 2.
    let w1_second = dir.path().join("w1_second.csv");
    std::fs::write(&w1_second, "id,name\n5,Second\n").unwrap();
    cx.update_window(w1_handle.into(), |_, window, cx| {
        w1_view.update(cx, |q, cx| {
            q.open_paths_direct(vec![w1_second], OpenOptions::default(), None, window, cx);
        });
    })
    .unwrap();
    wait_for_ui(cx, w1_handle, &controller, &w1_view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| i.document_id != doc_orig && i.index_done)
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.set_window_message(w2_id, None, cx);
            c.set_window_editing(w1_id, true, cx);
        });
        let conflict = controller.update(cx, |c, cx| {
            c.open_external_paths(Some(w2_id), vec![alias_path.clone()], cx)
        });
        assert!(conflict.expect("outcome").is_err());
        assert!(
            controller
                .read(cx)
                .window_message(w1_id)
                .is_some_and(|m| m.text.contains("owning window")),
            "owner-editing rejection warning must be surfaced on editing owner Window 1"
        );
        assert!(
            controller.read(cx).window_message(w2_id).is_none(),
            "non-owning preferred Window 2 must not receive the owner-editing warning"
        );
        controller.update(cx, |c, cx| c.set_window_editing(w1_id, false, cx));
    });
}

#[gpui_kit::test]
fn pause_resume_indexing_and_live_resource_hud_work_through_gpui_ui(cx: &mut TestAppContext) {
    use std::io::Write as _;

    let dir = tempfile::tempdir().unwrap();
    let big_csv = dir.path().join("hud-pausable.csv");
    const TOTAL_ROWS: u64 = 30_000;
    {
        let mut file = std::io::BufWriter::new(std::fs::File::create(&big_csv).unwrap());
        writeln!(file, "id,tag,payload").unwrap();
        let pad = "p".repeat(80);
        for i in 1..=TOTAL_ROWS {
            writeln!(file, "{i},row_{i},{pad}").unwrap();
        }
        file.flush().unwrap();
    }

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1. Live Resource HUD samples OS-labelled memory + disk space off-thread.
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        !controller.read(cx).resource_hud_sample().volumes.is_empty()
    });
    let (hud_mem, hud_vols) = cx.update(|cx| controller.read(cx).resource_hud_for_window(win_id));
    #[cfg(target_os = "macos")]
    assert_eq!(
        hud_mem.map(|m| m.label),
        Some("phys_footprint"),
        "macOS HUD must label memory as phys_footprint"
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        hud_mem.map(|m| m.label),
        Some("VmRSS"),
        "Linux HUD must label memory as VmRSS"
    );
    assert!(
        !hud_vols.is_empty(),
        "HUD should report at least one volume's available space"
    );
    let formatted_hud = crate::format_resource_hud(hud_mem, &hud_vols);
    assert!(
        formatted_hud.contains("free"),
        "formatted HUD readout should include free disk space: {formatted_hud:?}"
    );

    // 2. Open CSV with a deterministic test barrier, wait for chunk 0 to commit, then pause.
    let gate = quarry_core::test_hooks::TestIndexPauseGate::install(&big_csv);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![big_csv.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    assert!(
        gate.wait_until_reached(Duration::from_secs(10)),
        "timed out waiting for UI pause gate to be reached: snapshot={:?}",
        cx.update(|cx| view.read(cx).snapshot(cx)),
    );

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.pause_resume_indexing_action(&crate::menus::PauseResumeIndexing, window, cx);
        });
    })
    .unwrap();
    gate.release();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_paused || s.index_done)
    });
    let paused_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert!(
        paused_snap.index_paused,
        "expected gated CSV indexing to pause cleanly before EOF"
    );
    assert!(paused_snap.can_resume_indexing);
    assert!(cx.update(|cx| {
        view.read(cx)
            .command_enabled(quarry_workbench::CommandId::PauseResumeIndexing, cx)
    }));

    // Verify status bar shows interactive Resume button and state-transition announcement says paused.
    let paused_announcement = cx.update(|cx| controller.read(cx).hud_announcement(win_id).cloned());
    assert!(
        paused_announcement
            .as_ref()
            .is_some_and(|a| !a.is_alert && a.text.contains("Indexing paused")),
        "expected pause transition announcement, got: {paused_announcement:?}"
    );

    // 3. Click the inline status bar Resume button and verify completion announcement.
    drop(gate);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("index-pause-resume").visible());
        window.click("index-pause-resume", cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    let done_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(done_snap.total_rows, TOTAL_ROWS);
    assert!(!done_snap.index_paused);
    assert!(!cx.update(|cx| {
        view.read(cx)
            .command_enabled(quarry_workbench::CommandId::PauseResumeIndexing, cx)
    }));
    let done_announcement = cx.update(|cx| controller.read(cx).hud_announcement(win_id).cloned());
    assert!(
        done_announcement
            .as_ref()
            .is_some_and(|a| !a.is_alert && a.text.contains("Indexing complete")),
        "expected completion transition announcement, got: {done_announcement:?}"
    );
}

#[gpui_kit::test]
fn open_section_modal_verify_boundary_and_save_section_as_new_in_gpui(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("section_source.csv");
    // Write > 17 MiB so opening a section past 16 MiB starts as Speculative without a parent index.
    let mut bytes = Vec::from(&b"id,payload\n"[..]);
    let pad = "x".repeat(60);
    let mut row_idx = 0u64;
    while bytes.len() < 17 * 1024 * 1024 {
        bytes.extend_from_slice(format!("{row_idx},{pad}\n").as_bytes());
        row_idx += 1;
    }
    let section_offset = bytes.len() as u64;
    for j in 0..40u64 {
        bytes.extend_from_slice(format!("{},sec_row_{j}\n", row_idx + j).as_bytes());
    }
    std::fs::write(&path, &bytes).unwrap();
    let export_path = dir.path().join("section_saved.csv");

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1. Open the Open Section modal dialog from the welcome button and verify it renders cleanly.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("welcome-open-section").visible());
        window.click("welcome-open-section", cx);
        window.render_frame(cx);
        assert!(window.find("section-browse-file").visible());
        assert!(window.find("section-unit-select").visible());
        assert!(window.find("section-encoding-select").visible());
        assert!(window.find("section-delimiter-select").visible());
        assert!(window.find("section-header-select").visible());
        assert!(window.find("section-quote-free").visible());
        assert!(window.find("section-open-confirm").visible());
        window.click("section-cancel", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // 2. Open a speculative section near 17 MiB via WorkbenchController.
    let window_req = quarry_core::ByteWindow::new(section_offset + 5, 512).unwrap();
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_section(
                    win_id,
                    path.clone(),
                    window_req,
                    quarry_core::SectionOpenOptions::default(),
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.section.is_some() && s.index_done)
    });

    // Verify Speculative badge, Verify Boundary button, in-place Save disabled, Save As enabled.
    let spec_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    let spec_sec = spec_snap.section.as_deref().unwrap();
    assert_eq!(
        spec_sec.bounds.trust,
        quarry_core::BoundaryTrust::Speculative
    );
    assert_eq!(spec_sec.bounds.first_global_row(), None);
    assert!(spec_sec.can_verify_boundary);
    assert!(spec_sec.speculative_save_warning.is_some());
    assert!(!cx.update(|cx| {
        view.read(cx)
            .command_enabled(quarry_workbench::CommandId::Save, cx)
    }));
    assert!(cx.update(|cx| {
        view.read(cx)
            .command_enabled(quarry_workbench::CommandId::SaveAs, cx)
    }));

    // 3. Click the inline Verify Boundary button and wait for Verified promotion with exact global row!
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("section-verify-boundary").visible());
        window.click("section-verify-boundary", cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.section.as_deref().is_some_and(|sec| {
                !sec.verify_running && sec.bounds.trust == quarry_core::BoundaryTrust::Verified
            })
        })
    });
    let verified_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    let verified_sec = verified_snap.section.as_deref().unwrap();
    assert_eq!(verified_sec.bounds.first_global_row(), Some(row_idx + 1));
    assert_eq!(verified_sec.first_global_data_row, Some(row_idx + 1));
    assert!(verified_sec.speculative_save_warning.is_none());

    // 4. Save Section As New File and verify byte-0 header + section rows were written cleanly.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_save_active(win_id, None, Some(export_path.clone()), None, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.saving) && export_path.exists()
    });
    let saved = std::fs::read_to_string(&export_path).unwrap();
    assert!(saved.starts_with("id,payload\n"));
    assert!(saved.contains("sec_row_0"));

    // 5. Open a second section directly through the modal's Open Section submit button (pre-filled
    // from the active tab's path) and confirm the modal submits cleanly and clears editing state.
    let tabs_before = cx.update(|cx| controller.read(cx).tabs_for_window(win_id).len());
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_section_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("section-open-confirm").visible());
        window.click("section-open-confirm", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        controller.read(cx).tabs_for_window(win_id).len() == tabs_before + 1
            && q.snapshot(cx)
                .is_some_and(|s| s.section.is_some() && s.index_done)
    });

    // 6. Edit a data cell in the active section (header rename is disabled on sections),
    // request tab close, and complete Save-and-Close via Save As.
    let close_save_path = dir.path().join("section_close_save_as.csv");
    let dirty_sec_id = cx.update(|cx| view.read(cx).snapshot(cx).unwrap().document_id);
    cx.update(|cx| {
        assert!(
            controller
                .update(cx, |c, cx| {
                    c.rename_header_active(win_id, dirty_sec_id, 0, "edited_id".into(), cx)
                })
                .is_err(),
            "header rename must be disabled on section documents"
        );
        controller
            .update(cx, |c, cx| {
                c.apply_cell_edit(win_id, dirty_sec_id, 1, 1, "EDITED_CELL_VAL".into(), cx)
            })
            .unwrap();
    });
    let review_token = cx.update(|cx| {
        match controller.update(cx, |c, cx| {
            c.request_close_tab(win_id, dirty_sec_id, false, cx)
        }) {
            CloseReviewAction::ConfirmTab {
                review_token,
                document_id,
                ..
            } => {
                assert_eq!(document_id, dirty_sec_id);
                assert!(controller.read(cx).document_is_section(document_id));
                review_token
            }
            other => panic!("expected ConfirmTab for dirty section, got {other:?}"),
        }
    });
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.save_as_in_review(review_token, dirty_sec_id, close_save_path.clone(), cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        close_save_path.exists()
            && controller
                .read(cx)
                .tabs_for_window(win_id)
                .iter()
                .all(|tab| tab.id != dirty_sec_id)
    });
    let close_saved = std::fs::read_to_string(&close_save_path).unwrap();
    assert!(close_saved.starts_with("id,payload\n"));
    assert!(close_saved.contains("EDITED_CELL_VAL"));
}

#[gpui_kit::test]
fn open_section_dialog_preserves_active_explicit_encoding_for_bomless_utf16le(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bomless_utf16le.csv");
    let text = "id,note\n1,\"hello, world\"\n2,\"second, row\"\n";
    let mut bytes = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, &bytes).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // Open the BOM-less UTF-16LE file with an explicit encoding override.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![path.clone()],
                    quarry_core::OpenOptions::default(),
                    Some(quarry_core::Encoding::Utf16Le),
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    let parent_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(parent_snap.encoding, quarry_core::Encoding::Utf16Le);
    assert_eq!(
        parent_snap.applied_encoding,
        Some(quarry_core::Encoding::Utf16Le)
    );

    // Open Section… from the active BOM-less UTF-16LE tab and submit without manually re-picking.
    let tabs_before = cx.update(|cx| controller.read(cx).tabs_for_window(win_id).len());
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_section_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("section-encoding-select").visible());
        assert!(window.find("section-open-confirm").visible());
        window.click("section-open-confirm", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        controller.read(cx).tabs_for_window(win_id).len() == tabs_before + 1
            && q.snapshot(cx)
                .is_some_and(|s| s.section.is_some() && s.index_done)
    });

    let sec_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert!(sec_snap.section.is_some());
    assert_eq!(sec_snap.encoding, quarry_core::Encoding::Utf16Le);
    assert_eq!(
        sec_snap.applied_encoding,
        Some(quarry_core::Encoding::Utf16Le)
    );
    assert_eq!(sec_snap.headers, vec!["id".to_string(), "note".to_string()]);
    assert_eq!(sec_snap.total_rows, 2);

    // Also verify explicit NoHeader + delimiter override are preserved when launching
    // Open Section… from an active tab (so a headerless file never becomes headered).
    let no_header_path = dir.path().join("explicit_no_header.csv");
    std::fs::write(&no_header_path, "name;value\nalice;1\nbob;2\n").unwrap();
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![no_header_path.clone()],
                    quarry_core::OpenOptions {
                        delimiter: Some(b';'),
                        header_mode: quarry_core::HeaderMode::NoHeader,
                        ..quarry_core::OpenOptions::default()
                    },
                    None,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.path == no_header_path && s.index_done)
    });
    let tabs_before_nh = cx.update(|cx| controller.read(cx).tabs_for_window(win_id).len());
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_section_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("section-delimiter-select").visible());
        assert!(window.find("section-header-select").visible());
        window.click("section-open-confirm", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        controller.read(cx).tabs_for_window(win_id).len() == tabs_before_nh + 1
            && q.snapshot(cx)
                .is_some_and(|s| s.section.is_some() && s.index_done)
    });
    let nh_sec = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert!(nh_sec.section.is_some());
    assert!(!nh_sec.has_header);
    assert_eq!(nh_sec.delimiter, b';');
    assert_eq!(nh_sec.applied_delimiter, Some(b';'));
    assert_eq!(
        nh_sec.applied_header_mode,
        quarry_core::HeaderMode::NoHeader
    );
    assert_eq!(nh_sec.total_rows, 3);
}

#[gpui_kit::test]
fn verified_section_edits_and_splice_save_invalidates_parent_and_blocks_sibling_dirty_edits(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("splice_ui.csv");
    let prefix = "id,tag,note\n0,old,head\n";
    let middle = "1,old,one\n2,keep,two\n3,old,three\n";
    let suffix = "4,old,tail\n";
    std::fs::write(&path, format!("{prefix}{middle}{suffix}")).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1. Open parent file and wait for index.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(win_id, vec![path.clone()], Default::default(), None, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    let parent_id = cx.update(|cx| view.read(cx).snapshot(cx).unwrap().document_id);

    // 2. Open verified interior section covering rows 1..=3.
    let sec_start = prefix.len() as u64;
    let sec_len = middle.len() as u64;
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_section(
                    win_id,
                    path.clone(),
                    quarry_core::ByteWindow::new(sec_start, sec_len).unwrap(),
                    quarry_core::SectionOpenOptions::default(),
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.section.is_some() && s.index_done)
    });
    let sec_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    let sec_id = sec_snap.document_id;
    let sec_meta = sec_snap.section.as_deref().unwrap();
    assert_eq!(sec_meta.bounds.trust, quarry_core::BoundaryTrust::Verified);
    assert!(sec_meta.can_splice_save);
    assert!(cx.update(|cx| controller.read(cx).document_can_splice_save(sec_id)));

    // 3. Edit cell (0, 2) -> "ONE_EDITED" on the Verified section.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.apply_cell_edit(win_id, sec_id, 0, 2, "ONE_EDITED".into(), cx)
            })
            .unwrap();
    });

    // 4. Switch to parent tab and confirm dirty mutual exclusion rejects editing parent while
    // section is dirty!
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, parent_id, cx))
            .unwrap();
    });
    let parent_edit_err = cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.apply_cell_edit(win_id, parent_id, 1, 2, "CONFLICT".into(), cx)
            })
            .unwrap_err()
    });
    assert!(
        parent_edit_err.to_lowercase().contains("unsaved changes"),
        "expected dirty mutual exclusion error, got: {parent_edit_err}"
    );

    // 5. Switch back to section, run Replace All "old" -> "NEW", then Save in-place!
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, sec_id, cx))
            .unwrap();
        controller
            .update(cx, |c, cx| {
                c.replace_all_active(
                    win_id,
                    sec_id,
                    b"old".to_vec(),
                    b"NEW".to_vec(),
                    quarry_core::CaseSensitivity::Sensitive,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == sec_id && !s.structural_running && s.index_done)
    });

    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_save_active(win_id, Some(sec_id), None, None, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == sec_id && !s.saving && !s.dirty && s.index_done)
    });

    // Verify parent file bytes: untouched prefix & suffix, updated middle section!
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "id,tag,note\n0,old,head\n1,NEW,ONE_EDITED\n2,keep,two\n3,NEW,three\n4,old,tail\n"
    );

    // Verify section reloaded Verified and parent tab is immediately marked source_changed!
    let after_sec = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(
        after_sec.section.as_deref().unwrap().bounds.trust,
        quarry_core::BoundaryTrust::Verified
    );
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, parent_id, cx))
            .unwrap();
    });
    let parent_snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert!(
        parent_snap.source_changed,
        "parent tab must immediately reflect source_changed after section splice-save"
    );
}

#[gpui_kit::test]
fn sort_dialog_confirm_and_cancel_work_after_changing_select_mode(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("numeric_sort.csv");
    std::fs::write(&source, "id,note\n10,ten\n2,two\n100,hundred\n1,one\n").unwrap();
    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |quarry, cx| {
            quarry.open_paths_direct(
                vec![source.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |quarry, _, cx| {
        quarry
            .snapshot(cx)
            .is_some_and(|i| i.index_done && i.total_rows == 4)
    });

    // Open Sort Rows, change mode Select from Text -> Number (leaving focus on the Select),
    // and click Sort once: the dialog must close and sort numerically (1, 2, 10, 100).
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-sort", cx);
        window.render_frame(cx);
        assert!(window.find("apply-sort").visible());
        window.click(("sort-mode", 1usize), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.focused(cx).is_some(),
            "Select keeps focus after choosing Number"
        );
        window.click("apply-sort", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !gpui_kit::component::WindowExt::has_active_dialog(window, cx),
            "clicking Sort while a Select holds focus must submit and close the dialog on the first click"
        );
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|i| !i.structural_running && i.index_done)
            && controller
                .read(cx)
                .active_document(win_id)
                .and_then(|d| d.effective_cell(1, 0))
                == Some(b"1".as_slice())
    });

    cx.update(|cx| {
        let doc = controller.read(cx).active_document(win_id).unwrap();
        let ordered: Vec<String> = (1..=4)
            .map(|r| {
                String::from_utf8_lossy(doc.effective_cell(r, 0).unwrap_or_default()).into_owned()
            })
            .collect();
        assert_eq!(
            ordered,
            vec!["1", "2", "10", "100"],
            "Sort by Number must produce numeric order rather than lexicographic order"
        );
    });

    // Re-open Sort Rows, focus a Select again, and verify Cancel closes on the first click.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-sort", cx);
        window.render_frame(cx);
        window.click(("sort-mode", 1usize), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("cancel-sort", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !gpui_kit::component::WindowExt::has_active_dialog(window, cx),
            "clicking Cancel while a Select holds focus must close the dialog on the first click"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn active_table_and_list_overlays_stay_translucent_in_light_and_dark_themes(
    cx: &mut TestAppContext,
) {
    let _controller = init_test_app(cx);
    cx.update(|cx| {
        for (preference, appearance, palette) in [
            (
                quarry_workbench::ThemePreference::Light,
                quarry_workbench::ThemeAppearance::Light,
                quarry_workbench::LIGHT,
            ),
            (
                quarry_workbench::ThemePreference::Dark,
                quarry_workbench::ThemeAppearance::Dark,
                quarry_workbench::DARK,
            ),
        ] {
            let resolved = quarry_workbench::ResolvedTheme {
                preference,
                appearance,
                palette,
                source_label: "Built-in".into(),
                warning: None,
            };
            super::apply_resolved_theme(&resolved, cx);
            let theme = gpui_kit::component::Theme::global(cx);
            assert!(
                theme.colors.table_active.a > 0.0 && theme.colors.table_active.a <= 0.30,
                "table_active overlay must stay translucent for {appearance:?} so selected cell text remains readable (got alpha={})",
                theme.colors.table_active.a
            );
            assert!(
                theme.colors.list_active.a > 0.0 && theme.colors.list_active.a <= 0.30,
                "list_active overlay must stay translucent for {appearance:?} so selected list text remains readable (got alpha={})",
                theme.colors.list_active.a
            );
        }
    });
}

#[gpui_kit::test]
fn row_bookmarks_toggle_navigate_sort_undo_and_accessible_labels_in_gpui(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bookmarks_ui.csv");
    std::fs::write(
        &path,
        "id,name\n3,charlie\n1,alpha\n4,delta\n2,bravo\n5,echo\n",
    )
    .unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // 1. Toggle bookmarks on physical rows 2 (1,alpha) and 4 (2,bravo); verify snapshot & AX label!
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.toggle_bookmark_row_active(win_id, 2, cx))
            .unwrap();
        controller
            .update(cx, |c, cx| c.toggle_bookmark_row_active(win_id, 4, cx))
            .unwrap();
    });
    let snap = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(snap.bookmark_count, 2);
    assert_eq!(snap.bookmarks.len(), 2);
    assert_eq!(snap.bookmarks[0].local_row, 2);
    assert_eq!(snap.bookmarks[1].local_row, 4);
    assert!(snap.bookmarks[0].record_start_offset.is_some());
    assert_eq!(snap.split_at_bookmarks_disabled_reason, None);
    assert!(!snap.dirty, "bookmarks must not mark document dirty");

    // Verify accessible row gutter label includes ", bookmarked" for row 2 (table row 1) and not row 1 (table row 0).
    let (row0_label, row1_label) = cx.update(|cx| {
        let table = view.read(cx).table.read(cx);
        let delegate = table.delegate();
        use gpui_kit::component::table::TableDelegate;
        (
            delegate.cell_label(0, 0, cx).map(|s| s.to_string()),
            delegate.cell_label(1, 0, cx).map(|s| s.to_string()),
        )
    });
    assert_eq!(row0_label.as_deref(), Some("Row 1"));
    assert_eq!(row1_label.as_deref(), Some("Row 2, bookmarked"));

    // 2. Step Next / Previous Bookmark wraps cleanly and selects target row.
    let (next_table_row, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, true, cx))
            .unwrap()
    });
    assert_eq!(next_table_row, 1); // physical row 2 -> table row 1
    let (next2_table_row, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, true, cx))
            .unwrap()
    });
    assert_eq!(next2_table_row, 3); // physical row 4 -> table row 3
    let (prev_table_row, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, false, cx))
            .unwrap()
    });
    assert_eq!(prev_table_row, 1);

    // 3. Sort clears bookmarks with notice; Undo restores them!
    let doc_id = snap.document_id;
    cx.update(|cx| {
        let plan = quarry_core::SortPlan::from(quarry_core::SortSpec {
            column: 0,
            mode: quarry_core::SortMode::Number,
            direction: quarry_core::SortDirection::Ascending,
            case_sensitivity: quarry_core::CaseSensitivity::Insensitive,
        });
        controller
            .update(cx, |c, cx| c.start_sort_active(win_id, doc_id, plan, cx))
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| !s.structural_running && s.index_done && s.dirty)
    });
    let after_sort = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(after_sort.bookmark_count, 0);

    // Undo Sort restores both bookmarks!
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.undo_action(&crate::menus::UndoEdit, window, cx);
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.bookmark_count == 2)
    });

    // 4. Clear bookmarks removes all bookmarks cleanly.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.clear_bookmarks_action(&crate::menus::ClearBookmarks, window, cx);
        });
    })
    .unwrap();
    let after_clear = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(after_clear.bookmark_count, 0);
}

#[gpui_kit::test]
fn row_bookmarks_filtered_stepping_advances_and_wraps_cleanly(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bookmarks_filtered_ui.csv");
    std::fs::write(
        &path,
        "id,name,group\n1,alpha,a\n2,beta,b\n3,gamma,a\n4,delta,b\n5,epsilon,a\n6,zeta,b\n",
    )
    .unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // Bookmark all 3 group-a rows (physical rows 1, 3, 5) and activate a filter for group == a.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.toggle_bookmark_row_active(win_id, 1, cx).unwrap();
                c.toggle_bookmark_row_active(win_id, 3, cx).unwrap();
                c.toggle_bookmark_row_active(win_id, 5, cx).unwrap();
                c.start_filter_active(
                    win_id,
                    quarry_core::FilterQuery::single(
                        2,
                        quarry_core::FilterOperator::Equals,
                        b"a".to_vec(),
                    ),
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.filter_active && s.filter_done && !s.filter_running && s.available_rows == 3
        })
    });

    // Repeated Next Bookmark must advance through filtered rows (0 -> 1 -> 2 -> 0) without stalling!
    let (r1, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, true, cx))
            .unwrap()
    });
    let (r2, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, true, cx))
            .unwrap()
    });
    let (r3, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, true, cx))
            .unwrap()
    });
    assert_eq!((r1, r2, r3), (1, 2, 0));

    // Previous Bookmark must wrap cleanly from 0 -> 2 -> 1.
    let (p1, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, false, cx))
            .unwrap()
    });
    let (p2, _) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.step_bookmark_active(win_id, false, cx))
            .unwrap()
    });
    assert_eq!((p1, p2), (2, 1));
}

#[gpui_kit::test]
fn row_copy_works_after_cell_selection_and_under_active_filter(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("row_copy_parity.csv");
    std::fs::write(&path, "id,name,group\n1,alpha,a\n2,beta,b\n3,gamma,a\n").unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // Select a cell first, then select a row via gutter click; Cmd+C must copy the full row TSV.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.table.update(cx, |t, cx| t.set_selected_cell(0, 1, cx));
            controller.update(cx, |c, cx| {
                c.select_cell_active(win_id, Some((1, 0)), cx);
                c.select_row_active(win_id, 2, false, false, cx);
            });
            q.copy_action(&crate::CopySelection, window, cx);
        });
    })
    .unwrap();

    let copied = cx.update(|cx| {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    });
    assert_eq!(copied, "2\tbeta\tb");

    // Apply a filter and confirm row gutter selection & row copy still work while filtered.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_filter_active(
                    win_id,
                    quarry_core::FilterQuery::single(
                        2,
                        quarry_core::FilterOperator::Equals,
                        b"a".to_vec(),
                    ),
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 2)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            controller.update(cx, |c, cx| {
                c.select_row_active(win_id, 3, false, false, cx);
            });
            q.open_context_menu_action(&crate::OpenContextMenu, window, cx);
            assert!(q.grid_context_menu.is_some());
            assert_eq!(
                q.table.read(cx).selected_cell(),
                Some((1, 0)),
                "Shift+F10 on filtered source row 3 (match index 1) must select table row 1, not source offset 2"
            );
            q.close_grid_context_menu(cx);
            q.copy_action(&crate::CopySelection, window, cx);
        });
    })
    .unwrap();
    let copied_filtered = cx.update(|cx| {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    });
    assert_eq!(copied_filtered, "3\tgamma\ta");

    // Keyboard navigation within column 0 (row gutter) must synchronize document row selection
    // so Cmd/Ctrl+C copies the newly navigated row rather than the old clicked row.
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |q, cx| {
            q.table.update(cx, |t, cx| t.set_selected_cell(0, 0, cx));
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.copy_action(&crate::CopySelection, window, cx);
        });
    })
    .unwrap();
    let copied_navigated = cx.update(|cx| {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    });
    assert_eq!(copied_navigated, "1\talpha\ta");

    // Shift-selecting across filtered rows (source rows 1 and 3 match; row 2 does not) must
    // select only the 2 matching rows rather than physical range 1..=3 (count 3).
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.select_row_active(win_id, 3, true, false, cx);
        });
    });
    let filtered_shift_count = cx.update(|cx| {
        controller
            .read(cx)
            .active_snapshot(win_id)
            .expect("active snapshot")
            .selected_rows_count
    });
    assert_eq!(
        filtered_shift_count, 2,
        "Shift-selection under a filter must select only matching rows, not hidden rows between them"
    );
}

#[gpui_kit::test]
fn filtered_bookmark_jump_updates_filtered_row_selection_anchor(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("filtered_bookmark_anchor.csv");
    std::fs::write(
        &path,
        "id,name,tag\n1,row1,a\n2,row2,b\n3,row3,a\n4,row4,b\n5,row5,a\n",
    )
    .unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // Bookmark source row 3 before filtering to tag == "a" (matches source rows 1, 3, 5).
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.select_row_active(win_id, 3, false, false, cx);
            c.toggle_bookmark_active(win_id, cx).unwrap();
            c.filter_by_cell_value_active(
                win_id,
                2,
                b"a".to_vec(),
                true,
                quarry_core::CaseSensitivity::Sensitive,
                cx,
            )
            .unwrap();
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 3)
    });

    // Select source row 1 (filtered ordinal 0), jump to bookmarked source row 3 (filtered ordinal 1),
    // then Shift-click source row 5 (filtered ordinal 2). Only rows 3 and 5 must be selected.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.select_row_active(win_id, 1, false, false, cx);
            let (table_row, _) = c.jump_to_bookmark_active(win_id, 3, cx).unwrap();
            assert_eq!(table_row, 1);
            c.select_row_active(win_id, 5, true, false, cx);
        });
    });

    cx.update(|cx| {
        let controller_ref = controller.read(cx);
        let snap = controller_ref
            .active_snapshot(win_id)
            .expect("active snapshot");
        assert_eq!(
            snap.selected_rows_count, 2,
            "Shift-clicking row 5 after filtered bookmark jump to row 3 must select only 2 rows"
        );
        let doc = controller_ref
            .active_document(win_id)
            .expect("active document");
        assert!(
            !doc.is_table_row_selected(0, 1),
            "source row 1 (ordinal 0) must not remain selected"
        );
        assert!(
            doc.is_table_row_selected(1, 3),
            "bookmarked source row 3 (ordinal 1) must be selected"
        );
        assert!(
            doc.is_table_row_selected(2, 5),
            "Shift-clicked source row 5 (ordinal 2) must be selected"
        );
    });
}

#[gpui_kit::test]
fn rename_header_targets_selected_column_and_context_menus_work(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("context_menu_parity.csv");
    std::fs::write(
        &path,
        "id,name,city\n1,Alice,Boston\n2,Bob,Denver\n3,Cara,Boston\n",
    )
    .unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // Cell is at column 0 (`id`), but user selects column 2 (`city`). Rename must target column 2.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.table.update(cx, |t, cx| t.set_selected_cell(0, 1, cx));
            controller.update(cx, |c, cx| {
                c.select_column_active(win_id, 2, false, false, cx);
            });
            q.open_context_menu_action(&crate::OpenContextMenu, window, cx);
            assert!(
                q.grid_context_menu.is_some(),
                "Shift+F10 on selected column must open column context menu"
            );
            q.close_grid_context_menu(cx);

            // Invoke Rename Selected Column Header… with no explicit column: must target selected
            // column 2 (`city`) rather than focused cell column 0 (`id`).
            q.show_header_rename_dialog(None, window, cx);
            assert!(q.editing, "header rename dialog must open");
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, window, _| {
        q.editing && window.try_find("apply-header-rename").is_some()
    });
    cx.update_window(handle.into(), |_, window, cx| {
        let input = snapshots(window)
            .into_iter()
            .find(|element| element.label() == Some("Column header name"))
            .expect("the dialog must render its accessible header input");
        assert_eq!(
            input.value(),
            Some("city"),
            "rename dialog must pre-fill selected column 2 (`city`), not focused column 0 (`id`)"
        );
        window
            .within("dialog")
            .click(input.path().last().unwrap().clone(), cx);
        window.press(&format!("{PRIMARY_MOD}-a"), cx);
        cx.write_to_clipboard(ClipboardItem::new_string("metro_area".to_string()));
        window.press(&format!("{PRIMARY_MOD}-v"), cx);
        window.click("apply-header-rename", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, window, _| {
        !q.editing && window.try_find("apply-header-rename").is_none()
    });
    let headers_after_rename = cx.update(|cx| {
        controller
            .read(cx)
            .active_snapshot(win_id)
            .expect("active snapshot")
            .headers
    });
    assert_eq!(
        headers_after_rename[0], "id",
        "focused cell column 0 must remain unchanged"
    );
    assert_eq!(
        headers_after_rename[2], "metro_area",
        "selected column 2 must receive the submitted rename"
    );

    // Open row gutter context menu via GridAction and verify row gets auto-selected.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.handle_grid_action(
                crate::GridAction::RowContextMenu {
                    table_row: 1,
                    source_row: 2,
                    position: gpui_kit::Point::new(px(24.), px(120.)),
                },
                window,
                cx,
            );
            assert!(q.grid_context_menu.is_some());
            q.close_grid_context_menu(cx);
        });
    })
    .unwrap();
    let row_sel = cx.update(|cx| controller.read(cx).active_selection(win_id));
    assert_eq!(
        row_sel,
        Some(quarry_workbench::GridSelection::Row { row: 2 })
    );

    // Open cell context menu and verify table selection syncs to the right-clicked cell before
    // invoking quick Filter to This Value (`city == Boston` -> 2 rows).
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.handle_grid_action(
                crate::GridAction::CellContextMenu {
                    table_row: 0,
                    table_col: 3,
                    source_row: 1,
                    source_col: 2,
                    position: gpui_kit::Point::new(px(260.), px(100.)),
                },
                window,
                cx,
            );
            assert!(q.grid_context_menu.is_some());
            assert_eq!(
                q.table.read(cx).selected_cell(),
                Some((0, 3)),
                "right-clicking a cell must sync TableState::selected_cell()"
            );
            q.close_grid_context_menu(cx);
            q.apply_quick_cell_filter(
                2,
                b"Boston".to_vec(),
                true,
                quarry_core::CaseSensitivity::Insensitive,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 2)
    });

    // Quick Filter Out This Value (`city != Boston` -> 1 row).
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_quick_cell_filter(
                2,
                b"Boston".to_vec(),
                false,
                quarry_core::CaseSensitivity::Insensitive,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 1)
    });
}

#[gpui_kit::test]
fn whitespace_persists_damaged_gzip_uninspectable_and_drag_drop_opens_files(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let pref_path = dir.path().join("view-preferences");
    let valid_csv = dir.path().join("ws_ragged.csv");
    std::fs::write(
        &valid_csv,
        "id,name,extra\n1,alpha,10\n\"  hi\tthere\n\",x\n",
    )
    .unwrap();
    let bad_gz = dir.path().join("broken.csv.gz");
    std::fs::write(&bad_gz, b"corrupt gzip payload").unwrap();
    let subfolder = dir.path().join("folder");
    std::fs::create_dir_all(&subfolder).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        let prefs = quarry_workbench::whitespace::Preferences::load(Some(pref_path.clone()));
        cx.new(|_| {
            WorkbenchController::new(WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            })
            .with_whitespace_prefs(prefs)
        })
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // Toggle whitespace and verify persistence to disk.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_whitespace_action(&crate::ShowAllWhitespace, window, cx);
        });
    })
    .unwrap();
    assert!(cx.update(|cx| controller.read(cx).show_all_whitespace()));
    assert!(quarry_workbench::whitespace::Preferences::load(Some(pref_path)).show_all);

    // Dropping only a folder warns cleanly without opening a tab.
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |q, cx| {
            q.handle_dropped_paths(vec![subfolder.clone()], cx);
        });
    })
    .unwrap();
    assert!(cx.update(|cx| view.read(cx).snapshot(cx).is_none()));
    assert!(cx.update(|cx| {
        controller
            .read(cx)
            .window_message(win_id)
            .is_some_and(|m| m.text.contains("folders cannot be opened"))
    }));

    // Dropping a real CSV file opens it and exposes raw whitespace + absent ragged column 2.
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |q, cx| {
            q.handle_dropped_paths(vec![valid_csv.clone()], cx);
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    let (raw_cell_0, absent_cell_2, absent_label) = cx.update(|cx| {
        let table = view.read(cx).table.read(cx);
        let c0 = table.delegate().cell_raw_value(1, 1, cx);
        let c2 = table.delegate().cell_raw_value(1, 3, cx);
        let lbl = table.delegate().cell_label(1, 3, cx);
        (c0, c2, lbl)
    });
    assert_eq!(
        raw_cell_0.and_then(|(_, _, v)| v),
        Some(b"  hi\tthere\n".to_vec())
    );
    assert_eq!(absent_cell_2.and_then(|(_, _, v)| v), None);
    assert_eq!(
        absent_label.as_deref(),
        Some("extra: Field is absent from this row.")
    );

    // Opening a damaged .gz file returns an error WITHOUT an inspection target.
    let gz_err = cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.open_paths(
                win_id,
                vec![bad_gz.clone()],
                OpenOptions::default(),
                None,
                cx,
            )
        })
    });
    let err_msg = gz_err.expect_err("damaged .gz must fail");
    assert!(
        err_msg.inspection_target.is_none(),
        "damaged .gz open failure must not offer Inspect… button"
    );
}

#[gpui_kit::test]
fn adaptive_word_wrap_persists_preserves_anchor_and_auto_disables_above_threshold(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let pref_path = dir.path().join("word-wrap-preferences");
    let small_csv = dir.path().join("small_wrap.csv");
    let large_csv = dir.path().join("large_wrap.csv");

    let mut small_content = String::from("id,notes\n");
    for i in 1..=120 {
        small_content.push_str(&format!(
            "{i},\"Row {i} has a deliberately long note value designed to wrap cleanly onto two visual lines inside a narrow grid column\"\n"
        ));
    }
    std::fs::write(&small_csv, &small_content).unwrap();

    let mut large_content = String::from("id,notes\n");
    for i in 1..=600 {
        large_content.push_str(&format!(
            "{i},\"Large file row {i} payload exceeding a low custom auto-disable threshold for deterministic adaptive word-wrap verification\"\n"
        ));
    }
    std::fs::write(&large_csv, &large_content).unwrap();
    let small_len = std::fs::metadata(&small_csv).unwrap().len();
    let large_len = std::fs::metadata(&large_csv).unwrap().len();
    assert!(small_len < large_len);

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        let prefs = quarry_workbench::WordWrapPreferences::load(Some(pref_path.clone()));
        cx.new(|_| {
            WorkbenchController::new(WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            })
            .with_word_wrap_prefs(prefs)
        })
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // Open small CSV and wait for indexing.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![small_csv.clone()],
                    OpenOptions::default(),
                    None,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    assert_eq!(
        cx.update(|cx| controller.read(cx).effective_word_wrap(win_id)),
        quarry_workbench::EffectiveWordWrap::Off
    );

    // Scroll to row 50, then toggle word wrap ON and confirm anchor + persistence + clean state.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.row_input
                .update(cx, |input, cx| input.set_value("51", window, cx));
            q.go_to_row(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let anchor_before =
        cx.update(|cx| view.read(cx).table.read(cx).delegate().visible_rows().start);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_word_wrap_action(&crate::menus::ToggleWordWrap, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let snap_on = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(
        snap_on.word_wrap,
        quarry_workbench::EffectiveWordWrap::Active {
            manual_override: false
        }
    );
    assert!(
        !snap_on.dirty,
        "word wrap must remain view-only and never dirty a document"
    );
    assert!(
        quarry_workbench::WordWrapPreferences::load(Some(pref_path.clone())).enabled,
        "word wrap preference must persist across restarts"
    );
    let anchor_after = cx.update(|cx| view.read(cx).table.read(cx).delegate().visible_rows().start);
    assert_eq!(
        anchor_after, anchor_before,
        "toggling word wrap on must preserve the top visible row anchor"
    );
    let (cache_len, _, _) =
        cx.update(|cx| view.read(cx).table.read(cx).delegate().wrap_cache_stats());
    assert!(
        cache_len > 0 && cache_len <= quarry_workbench::MAX_CACHED_WRAP_ROWS,
        "expected fetched-row wrap cache to populate bounded entries; got {cache_len}"
    );

    // Lower threshold strictly between small_len and large_len to verify deterministic auto-disable.
    let threshold = small_len + 1;
    assert!(large_len > threshold);
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.set_word_wrap_auto_disable_bytes(threshold, cx)
            })
            .unwrap();
    });
    assert_eq!(
        quarry_workbench::WordWrapPreferences::load(Some(pref_path)).auto_disable_bytes,
        threshold
    );

    // Opening large_csv while word wrap is globally enabled must auto-disable for that tab.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![large_csv.clone()],
                    OpenOptions::default(),
                    None,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.path == large_csv && s.index_done)
    });

    let snap_large = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert_eq!(
        snap_large.word_wrap,
        quarry_workbench::EffectiveWordWrap::AutoDisabled {
            file_bytes: large_len,
            threshold_bytes: threshold,
        }
    );

    // Toggling on an auto-disabled tab overrides it ON for that tab only; toggling again returns to AutoDisabled
    // and emits quiet transition announcements for assistive technology.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_word_wrap_action(&crate::menus::ToggleWordWrap, window, cx);
        });
    })
    .unwrap();
    assert_eq!(
        cx.update(|cx| controller.read(cx).effective_word_wrap(win_id)),
        quarry_workbench::EffectiveWordWrap::Active {
            manual_override: true
        }
    );
    let override_announcement = cx.update(|cx| {
        controller
            .read(cx)
            .hud_announcement(win_id)
            .map(|a| a.text.clone())
    });
    assert!(
        override_announcement
            .as_deref()
            .is_some_and(|t| t.contains("Word wrap enabled for this tab")),
        "override toggle must emit a quiet accessibility announcement; got {override_announcement:?}"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_word_wrap_action(&crate::menus::ToggleWordWrap, window, cx);
        });
    })
    .unwrap();
    assert!(cx.update(|cx| {
        controller
            .read(cx)
            .effective_word_wrap(win_id)
            .is_auto_disabled()
    }));
    let auto_off_announcement = cx.update(|cx| {
        controller
            .read(cx)
            .hud_announcement(win_id)
            .map(|a| a.text.clone())
    });
    assert!(
        auto_off_announcement
            .as_deref()
            .is_some_and(|t| t.contains("auto-disabled")),
        "auto-disable transition must emit a quiet accessibility announcement; got {auto_off_announcement:?}"
    );
}

#[gpui_kit::test]
fn adaptive_word_wrap_resets_frame_budget_on_single_row_and_bounds_wide_csvs(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let single_row_csv = dir.path().join("single_row_4k.csv");
    let wide_csv = dir.path().join("wide_500_cols.csv");

    let payload_4k = "word ".repeat(900); // > 4 KiB
    std::fs::write(&single_row_csv, format!("id,notes\n1,\"{payload_4k}\"\n")).unwrap();

    let mut wide_header = String::new();
    let mut wide_row = String::new();
    for col in 0..500 {
        if col > 0 {
            wide_header.push(',');
            wide_row.push(',');
        }
        wide_header.push_str(&format!("c{col}"));
        wide_row.push_str(&format!("Cell {col} wrapped preview text value"));
    }
    let mut wide_body = format!("{wide_header}\n");
    for _ in 0..3 {
        wide_body.push_str(&wide_row);
        wide_body.push('\n');
    }
    std::fs::write(&wide_csv, wide_body).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        let mut prefs = quarry_workbench::WordWrapPreferences::load(None);
        prefs.set_enabled(true).unwrap();
        cx.new(|_| {
            WorkbenchController::new(WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            })
            .with_word_wrap_prefs(prefs)
        })
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1. Open single-row 4 KiB CSV and redraw 40 consecutive frames: the wrap frame budget
    // must reset at each frame boundary so the row never degrades after 32 frames.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![single_row_csv.clone()],
                    OpenOptions::default(),
                    None,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    for _ in 0..40 {
        cx.update_window(handle.into(), |_, _, cx| {
            view.update(cx, |q, cx| {
                q.table.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        })
        .unwrap();
        cx.update(|cx| cx.refresh_windows());
        cx.run_until_parked();
    }

    let (used_bytes, clamped_cells) = cx.update(|cx| {
        view.read(cx)
            .table
            .read(cx)
            .delegate()
            .wrap_frame_budget_stats()
    });
    assert_eq!(
        clamped_cells, 0,
        "1-row 4 KiB document must reset wrap frame budget across 40 consecutive frames"
    );
    assert!(
        used_bytes > 0 && used_bytes <= quarry_workbench::MAX_WRAP_CELL_BYTES + 64,
        "expected single-frame consumption bounded to visible 1-row cells; got {used_bytes} B"
    );

    // 2. Open a 500-column CSV and confirm wrap measurement only touches horizontally visible
    // viewport cells rather than all 500 unhidden columns per row.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![wide_csv.clone()],
                    OpenOptions::default(),
                    None,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.path == wide_csv && s.index_done)
    });
    cx.update(|cx| cx.refresh_windows());
    cx.run_until_parked();

    let (cached_rows, cached_cells, wide_used, _) = cx.update(|cx| {
        let table = view.read(cx).table.read(cx);
        let d = table.delegate();
        let (rows, _, _) = d.wrap_cache_stats();
        let cells = d.wrap_cache_cell_count();
        let (used, clamped) = d.wrap_frame_budget_stats();
        (rows, cells, used, clamped)
    });
    assert!(
        cached_rows >= 1,
        "expected visible rows cached on wide CSV; got {cached_rows}"
    );
    assert!(
        cached_cells > 0 && cached_cells < 150,
        "wide 500-column CSV must cache only horizontally visible viewport cells, not all 1500 offscreen cells; got {cached_cells}"
    );
    assert!(
        wide_used <= quarry_workbench::MAX_WRAP_FRAME_BUDGET_BYTES,
        "wide CSV frame budget must remain <= 128 KiB; got {wide_used}"
    );
}

#[gpui_kit::test]
fn live_watch_disables_structural_tools_until_stopped(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("watch.csv");
    std::fs::write(&path, "id,event\n1,one\n2,two\n").unwrap();
    let other = dir.path().join("other.csv");
    std::fs::copy(&path, &other).unwrap();
    let (controller, handle, view) = setup_window(cx, vec![path, other]);
    cx.update_window(handle.into(), |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    let watched = cx.update(|cx| view.read(cx).snapshot(cx).unwrap().document_id);
    // Start, switch away and back, then stop. Use regular menu synchronization.
    for (switch, watching) in [(false, true), (true, false), (true, true), (false, false)] {
        cx.update_window(handle.into(), |_, window, cx| {
            view.update(cx, |q, cx| {
                if switch {
                    q.next_tab_action(&super::NextTab, window, cx);
                } else {
                    q.toggle_live_watch_action(&super::ToggleLiveWatch, window, cx);
                }
            });
        })
        .unwrap();
        wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
            q.snapshot(cx)
                .is_some_and(|s| s.index_done && s.live_watch.active == watching)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            assert_eq!(
                view.read(cx).snapshot(cx).unwrap().document_id == watched,
                !switch || watching
            );
            for id in ["toolbar-sort", "toolbar-cleanup", "toolbar-duplicates"] {
                assert_eq!(window.find(id).disabled() == Some(true), watching, "{id}");
            }
            // Linux reads the menu flags. macOS validates the window actions.
            let menus = gpui_kit::base::GlobalState::global(cx).app_menus();
            for label in [
                "Sort Rows…",
                "Find & Remove Duplicates…",
                "Clean Selected Columns…",
                "Insert Rows…",
                "Insert Columns…",
                "Delete Selected Rows",
                "Delete Selected Columns",
                "Move Selected Columns…",
                "Split Selected Column…",
                "Combine Selected Columns…",
                "Split File…",
                "Save",
                "Save As…",
                "Save As UTF-8…",
                "Export Filtered…",
                "Export to JSON…",
                "Reload from Disk",
                "Discard Changes",
                "Edit Selected Cell…",
                "Rename Selected Column Header…",
                "Undo",
                "Redo",
                "Live Watch",
                "Copy Selection",
                "Replace…",
                "Find…",
                "Find Next",
                "Find Previous",
            ] {
                let (disabled, action) = menus
                    .iter()
                    .flat_map(|m| &m.items)
                    .find_map(|item| match item {
                        gpui_kit::OwnedMenuItem::Action {
                            name,
                            disabled,
                            action,
                            ..
                        } if name == label => Some((*disabled, action.as_ref())),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing menu item {label}"));
                let available = !watching || matches!(label, "Live Watch" | "Copy Selection");
                assert_eq!(disabled, !available, "{label} menu flag");
                assert_eq!(
                    window.is_action_available(action, cx),
                    available,
                    "{label} action"
                );
            }
            assert_eq!(
                window.find("toolbar-find").disabled() == Some(true),
                watching
            );
            window.click("toolbar-query", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("query-bar-switch-to-find").disabled() == Some(true),
                watching
            );
            window.click("toolbar-query", cx);
            window.render_frame(cx);
            let palette = view.read(cx).command_palette.clone();
            view.update(cx, |q, cx| {
                q.open_command_palette_action(&super::OpenCommandPalette, window, cx)
            });
            palette.update(cx, |p, cx| {
                for (label, enabled) in [
                    ("Find and Replace…", !watching),
                    ("Find…", !watching),
                    ("Find Next", !watching),
                    ("Find Previous", !watching),
                    ("Sort Rows…", !watching),
                    ("Split File…", !watching),
                    ("Reload from Disk", !watching),
                    ("Export to JSON…", !watching),
                    // Neither ordinary, unmodified CSV needs a Save As copy.
                    ("Save As…", false),
                ] {
                    p.set_query_for_test(label.trim_end_matches('…'), window, cx);
                    assert!(
                        p.result_titles_for_test()
                            .contains(&(label.to_owned(), enabled)),
                        "{label} in the palette"
                    );
                }
                p.close(cx);
            });
            window.render_frame(cx);
            if watching {
                view.update(cx, |q, cx| {
                    q.sort_rows_action(&super::SortRows, window, cx);
                    q.cleanup_columns_action(&super::CleanupColumns, window, cx);
                    q.find_duplicates_action(&super::FindDuplicates, window, cx);
                    assert!(!q.editing);
                    assert!(!q.find_bar.read(cx).is_open());
                    q.replace_action(&super::ReplaceText, window, cx);
                    q.find_action(&super::FindText, window, cx);
                    q.find_next_action(&super::FindNext, window, cx);
                    q.find_previous_action(&super::FindPrevious, window, cx);
                    assert!(!q.find_bar.read(cx).is_open());
                });
                assert!(!gpui_kit::component::WindowExt::has_active_dialog(
                    window, cx
                ));
            } else if switch {
                // Leave Replace open when switching back to the watched tab.
                view.update(cx, |q, cx| {
                    q.replace_action(&super::ReplaceText, window, cx);
                    assert!(q.find_bar.read(cx).is_open());
                });
            } else {
                window.click("toolbar-sort", cx);
                assert!(gpui_kit::component::WindowExt::has_active_dialog(
                    window, cx
                ));
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn live_watch_streams_appended_rows_pauses_scroll_and_handles_rotation(cx: &mut TestAppContext) {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let csv_path = dir.path().join("live_feed.csv");
    let mut initial = String::from("id,event\n");
    for i in 1..=50 {
        initial.push_str(&format!("{i},seed-{i:03}\n"));
    }
    std::fs::write(&csv_path, &initial).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        cx.new(|_| {
            WorkbenchController::new(WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            })
        })
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![csv_path.clone()],
                    OpenOptions::default(),
                    None,
                    cx,
                )
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // Toggle Live Watch ON via the GPUI action.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_live_watch_action(&crate::menus::ToggleLiveWatch, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let snap_on = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert!(snap_on.live_watch.active);
    assert!(snap_on.live_watch.tail_follow);
    assert!(
        cx.update(|cx| controller.read(cx).hud_announcement(win_id).cloned())
            .is_some_and(|a| !a.is_alert && a.text.contains("Live Watch started")),
        "starting Live Watch must emit a quiet transition announcement"
    );

    // Pause tail-follow by jumping up to row 1 via the real navigation/scroll path, then append 20 new rows.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.row_input
                .update(cx, |input, cx| input.set_value("1", window, cx));
            q.go_to_row(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let snap_after_jump = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert!(
        !snap_after_jump.live_watch.tail_follow,
        "navigating up to row 1 while watching must pause tail-follow automatically"
    );

    let mut writer = std::fs::OpenOptions::new()
        .append(true)
        .open(&csv_path)
        .unwrap();
    for i in 51..=70 {
        writeln!(writer, "{i},stream-{i:03}").unwrap();
    }
    writer.flush().unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.total_rows == 70)
    });
    let snap_paused = cx.update(|cx| view.read(cx).snapshot(cx).unwrap());
    assert!(snap_paused.live_watch.active);
    assert!(!snap_paused.live_watch.tail_follow);
    assert_eq!(snap_paused.live_watch.appended_rows, 20);

    // Rename-rotate the file and verify the UI surfaces the Rotated alert and emits Role::Alert.
    std::fs::rename(&csv_path, dir.path().join("live_feed.csv.1")).unwrap();
    std::fs::write(&csv_path, b"id,event\n100,rotated-row\n").unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.live_watch.alert == Some(quarry_core::WatchAlert::Rotated))
    });
    assert!(
        cx.update(|cx| controller.read(cx).hud_announcement(win_id).cloned())
            .is_some_and(|a| a.is_alert && a.text.contains("rotated")),
        "rotation alert must emit a Role::Alert announcement"
    );

    // Clicking "Open New File" (ReloadFromDisk) loads the rotated replacement cleanly.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.reload_action(&crate::menus::ReloadFromDisk, window, cx);
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.total_rows == 1 && !s.source_changed)
    });
}

#[gpui_kit::test]
fn live_watch_coalesces_tail_refreshes_while_viewport_read_is_in_flight(cx: &mut TestAppContext) {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let csv_path = dir.path().join("coalesce_feed.csv");
    let mut initial = String::from("id,event\n");
    for i in 1..=50 {
        initial.push_str(&format!("{i},seed-{i:03}\n"));
    }
    std::fs::write(&csv_path, &initial).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        cx.new(|_| {
            WorkbenchController::new(WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            })
        })
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    let (_, doc_id) = cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![csv_path.clone()],
                    OpenOptions::default(),
                    None,
                    cx,
                )
            })
            .unwrap()
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // Start Live Watch with tail-follow enabled and drain the initial tail read.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_live_watch_action(&crate::menus::ToggleLiveWatch, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|cx| {
        controller
            .read(cx)
            .has_live_watch_tail_read_in_flight(doc_id)
    }));

    let mut writer = std::fs::OpenOptions::new()
        .append(true)
        .open(&csv_path)
        .unwrap();

    // Batch 1: append 10 rows and poll until the first tail refresh is queued (still in flight
    // because we do not run the GPUI background executor yet).
    for i in 51..=60 {
        writeln!(writer, "{i},stream-{i:03}").unwrap();
    }
    writer.flush().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let ready = cx.update(|cx| {
            controller.update(cx, |c, cx| {
                c.poll_background(cx);
            });
            controller
                .read(cx)
                .active_document(win_id)
                .is_some_and(|doc| doc.available_rows() >= 61)
                && controller
                    .read(cx)
                    .has_live_watch_tail_read_in_flight(doc_id)
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for first live-watch tail read to be scheduled"
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let seq_in_flight = cx
        .update(|cx| controller.read(cx).viewport_read_sequence(doc_id))
        .expect("tail read sequence must be recorded");

    // Batch 2: append 10 more rows while batch 1's viewport read is still in flight.
    // Polling must coalesce the dirty refresh rather than incrementing the sequence and
    // superseding the in-flight read.
    for i in 61..=70 {
        writeln!(writer, "{i},stream-{i:03}").unwrap();
    }
    writer.flush().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let ready = cx.update(|cx| {
            controller.update(cx, |c, cx| {
                c.poll_background(cx);
            });
            controller
                .read(cx)
                .active_document(win_id)
                .is_some_and(|doc| doc.available_rows() >= 71)
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for second append batch during in-flight tail read"
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert_eq!(
        cx.update(|cx| controller.read(cx).viewport_read_sequence(doc_id)),
        Some(seq_in_flight),
        "arriving appends during an in-flight tail read must coalesce without bumping viewport_read_seq"
    );
    assert!(
        cx.update(|cx| controller
            .read(cx)
            .has_live_watch_tail_read_in_flight(doc_id)),
        "original tail read must remain in flight until completion"
    );

    // Completing the background executor installs batch 1 and immediately dispatches and completes
    // the single coalesced follow-up read for batch 2.
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| controller.read(cx).viewport_read_sequence(doc_id)),
        Some(seq_in_flight.wrapping_add(1)),
        "completing the first tail read must dispatch exactly one coalesced follow-up read"
    );
    assert!(!cx.update(|cx| {
        controller
            .read(cx)
            .has_live_watch_tail_read_in_flight(doc_id)
    }));
    let saw_row_70 = cx.update(|cx| {
        controller
            .read(cx)
            .active_document(win_id)
            .is_some_and(|doc| {
                doc.buffered_rows.iter().any(|row| {
                    row.fields
                        .get(1)
                        .is_some_and(|v| v.as_slice() == b"stream-070")
                })
            })
    });
    assert!(
        saw_row_70,
        "coalesced follow-up tail read must install the latest appended rows into the viewport"
    );

    // Explicit navigation still supersedes an in-flight tail read immediately.
    for i in 71..=75 {
        writeln!(writer, "{i},stream-{i:03}").unwrap();
    }
    writer.flush().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let ready = cx.update(|cx| {
            controller.update(cx, |c, cx| {
                c.poll_background(cx);
            });
            controller
                .read(cx)
                .active_document(win_id)
                .is_some_and(|doc| doc.available_rows() >= 76)
                && controller
                    .read(cx)
                    .has_live_watch_tail_read_in_flight(doc_id)
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for third tail read to enter flight"
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let seq_before_nav = cx
        .update(|cx| controller.read(cx).viewport_read_sequence(doc_id))
        .unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.request_viewport_rows(win_id, 1, 20, cx);
        });
    });
    assert_eq!(
        cx.update(|cx| controller.read(cx).viewport_read_sequence(doc_id)),
        Some(seq_before_nav.wrapping_add(1)),
        "explicit navigation must immediately supersede an in-flight tail read"
    );
    assert!(!cx.update(|cx| {
        controller
            .read(cx)
            .has_live_watch_tail_read_in_flight(doc_id)
    }));
    cx.run_until_parked();
    let nav_row_1 = cx.update(|cx| {
        controller.read(cx).active_document(win_id).and_then(|doc| {
            doc.visible_row(0)
                .and_then(|(_, fields)| fields.get(1))
                .cloned()
        })
    });
    assert_eq!(
        nav_row_1.as_deref(),
        Some(b"seed-002".as_slice()),
        "superseded tail read must not overwrite rows loaded by explicit user navigation"
    );
}

#[gpui_kit::test]
fn idle_coordinator_wakes_for_filtered_edit_parks_on_duplicate_preview_and_updates_hud_on_tab_switch(
    cx: &mut TestAppContext,
) {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let path_a = dir_a.path().join("alpha.csv");
    let path_b = dir_b.path().join("beta.csv");
    std::fs::write(&path_a, "id,city\n1,Boston\n2,Boston\n3,Denver\n4,Denver\n").unwrap();
    std::fs::write(&path_b, "id,city\n10,Austin\n20,Seattle\n").unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        let entity = WorkbenchController::reset_for_test(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
        );
        WorkbenchController::start_coordinator_for_test(&entity, cx);
        entity
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // Helper that drives ONLY the real spawned GPUI coordinator loop (without manually calling
    // `poll_background` from the test) so we verify genuine wake and park transitions.
    let wait_via_coordinator =
        |cx: &mut TestAppContext, pred: &dyn Fn(&QuarryWindow, &App) -> bool| {
            for _ in 0..200 {
                cx.background_executor
                    .advance_clock(std::time::Duration::from_millis(32));
                cx.run_until_parked();
                let done = cx
                    .update_window(handle.into(), |_, window, cx| {
                        let _ = window;
                        pred(view.read(cx), cx)
                    })
                    .unwrap();
                if done {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("real GPUI coordinator did not reach expected state in time");
        };

    // Open both files in separate directories and wait for indexing to settle cleanly.
    let (id_a, id_b) = cx.update(|cx| {
        let (_, id_a) = controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![path_a.clone()],
                    OpenOptions {
                        header_mode: HeaderMode::FirstRow,
                        ..OpenOptions::default()
                    },
                    None,
                    cx,
                )
            })
            .unwrap();
        let (_, id_b) = controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![path_b.clone()],
                    OpenOptions {
                        header_mode: HeaderMode::FirstRow,
                        ..OpenOptions::default()
                    },
                    None,
                    cx,
                )
            })
            .unwrap();
        (id_a, id_b)
    });
    wait_via_coordinator(cx, &|q, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
            && !controller.read(cx).has_active_background_work()
            && controller.read(cx).is_coordinator_parked()
    });
    assert!(
        cx.update(|cx| {
            controller
                .read(cx)
                .resource_hud_targets()
                .document_dirs
                .contains(dir_b.path())
        }),
        "active tab B directory must be registered in HUD targets"
    );

    // Idle tab switch back to tab A must immediately update HUD targets to dir_a.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, id_a, cx))
            .unwrap();
    });
    assert!(
        cx.update(|cx| {
            let targets = &controller.read(cx).resource_hud_targets().document_dirs;
            targets.contains(dir_a.path()) && !targets.contains(dir_b.path())
        }),
        "idle tab switch must update HUD targets to the newly active document's directory"
    );
    let _ = id_b;

    // Wait for tab A to settle and confirm the coordinator parks cleanly.
    wait_via_coordinator(cx, &|q, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
            && !controller.read(cx).has_active_background_work()
            && controller.read(cx).is_coordinator_parked()
    });

    // Apply a filter on city == Boston (2 matching rows), wait until parked, then edit one
    // matching cell and verify the parked coordinator wakes on its own and refreshes to 1 match.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_quick_cell_filter(
                1,
                b"Boston".to_vec(),
                true,
                quarry_core::CaseSensitivity::Insensitive,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_via_coordinator(cx, &|q, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 2)
            && !controller.read(cx).has_active_background_work()
            && controller.read(cx).is_coordinator_parked()
    });

    let active_after_edit = cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.apply_cell_edit(win_id, id_a, 1, 1, "Miami".into(), cx)
            })
            .unwrap();
        controller.read(cx).has_active_background_work()
    });
    assert!(
        active_after_edit,
        "editing a cell while filtered must report active background work so a parked coordinator wakes to refresh matches"
    );
    wait_via_coordinator(cx, &|q, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 1)
            && !controller.read(cx).has_active_background_work()
            && controller.read(cx).is_coordinator_parked()
    });

    // Clear filter, run Find Duplicates preview, and verify that once the confirmation modal is
    // ready (`StructuralJob::DuplicatePreview`), the real coordinator parks without polling while
    // waiting on user confirmation.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.clear_filter_active(win_id, cx).unwrap();
            c.start_find_duplicates_active(
                win_id,
                id_a,
                quarry_core::DuplicateTarget::Columns(vec![1]),
                quarry_core::CaseSensitivity::Insensitive,
                cx,
            )
            .unwrap();
        });
    });
    wait_via_coordinator(cx, &|q, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.duplicate_preview.is_some())
            && !controller.read(cx).has_active_background_work()
            && controller.read(cx).is_coordinator_parked()
    });
    assert!(
        cx.update(|cx| {
            controller
                .read(cx)
                .active_snapshot(win_id)
                .is_some_and(|s| s.duplicate_preview.is_some())
                && !controller.read(cx).has_active_background_work()
                && controller.read(cx).is_coordinator_parked()
        }),
        "completed DuplicatePreview waiting on user confirmation must park the real coordinator"
    );
}

#[gpui_kit::test]
fn query_bar_applies_syncs_rules_isolates_tabs_and_preserves_active_filter_on_error(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path_a = dir.path().join("orders.csv");
    let path_b = dir.path().join("other.csv");
    std::fs::write(
        &path_a,
        "state,order total,code,tag\n\
         TX,25,ERR-007,d1\n\
         FL,100,ERR-042,d2\n\
         CA,50,ERR-009,d3\n\
         TX,150,ERR-099,d4\n\
         FL,10,OK-001,d5\n\
         TX,25,ERR-008,d6\n",
    )
    .unwrap();
    std::fs::write(&path_b, "region,score\nwest,10\neast,20\n").unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    let (id_a, id_b) = cx.update(|cx| {
        let (_, a) = controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![path_a.clone()],
                    OpenOptions {
                        header_mode: HeaderMode::FirstRow,
                        ..OpenOptions::default()
                    },
                    None,
                    cx,
                )
            })
            .unwrap();
        let (_, b) = controller
            .update(cx, |c, cx| {
                c.open_paths(
                    win_id,
                    vec![path_b.clone()],
                    OpenOptions {
                        header_mode: HeaderMode::FirstRow,
                        ..OpenOptions::default()
                    },
                    None,
                    cx,
                )
            })
            .unwrap();
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, a, cx))
            .unwrap();
        (a, b)
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == id_a && s.index_done && s.total_rows == 6)
    });

    // Open Query Bar, switch to Enter-to-apply, type a compound expression, and apply.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_query_bar_action(&super::menus::ToggleQueryBar, window, cx);
            assert!(q.query_bar.read(cx).is_open());
            assert!(
                q.query_bar.read(cx).live_mode_for_test(),
                "small files (<= 10 MiB) default to live mode enabled"
            );
            q.query_bar.update(cx, |bar, cx| {
                bar.set_live_mode_for_test(false, window, cx);
                bar.set_match_case_for_test(true, cx);
                bar.set_expression_for_test(
                    "state == \"TX\" OR state == \"FL\" AND [order total] >= 10 AND [order total] <= 100 AND code =~ /^ERR-\\d+$/ AND #4 != \"d6\"",
                    window,
                    cx,
                );
                assert!(bar.parse_error_for_test().is_none());
                bar.apply_now(cx);
            });
        });
    })
    .unwrap();

    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 2)
    });

    // Verify canonical expression synced back to Query Bar AND two-way sync populated Filters rules
    // (including Between folding and Matches regex operator).
    cx.update(|cx| {
        let q = view.read(cx);
        let text = q.query_bar.read(cx).text_for_test(cx);
        assert_eq!(
            text,
            "state == \"TX\" OR state == \"FL\" AND [order total] BETWEEN 10 AND 100 AND code =~ \"^ERR-\\\\d+$\" AND tag != \"d6\""
        );
        let synced = q.panels.read(cx).synced_query_for_test(cx);
        assert_eq!(synced.predicates.len(), 5);
        assert_eq!(
            synced.predicates[2].operator,
            quarry_core::FilterOperator::Between
        );
        assert_eq!(
            synced.predicates[3].operator,
            quarry_core::FilterOperator::Regex
        );
        assert_eq!(
            synced.case_sensitivity,
            quarry_core::CaseSensitivity::Sensitive
        );
    });

    // Typing an unrepresentable expression (cross-column OR) shows inline diagnostic WITHOUT
    // disturbing the 2 active filtered rows.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |bar, cx| {
                bar.set_expression_for_test("state == \"TX\" OR [order total] > 10", window, cx);
                let err = bar
                    .parse_error_for_test()
                    .expect("cross-column OR must report inline diagnostic");
                assert!(err.message.contains("same column"));
                bar.apply_now(cx);
            });
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 2)
    });

    // Switching to Tab B isolates Query Bar draft/errors; switching back restores Tab A's draft.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, id_b, cx))
            .unwrap();
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == id_b && s.index_done && s.total_rows == 2)
    });
    cx.update(|cx| {
        let bar = view.read(cx).query_bar.read(cx);
        assert_eq!(bar.text_for_test(cx), "");
        assert!(bar.parse_error_for_test().is_none());
    });

    // Applying a filter on Tab B via controller syncs canonical expression into Query Bar.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.start_filter_active(
                win_id,
                quarry_core::FilterQuery::single(
                    0,
                    quarry_core::FilterOperator::Equals,
                    b"west".to_vec(),
                ),
                cx,
            )
            .unwrap();
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.document_id == id_b && s.filter_active && s.filter_done && s.available_rows == 1
        })
    });
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).query_bar.read(cx).text_for_test(cx),
            "region == \"west\""
        );
    });

    // Switch back to Tab A: its in-progress invalid draft is preserved, and Clear restores all 6 rows.
    cx.update(|cx| {
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, id_a, cx))
            .unwrap();
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == id_a && s.filter_active && s.available_rows == 2)
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            assert!(q.query_bar.read(cx).parse_error_for_test().is_some());
            q.query_bar.update(cx, |bar, cx| bar.clear_now(window, cx));
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == id_a && !s.filter_active && s.available_rows == 6)
    });
    cx.update(|cx| {
        let q = view.read(cx);
        assert_eq!(q.query_bar.read(cx).text_for_test(cx), "");
        assert!(q.query_bar.read(cx).parse_error_for_test().is_none());
    });

    // Header rename updates canonical expression in Query Bar AND Filters column labels without
    // wiping active rules.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |bar, cx| {
                bar.set_expression_for_test("state == \"TX\"", window, cx);
                bar.apply_now(cx);
            });
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.document_id == id_a && s.filter_active && s.filter_done && s.available_rows == 3
        })
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).unwrap();
            doc.begin_header_edit(0);
            doc.header_edit.as_mut().unwrap().draft = "province".into();
            doc.commit_edits();
            cx.notify();
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.query_bar.read(cx).text_for_test(cx) == "province == \"TX\""
    });
    cx.update(|cx| {
        let synced = view.read(cx).panels.read(cx).synced_query_for_test(cx);
        assert_eq!(synced.predicates.len(), 1);
        assert_eq!(synced.predicates[0].value, b"TX");
    });

    // Cell edit automatic rescan must NOT overwrite an unapplied dirty draft in the Query Bar.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |bar, cx| {
                bar.set_expression_for_test("province == \"FL\"", window, cx);
            });
        });
    })
    .unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).unwrap();
            doc.begin_cell_edit(1, 0, b"TX".to_vec()).unwrap();
            doc.cell_edit.as_mut().unwrap().draft = "NY".into();
            doc.commit_edits();
            cx.notify();
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 2)
    });
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).query_bar.read(cx).text_for_test(cx),
            "province == \"FL\"",
            "automatic cell-edit filter refresh must preserve an unapplied Query Bar draft"
        );
    });

    // Non-UTF-8 predicate applied via Query Bar clears stale Filters rules and shows the notice.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |bar, cx| {
                bar.set_expression_for_test("province == \"\\xff\"", window, cx);
                bar.apply_now(cx);
            });
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 0)
    });
    cx.update(|cx| {
        let panels = view.read(cx).panels.read(cx);
        assert!(panels.has_non_utf8_query_notice_for_test());
        assert!(
            panels.synced_query_for_test(cx).predicates[0]
                .value
                .is_empty()
        );
    });

    // External query exceeding expression printer limits clears stale input text, retains the
    // omission warning, and does not clear the active filter on bare Enter (`apply_now`).
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.start_filter_active(
                win_id,
                quarry_core::FilterQuery::single(
                    0,
                    quarry_core::FilterOperator::Equals,
                    vec![b'x'; quarry_core::MAX_FILTER_EXPR_BYTES + 1],
                ),
                cx,
            )
            .unwrap();
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done)
            && q.query_bar
                .read(cx)
                .print_omitted_reason_for_test()
                .is_some()
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            assert_eq!(q.query_bar.read(cx).text_for_test(cx), "");
            q.query_bar.update(cx, |bar, cx| {
                bar.apply_now(cx);
                // Toggling Live on while the active filter expression is omitted must preserve
                // the omission notice and must NOT schedule an empty-input Clear.
                bar.set_live_mode_for_test(true, window, cx);
            });
        });
    })
    .unwrap();
    cx.background_executor
        .advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            view.read(cx).snapshot(cx).is_some_and(|s| s.filter_active),
            "pressing Enter or enabling Live on an omitted expression must not clear active filter"
        );
        assert!(
            view.read(cx)
                .query_bar
                .read(cx)
                .print_omitted_reason_for_test()
                .is_some(),
            "enabling Live must preserve the omission notice"
        );
    });

    // Live debounce mode supersedes an earlier draft within 180ms and applies the final valid
    // expression automatically once the debounce timer elapses without pressing Enter.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |bar, cx| {
                bar.set_live_mode_for_test(true, window, cx);
                bar.set_expression_for_test("province == \"FL\"", window, cx);
            });
        });
    })
    .unwrap();
    cx.background_executor
        .advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |bar, cx| {
                bar.set_expression_for_test("province == \"CA\"", window, cx);
            });
        });
    })
    .unwrap();
    cx.background_executor
        .advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.filter_active
                && s.filter_done
                && s.available_rows == 1
                && q.query_bar.read(cx).text_for_test(cx) == "province == \"CA\""
        })
    });

    // Close Tab B and verify its draft entry is pruned from QueryBar (leaving only Tab A).
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).query_bar.read(cx).tab_draft_count_for_test(),
            2
        );
        let _ = controller.update(cx, |c, cx| c.request_close_tab(win_id, id_b, false, cx));
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.query_bar.read(cx).tab_draft_count_for_test() == 1
    });

    // Closing Query Bar via toggle/Escape hides it cleanly.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |bar, cx| bar.close(cx));
            assert!(!q.query_bar.read(cx).is_open());
            // Verify clear_now on open bar works cleanly too.
            q.toggle_query_bar_action(&super::menus::ToggleQueryBar, window, cx);
            assert!(q.query_bar.read(cx).is_open());
            q.query_bar.update(cx, |bar, cx| bar.clear_now(window, cx));
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.filter_active)
    });
}

fn setup_window(
    cx: &mut TestAppContext,
    paths: Vec<std::path::PathBuf>,
) -> (
    Entity<WorkbenchController>,
    WindowHandle<Root>,
    Entity<QuarryWindow>,
) {
    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(paths, OpenOptions::default(), None, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    (controller, win, view)
}

#[gpui_kit::test]
fn native_arrow_cursor_navigation_across_filtered_rows_and_shown_columns(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nav.csv");
    let mut csv = String::from("id,hidden_col,state,amount,note\n");
    for row in 1..=12 {
        let state = if row % 4 == 0 { "TX" } else { "NY" };
        csv.push_str(&format!("{row},skip{row},{state},{},row-{row}\n", row * 10));
    }
    std::fs::write(&path, csv).unwrap();

    let (controller, win, view) = setup_window(cx, vec![path]);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.available_rows == 12)
    });

    // Hide source column 1 (`hidden_col`) so shown columns are [0, 2, 3, 4].
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.set_active_shown_columns(win_id, vec![0, 2, 3, 4], cx);
        });
        view.update(cx, |q, cx| {
            q.sync_from_controller(window, cx);
            q.table.focus_handle(cx).focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    let dispatch_grid_key = |cx: &mut TestAppContext, key: &str, mods: Modifiers| {
        cx.dispatch_keystroke(
            win.into(),
            Keystroke {
                modifiers: mods,
                key: key.to_owned(),
                key_char: None,
            },
        );
        cx.run_until_parked();
        cx.update_window(win.into(), |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
    };

    // First down initializes cursor at display (0, 0) -> table cell (0, 1), source col 0 (`id`).
    dispatch_grid_key(cx, "down", Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
        assert_eq!(
            controller.read(cx).active_cursor(win_id),
            Some(quarry_workbench::CellCoord::new(1, 0))
        );
    });

    // Right skips hidden column 1 and lands on source column 2 (`state`), table col 2.
    dispatch_grid_key(cx, "right", Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 2)));
        assert_eq!(
            controller.read(cx).active_cursor(win_id),
            Some(quarry_workbench::CellCoord::new(1, 2))
        );
    });

    // End jumps to last shown column (`note`, source col 4, table col 4); Home returns to col 0.
    dispatch_grid_key(cx, "end", Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 4)));
        assert_eq!(
            controller.read(cx).active_cursor(win_id),
            Some(quarry_workbench::CellCoord::new(1, 4))
        );
    });
    dispatch_grid_key(cx, "home", Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
    });

    // Up/Left at (0, 1) clamp cleanly without wrapping or entering gutter column 0.
    dispatch_grid_key(cx, "up", Modifiers::default());
    dispatch_grid_key(cx, "left", Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
    });

    // Primary+Down jumps to last row (row 11); Primary+Up returns to row 0.
    #[cfg(target_os = "macos")]
    let primary_mods = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    #[cfg(not(target_os = "macos"))]
    let primary_mods = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    dispatch_grid_key(cx, "down", primary_mods);
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((11, 1)));
    });
    dispatch_grid_key(cx, "up", primary_mods);
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
    });

    // PageDown & PageUp step across rows cleanly.
    dispatch_grid_key(cx, "pagedown", Modifiers::default());
    cx.update(|cx| {
        let (r, c) = view.read(cx).table.read(cx).selected_cell().unwrap();
        assert!(r > 0 && r <= 11);
        assert_eq!(c, 1);
    });
    dispatch_grid_key(cx, "pageup", Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
    });

    // Apply a filter matching 3 rows (`state == "TX"`) and verify arrow cursor stays within filtered rows.
    let query = quarry_core::FilterQuery {
        predicates: vec![quarry_core::FilterPredicate {
            column: 2,
            operator: quarry_core::FilterOperator::Equals,
            upper_bound: None,
            value: b"TX".to_vec(),
        }],
        case_sensitivity: quarry_core::CaseSensitivity::Sensitive,
    };
    cx.update_window(win.into(), |_, window, cx| {
        let _ = controller.update(cx, |c, cx| c.start_filter_active(win_id, query, cx));
        view.update(cx, |q, cx| q.table.focus_handle(cx).focus(window, cx));
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 3)
    });
    dispatch_grid_key(cx, "down", primary_mods);
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((2, 1)));
    });
}

#[gpui_kit::test]
fn opt_in_vim_motions_gg_timeout_input_isolation_and_voiceover_non_conflict(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vim.csv");
    std::fs::write(
        &path,
        "id,name,city\n1,alpha,Austin\n2,beta,Boston\n3,alpha,Chicago\n4,delta,Denver\n",
    )
    .unwrap();
    let pref_path = dir.path().join("vim-motions-preference");

    let (controller, win, view) = setup_window(cx, vec![path]);
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.available_rows == 4)
    });

    // Attach temp preference file and verify Vim motions are OFF by default.
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, _| {
            c.set_vim_prefs_for_test(quarry_workbench::VimMotionPreferences::load(Some(
                pref_path.clone(),
            )));
        });
        view.update(cx, |q, cx| {
            q.table.focus_handle(cx).focus(window, cx);
            q.apply_display_cursor(1, 0, false, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(!controller.read(cx).vim_motions_enabled()));

    let send_grid =
        |cx: &mut TestAppContext, key: &str, key_char: Option<&str>, mods: Modifiers| {
            cx.update_window(win.into(), |_, window, cx| {
                view.update(cx, |q, cx| {
                    let event = KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: mods,
                            key: key.to_owned(),
                            key_char: key_char.map(str::to_owned),
                        },
                        is_held: false,
                        prefer_character_input: false,
                    };
                    q.handle_grid_key_down(&event, window, cx);
                });
            })
            .unwrap();
            cx.run_until_parked();
        };

    // With Vim off, `j` and `l` do not move selection.
    send_grid(cx, "j", Some("j"), Modifiers::default());
    send_grid(cx, "l", Some("l"), Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((1, 1)));
    });

    // Enable Vim motions and confirm persistence on disk.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_vim_motions_action(&super::menus::ToggleVimMotions, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(controller.read(cx).vim_motions_enabled()));
    assert!(quarry_workbench::VimMotionPreferences::load(Some(pref_path)).enabled);

    // hjkl, $, 0, G, gg with pending `g…` timeout.
    send_grid(cx, "j", Some("j"), Modifiers::default());
    send_grid(cx, "l", Some("l"), Modifiers::default());
    cx.update(|cx| assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((2, 2))));

    send_grid(cx, "k", Some("k"), Modifiers::default());
    send_grid(cx, "h", Some("h"), Modifiers::default());
    cx.update(|cx| assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((1, 1))));

    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    send_grid(cx, "4", Some("$"), shift);
    cx.update(|cx| assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((1, 3))));
    send_grid(cx, "0", Some("0"), Modifiers::default());
    cx.update(|cx| assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((1, 1))));
    send_grid(cx, "g", Some("G"), shift);
    cx.update(|cx| assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((3, 1))));

    // Single `g` shows pending indicator `g…` and expires after VIM_GG_TIMEOUT.
    send_grid(cx, "g", Some("g"), Modifiers::default());
    cx.update(|cx| assert_eq!(view.read(cx).vim_state.pending_indicator(), Some("g…")));
    cx.background_executor
        .advance_clock(quarry_workbench::VIM_GG_TIMEOUT + Duration::from_millis(20));
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).vim_state.pending_indicator(), None);
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((3, 1)));
    });

    // `gg` within timeout jumps to row 0 and clears pending indicator.
    send_grid(cx, "g", Some("g"), Modifiers::default());
    send_grid(cx, "g", Some("g"), Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).vim_state.pending_indicator(), None);
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
    });

    // VoiceOver Quick Nav chord (`Ctrl+Option`) must never move cursor.
    let vo_mods = Modifiers {
        control: true,
        alt: true,
        ..Modifiers::default()
    };
    send_grid(cx, "j", Some("j"), vo_mods);
    send_grid(cx, "/", Some("/"), vo_mods);
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
        assert!(!view.read(cx).query_bar.read(cx).is_open());
    });

    // `n` / `N` jump to next/previous Find match from focused grid when Find query is set.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.find_bar.update(cx, |bar, cx| {
                bar.set_query_for_test("alpha", window, cx);
            });
            q.table.focus_handle(cx).focus(window, cx);
        });
    })
    .unwrap();
    send_grid(cx, "n", Some("n"), Modifiers::default());
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.search_running)
            && q.table.read(cx).selected_cell() == Some((0, 2))
    });
    send_grid(cx, "n", Some("n"), Modifiers::default());
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.search_running)
            && q.table.read(cx).selected_cell() == Some((2, 2))
    });
    send_grid(cx, "n", Some("N"), shift);
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.search_running)
            && q.table.read(cx).selected_cell() == Some((0, 2))
    });

    // When a text input (`FindBar`) is focused, grid Vim motions & `/` do NOT fire.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.find_action(&super::menus::FindText, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    send_grid(cx, "j", Some("j"), Modifiers::default());
    send_grid(cx, "/", Some("/"), Modifiers::default());
    cx.update(|cx| {
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 2)));
        assert!(!view.read(cx).query_bar.read(cx).is_open());
    });
}

#[gpui_kit::test]
fn slash_quick_filter_and_find_filter_toggle(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quick.csv");
    std::fs::write(&path, "id,state\n1,TX\n2,CA\n").unwrap();

    let (controller, win, view) = setup_window(cx, vec![path]);
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.available_rows == 2)
    });

    // `/` on focused grid opens Quick Filter (Query Bar).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.table.focus_handle(cx).focus(window, cx);
            let event = KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers::default(),
                    key: "/".into(),
                    key_char: Some("/".into()),
                },
                is_held: false,
                prefer_character_input: false,
            };
            q.handle_grid_key_down(&event, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(view.read(cx).query_bar.read(cx).is_open());
        assert!(!view.read(cx).find_bar.read(cx).is_open());
    });

    // Explicit toggle from Query Bar -> Find Bar and back -> Query Bar.
    cx.update_window(win.into(), |_, _, cx| {
        view.update(cx, |q, cx| {
            q.query_bar.update(cx, |_, cx| {
                cx.emit(super::query_bar::QueryBarEvent::SwitchToFind)
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(!view.read(cx).query_bar.read(cx).is_open());
        assert!(view.read(cx).find_bar.read(cx).is_open());
    });

    cx.update_window(win.into(), |_, _, cx| {
        view.update(cx, |q, cx| {
            q.find_bar.update(cx, |_, cx| {
                cx.emit(super::find_bar::FindBarEvent::SwitchToFilter)
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(view.read(cx).query_bar.read(cx).is_open());
        assert!(!view.read(cx).find_bar.read(cx).is_open());
    });
}

#[gpui_kit::test]
fn command_palette_captured_target_and_hash_column_jump_unhide_center(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path_a = dir.path().join("wide.csv");
    let path_b = dir.path().join("other.csv");
    std::fs::write(
        &path_a,
        "id,amount,c3,c4,c5,c6,c7,c8,c9,amount,c11,c12\n\
         1,10,101,102,103,104,105,106,107,999,111,112\n\
         2,20,201,202,203,204,205,206,207,888,211,212\n\
         3,30,301,302,303,304,305,306,307,777,311,312\n\
         4,40,401,402,403,404,405,406,407,666,411,412\n",
    )
    .unwrap();
    std::fs::write(&path_b, "k,v\n1,one\n").unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path_a, path_b],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    let win_id = cx.update(|cx| view.read(cx).window_id);
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // Switch to Tab A (`wide.csv`) and hide duplicate column #10 (source_col 9).
    let (id_a, id_b) = cx.update(|cx| {
        let tabs = controller.read(cx).tabs_for_window(win_id);
        (tabs[0].id, tabs[1].id)
    });
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.activate_tab(win_id, id_a, cx).unwrap();
            c.set_active_shown_columns(win_id, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11], cx);
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == id_a && s.index_done && s.shown_columns.len() == 11)
    });

    // Open Command Palette (`Cmd/Ctrl+K`), verify fuzzy match `"vim"` routes via CommandId.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_command_palette_action(&super::menus::OpenCommandPalette, window, cx);
            assert!(q.command_palette.read(cx).is_open());
            assert_eq!(q.command_palette.read(cx).captured_document(), Some(id_a));
            q.command_palette.update(cx, |p, cx| {
                p.set_query_for_test("vim", window, cx);
                p.activate_selected(cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(!view.read(cx).command_palette.read(cx).is_open());
        assert!(controller.read(cx).vim_motions_enabled());
    });

    // Open palette in `#` mode for Tab A: `#amount` distinguishes both #2 and hidden #10.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_command_palette_action(&super::menus::OpenCommandPalette, window, cx);
            q.command_palette.update(cx, |p, cx| {
                p.set_query_for_test("#amount", window, cx);
                let titles = p.result_titles_for_test();
                assert_eq!(titles.len(), 2);
                assert!(titles[0].0.contains("#2: amount"));
                assert!(titles[1].0.contains("#10: amount"));
                // Jump directly to hidden `#10`.
                p.set_query_for_test("#10", window, cx);
                p.activate_selected(cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();

    // Column #10 (source col 9) is now auto-shown, selected, and horizontal scroll moved to center it.
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        let snap = view.read(cx).snapshot(cx).unwrap();
        assert!(snap.shown_columns.contains(&9));
        let expected_table_col = snap.shown_columns.iter().position(|&c| c == 9).unwrap() + 1;
        let table = view.read(cx).table.read(cx);
        assert_eq!(table.selected_cell(), Some((0, expected_table_col)));
        let viewport_width = table.horizontal_scroll_handle.bounds().size.width;
        assert!(
            f32::from(viewport_width) > 0.0,
            "rendered table viewport width must be positive"
        );
        let expected_x = table
            .delegate()
            .horizontal_center_offset_for_col(expected_table_col, viewport_width, cx)
            .unwrap();
        let actual_x = table.horizontal_scroll_handle.offset().x;
        assert!(
            f32::from(actual_x) < 0.0,
            "wide column #10 should scroll horizontally left (got actual_x={actual_x:?})"
        );
        assert!(
            (f32::from(actual_x) - f32::from(expected_x)).abs() < 1.0,
            "actual horizontal scroll {actual_x:?} must match centered offset {expected_x:?}"
        );
    })
    .unwrap();

    // `Cmd/Ctrl+L` Go to Row or Column jumps to Row 4.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.go_to_row_or_column_action(&super::menus::GoToRowOrColumn, window, cx);
            q.command_palette.update(cx, |p, cx| {
                p.set_query_for_test("4", window, cx);
                p.activate_selected(cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).table.read(cx).selected_cell().map(|(r, _)| r),
            Some(3)
        );
    });

    // Captured `(WindowId, DocumentId)` safety: palette opened on Tab A refuses a stale
    // document-scoped command after switching active tab to Tab B.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_command_palette_action(&super::menus::OpenCommandPalette, window, cx);
            assert_eq!(q.command_palette.read(cx).captured_document(), Some(id_a));
        });
        controller
            .update(cx, |c, cx| c.activate_tab(win_id, id_b, cx))
            .unwrap();
        view.update(cx, |q, cx| {
            q.sync_from_controller(window, cx);
            q.execute_palette_command(
                win_id,
                Some(id_a),
                quarry_workbench::CommandId::ToggleQueryBar,
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            !view.read(cx).query_bar.read(cx).is_open(),
            "stale captured doc command must not execute against newly switched Tab B"
        );
    });
}

#[gpui_kit::test]
fn explicit_tab_contract_outside_and_inside_edit_mode(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tab_contract.csv");
    std::fs::write(&path, "a,b,c\n1,2,3\n4,5,6\n").unwrap();

    let (controller, win, view) = setup_window(cx, vec![path]);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.available_rows == 2)
    });

    // Outside edit mode: focusing the grid and pressing Tab moves focus OUT of the grid.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.table.focus_handle(cx).focus(window, cx);
            q.apply_display_cursor(0, 0, false, window, cx);
            assert!(q.table.focus_handle(cx).is_focused(window));
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "tab".into(),
            key_char: None,
        },
    );
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        let grid_still_focused = view.read(cx).table.focus_handle(cx).is_focused(window);
        assert!(
            !grid_still_focused,
            "Tab outside edit mode must move focus out of the grid for accessibility"
        );
        // Selection did not jump to column 2 while leaving the grid.
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
    })
    .unwrap();

    // Inside edit mode: Tab commits the edit and moves one cell right to (0, 2).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.edit_cell(0, 1, window, cx);
            assert!(q.editing);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "9".into(),
            key_char: Some("9".into()),
        },
    );
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "tab".into(),
            key_char: None,
        },
    );
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(
            !view.read(cx).editing,
            "Tab inside edit mode must commit and close editor"
        );
        assert_eq!(
            view.read(cx).table.read(cx).selected_cell(),
            Some((0, 2)),
            "Tab inside edit mode must move one cell right"
        );
        let edited = controller
            .read(cx)
            .active_document(win_id)
            .and_then(|d| d.effective_cell(1, 0))
            .map(|b| String::from_utf8_lossy(b).into_owned());
        assert_eq!(edited.as_deref(), Some("91"));
    });

    // Shift+Tab inside edit mode on (0, 2) commits and moves one cell left back to (0, 1).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.edit_cell(0, 2, window, cx);
            assert!(q.editing);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "8".into(),
            key_char: Some("8".into()),
        },
    );
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
            key: "tab".into(),
            key_char: None,
        },
    );
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(!view.read(cx).editing);
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 1)));
        let edited = controller
            .read(cx)
            .active_document(win_id)
            .and_then(|d| d.effective_cell(1, 1))
            .map(|b| String::from_utf8_lossy(b).into_owned());
        assert_eq!(edited.as_deref(), Some("82"));
    });

    // Filtered edit + Tab: committing a cell edit while a filter is active queues an async
    // filter refresh; once the refreshed rows arrive, the cursor still advances one cell right.
    let filter_query = quarry_core::FilterQuery {
        predicates: vec![quarry_core::FilterPredicate {
            column: 2,
            operator: quarry_core::FilterOperator::Equals,
            upper_bound: None,
            value: b"3".to_vec(),
        }],
        case_sensitivity: quarry_core::CaseSensitivity::Sensitive,
    };
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.start_filter_active(win_id, filter_query, cx).unwrap();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 1)
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.edit_cell(0, 1, window, cx);
            assert!(q.editing);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "7".into(),
            key_char: Some("7".into()),
        },
    );
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "tab".into(),
            key_char: None,
        },
    );
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        !q.editing
            && q.pending_tab_advance_after_filter.is_none()
            && q.snapshot(cx)
                .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 1)
            && q.table.read(cx).selected_cell() == Some((0, 2))
    });
    cx.update(|cx| {
        let edited = controller
            .read(cx)
            .active_document(win_id)
            .and_then(|d| d.effective_cell(1, 0))
            .map(|b| String::from_utf8_lossy(b).into_owned());
        assert_eq!(edited.as_deref(), Some("791"));
    });
}

#[gpui_kit::test]
fn astra_review_regressions_stale_copy_deep_jump_tab_cursor_and_palette_scroll(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path_a = dir.path().join("tab_a.csv");
    let path_b = dir.path().join("tab_b.csv");
    let mut csv_a = String::from("id,tag,val\n");
    for i in 1..=120 {
        // Only even rows through source row 118 match (59 matches total), keeping the final
        // filtered display row (58) strictly distinct from its physical source row (118).
        let tag = if i % 2 == 0 && i <= 118 {
            "KEEP"
        } else {
            "DROP"
        };
        csv_a.push_str(&format!("{i},{tag},from_tab_a_{i}\n"));
    }
    std::fs::write(&path_a, csv_a).unwrap();
    std::fs::write(
        &path_b,
        "id,val\n1,from_tab_b_1\n2,from_tab_b_2\n3,from_tab_b_3\n",
    )
    .unwrap();

    // 1. Empty window palette (`captured_doc = None`) must NOT acquire a subsequently opened tab.
    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    cx.update_window(win.into(), |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        view.update(cx, |q, cx| {
            q.open_command_palette_action(&super::menus::OpenCommandPalette, window, cx);
            assert_eq!(q.command_palette.read(cx).captured_document(), None);
            q.open_paths_direct(
                vec![path_a.clone(), path_b.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    let (id_a, id_b) = cx.update(|cx| {
        let tabs = controller.read(cx).tabs_for_window(win_id);
        (tabs[0].id, tabs[1].id)
    });

    // Execute Copy from the empty-window capture (`None`) while Tab B is now active: must be rejected.
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.activate_tab(win_id, id_b, cx).unwrap();
        });
        view.update(cx, |q, cx| {
            q.sync_from_controller(window, cx);
            q.apply_display_cursor(0, 1, false, window, cx);
            q.execute_palette_command(win_id, None, quarry_workbench::CommandId::Copy, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()),
            Some("sentinel".into()),
            "palette opened on empty window must not copy from a subsequently opened tab"
        );
    });

    // 2. Stale Copy captured on Tab A must NOT copy Tab B's selection after tab switch.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.execute_palette_command(
                win_id,
                Some(id_a),
                quarry_workbench::CommandId::Copy,
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()),
            Some("sentinel".into()),
            "stale Tab A palette Copy must not copy Tab B's cell"
        );
    });

    // 3. Per-tab cursor isolation: set row 50 col 2 on Tab A, row 2 col 1 on Tab B, switch both ways.
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.activate_tab(win_id, id_a, cx).unwrap();
        });
        view.update(cx, |q, cx| {
            q.sync_from_controller(window, cx);
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.document_id == id_a && s.index_done && s.available_rows == 120)
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(50, 2, false, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    // Switch to Tab B (cursor was at row 0, col 1 -> table cell (0, 2)); verify Tab B does NOT inherit row 50.
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.activate_tab(win_id, id_b, cx).unwrap();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).table.read(cx).selected_cell(),
            Some((0, 2)),
            "switching to Tab B must restore Tab B's cursor instead of inheriting Tab A's row 50"
        );
    });
    // Switch back to Tab A; verify Tab A's row 50 col 2 (table col 3) is restored.
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.activate_tab(win_id, id_a, cx).unwrap();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).table.read(cx).selected_cell(),
            Some((50, 3)),
            "switching back to Tab A must restore Tab A's cursor at row 50"
        );
    });

    // 4. Deep jump beyond loaded 40-row buffer (unfiltered): jump to last row (row 120, source row 120)
    //    and toggle bookmark; verify exact physical last row receives the bookmark.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.move_grid_cursor(quarry_workbench::CursorMotion::DocEnd, window, cx);
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.table.read(cx).selected_cell() == Some((119, 3))
            && controller.read(cx).active_cursor(win_id)
                == Some(quarry_workbench::CellCoord::new(120, 2))
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_bookmark_action(&super::menus::ToggleBookmark, window, cx);
        });
    })
    .unwrap();
    cx.update(|cx| {
        let doc = controller.read(cx).active_document(win_id).unwrap();
        assert!(
            doc.bookmarks.contains_row(120),
            "bookmark after unfiltered DocEnd must target physical row 120, not viewport row 1"
        );
    });

    // 5. Deep jump beyond loaded filter buffer: filter 59 nonconsecutive matching rows
    //    (even rows 2..=118), jump to DocEnd (display row 58 -> physical source row 118),
    //    verify ToggleBookmark while pending does NOT bookmark the stale row, wait for async
    //    filter read, then toggle bookmark and verify physical row 118 is bookmarked!
    let query = quarry_core::FilterQuery {
        predicates: vec![quarry_core::FilterPredicate {
            column: 1,
            operator: quarry_core::FilterOperator::Equals,
            upper_bound: None,
            value: b"KEEP".to_vec(),
        }],
        case_sensitivity: quarry_core::CaseSensitivity::Sensitive,
    };
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.start_filter_active(win_id, query, cx).unwrap();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 59)
    });
    // Select display row 0 (physical source row 2) first, then jump to DocEnd (display row 58).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(0, 1, false, window, cx);
            q.move_grid_cursor(quarry_workbench::CursorMotion::DocEnd, window, cx);
            // If the jump is still pending, ToggleBookmark must not bookmark stale row 2.
            if q.pending_display_cursor.is_some() {
                q.toggle_bookmark_action(&super::menus::ToggleBookmark, window, cx);
                let doc = controller.read(cx).active_document(win_id).unwrap();
                assert!(
                    !doc.bookmarks.contains_row(2),
                    "ToggleBookmark while filtered jump is pending must not bookmark the old row"
                );
            }
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.table.read(cx).selected_cell().map(|(r, _)| r) == Some(58)
            && q.pending_display_cursor.is_none()
            && controller
                .read(cx)
                .active_cursor(win_id)
                .is_some_and(|c| c.row == 118)
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.toggle_bookmark_action(&super::menus::ToggleBookmark, window, cx);
        });
    })
    .unwrap();
    cx.update(|cx| {
        let doc = controller.read(cx).active_document(win_id).unwrap();
        assert!(
            doc.bookmarks.contains_row(118),
            "bookmark after filtered DocEnd beyond buffer must target physical row 118"
        );
    });
    // Clear filter before testing Find Next focus preservation.
    cx.update_window(win.into(), |_, window, cx| {
        let _ = controller.update(cx, |c, cx| c.clear_filter_active(win_id, cx));
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.filter_active)
    });

    // 6. Command Palette wrap-around Up scrolls the selected last item into view, and
    //    choosing Find Next from a fresh palette keeps focus in the Find input (not stolen by grid).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_command_palette_action(&super::menus::OpenCommandPalette, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.command_palette.update(cx, |p, cx| {
                let total = p.result_titles_for_test().len();
                assert!(total > 20);
                p.move_selection(-1, cx);
                assert_eq!(p.selected_index_for_test(), total - 1);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        let offset_y = view
            .read(cx)
            .command_palette
            .read(cx)
            .scroll_offset_y_for_test();
        assert!(
            offset_y < 0.0,
            "wrapping Up to last palette item must scroll the list (got offset_y={offset_y})"
        );
        view.update(cx, |q, cx| {
            q.command_palette.update(cx, |p, cx| {
                p.set_query_for_test("find next", window, cx);
                p.activate_selected(cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).find_bar.read(cx).is_open());
        assert!(
            !view.read(cx).table.focus_handle(cx).is_focused(window),
            "Find Next opened from fresh palette must keep focus in Find bar, not restore grid focus"
        );
    })
    .unwrap();

    // 7. Mouse row-gutter selection and deselection keep `doc.cursor` in sync so the next
    //    arrow/Vim motion starts from the newly selected row (or resets when deselected).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.find_bar.update(cx, |bar, cx| bar.close_silent(cx));
            q.apply_display_cursor(0, 1, false, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            // Source row 6 corresponds to display row 5 (header is row 0).
            c.select_row_active(win_id, 6, false, false, cx);
        });
        view.update(cx, |q, cx| {
            q.table.update(cx, |table, cx| {
                table.delegate().record_gutter_mouse_selection(5);
                table.set_selected_cell(5, 0, cx);
            });
            q.move_grid_cursor(quarry_workbench::CursorMotion::Down, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).table.read(cx).selected_cell(),
            Some((6, 2)),
            "Down after mouse-clicking row 5 gutter must step to display row 6, not from old cell (0, 2)"
        );
    });

    // Clicking the same row's gutter again deselects it and clears `doc.cursor` so the next
    // arrow motion starts fresh from (0, 1) rather than resurrecting the stale selection.
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.select_row_active(win_id, 6, false, false, cx);
            c.select_row_active(win_id, 6, false, false, cx);
        });
        view.update(cx, |q, cx| {
            q.table.update(cx, |table, cx| {
                table.delegate().record_gutter_mouse_selection(5);
                table.set_selected_cell(5, 0, cx);
            });
            assert_eq!(controller.read(cx).active_cursor(win_id), None);
            q.move_grid_cursor(quarry_workbench::CursorMotion::Down, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).table.read(cx).selected_cell(),
            Some((0, 1)),
            "Down after deselecting a gutter row must start fresh at (0, 1)"
        );
    });

    // 8. Switching tabs preserves both whole-row selection (selected_rows + GridSelection::Row)
    //    and column selection (selected_columns) without queued TableEvent delivery clearing them.
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.select_row_active(win_id, 4, false, false, cx);
            c.activate_tab(win_id, id_b, cx).unwrap();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        controller.update(cx, |c, cx| {
            c.select_column_active(win_id, 1, false, false, cx);
            c.activate_tab(win_id, id_a, cx).unwrap();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let doc_a = controller.read(cx).active_document(win_id).unwrap();
        assert_eq!(
            doc_a.selection,
            Some(quarry_workbench::GridSelection::Row { row: 4 }),
            "returning to Tab A must keep whole-row selection intact"
        );
        assert!(
            doc_a.selected_rows.contains(4),
            "returning to Tab A must not clear selected_rows"
        );
    });
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.activate_tab(win_id, id_b, cx).unwrap();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let doc_b = controller.read(cx).active_document(win_id).unwrap();
        assert!(
            doc_b.selected_columns.contains(&1),
            "returning to Tab B must not clear selected_columns"
        );
    });
}

#[gpui_kit::test]
fn cell_inspector_drawer_json_pretty_invalid_stack_markdown_10mib_and_escape_focus(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let csv_path = dir.path().join("inspect_cells.csv");
    let valid_json = r#"{"id":1.00,"id":999999999999999999999999999,"ok":true}"#;
    let invalid_json = "{\"a\": 1, \"b\": [1, ]}";
    let stack = "Traceback (most recent call last):\n  File \"worker.py\", line 42, in run\nValueError: boom";
    let markdown = "# Heading\n```rust\nlet v = 1;\n```\n- item";
    let long_and_multiline = {
        let mut s = format!("{}TAIL_MARKER\n", "a".repeat(190));
        for n in 2..=60 {
            s.push_str(&format!("multiline_row_{n}\n"));
        }
        s
    };
    let ten_mib = "x".repeat(10 * 1024 * 1024);

    let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let mut csv = String::from("kind,payload\n");
    csv.push_str(&format!("valid_json,{}\n", quote(valid_json)));
    csv.push_str(&format!("invalid_json,{}\n", quote(invalid_json)));
    csv.push_str(&format!("stack,{}\n", quote(stack)));
    csv.push_str(&format!("markdown,{}\n", quote(markdown)));
    csv.push_str(&format!("long_multi,{}\n", quote(&long_and_multiline)));
    csv.push_str(&format!("ten_mib,{ten_mib}\n"));
    std::fs::write(&csv_path, csv).unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(vec![csv_path], OpenOptions::default(), None, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.available_rows == 6)
    });

    // 1. Select valid JSON cell and verify Cmd/Ctrl+I shortcut opens and focuses the drawer,
    //    and is blocked while the Command Palette overlay is open.
    #[cfg(target_os = "macos")]
    let primary_mods = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    #[cfg(not(target_os = "macos"))]
    let primary_mods = Modifiers {
        control: true,
        ..Modifiers::default()
    };

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(0, 1, false, window, cx);
            q.open_command_palette_action(&super::menus::OpenCommandPalette, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    // Cmd/Ctrl+I while palette is open must NOT open the drawer behind the palette.
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: primary_mods,
            key: "i".into(),
            key_char: None,
        },
    );
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        assert!(!view.read(cx).cell_inspector.read(cx).is_open());
        view.update(cx, |q, cx| {
            q.command_palette.update(cx, |p, cx| p.close(cx));
        });
        window.render_frame(cx);
    })
    .unwrap();

    // Real Cmd/Ctrl+I shortcut now opens and focuses the Cell Inspector drawer.
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: primary_mods,
            key: "i".into(),
            key_char: None,
        },
    );
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        let insp = q.cell_inspector.read(cx);
        insp.is_open()
            && !insp.is_loading_for_test()
            && insp.detected_format_for_test() == Some(quarry_workbench::CellFormat::Json)
    });

    // Unrelated controller notification must NOT re-spawn an inspector job (generation unchanged).
    let gen_before = cx.update(|cx| view.read(cx).cell_inspector.read(cx).generation_for_test());
    cx.update(|cx| {
        controller.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).cell_inspector.read(cx).generation_for_test(),
            gen_before,
            "unrelated controller notification must not re-copy or re-index unchanged cell"
        );
    });

    // Switch to Pretty JSON and press real Cmd/Ctrl+C inside the focused drawer: clipboard must
    // receive the formatted Pretty JSON (not the raw grid cell), preserving duplicate keys & numbers.
    cx.update_window(win.into(), |_, window, cx| {
        let insp = view.read(cx).cell_inspector.read(cx);
        assert_eq!(
            insp.view_mode_for_test(),
            super::cell_inspector::InspectorViewMode::Raw
        );
        assert_eq!(insp.line_count_for_test(), 1);
        view.update(cx, |q, cx| {
            q.cell_inspector.update(cx, |i, cx| {
                i.set_view_mode(super::cell_inspector::InspectorViewMode::Pretty, cx);
            });
        });
        view.read(cx)
            .cell_inspector
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: primary_mods,
            key: "c".into(),
            key_char: None,
        },
    );
    cx.run_until_parked();
    cx.update(|cx| {
        let insp = view.read(cx).cell_inspector.read(cx);
        assert_eq!(
            insp.view_mode_for_test(),
            super::cell_inspector::InspectorViewMode::Pretty
        );
        assert!(insp.line_count_for_test() >= 5);
        let clip = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert!(
            clip.contains('\n'),
            "Cmd/Ctrl+C in Pretty JSON mode must copy formatted multi-line JSON, got: {clip}"
        );
        assert_eq!(
            clip.matches("\"id\":").count(),
            2,
            "pretty JSON must preserve duplicate keys"
        );
        assert!(clip.contains("1.00"));
        assert!(clip.contains("999999999999999999999999999"));
    });

    // 2. Invalid JSON keeps Raw text visible and reports exact error line/column.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(1, 1, false, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        let insp = q.cell_inspector.read(cx);
        insp.inspected_coord_for_test() == Some((2, 1))
            && !insp.is_loading_for_test()
            && insp.pretty_json_error_for_test().is_some()
    });
    cx.update(|cx| {
        let insp = view.read(cx).cell_inspector.read(cx);
        assert_eq!(
            insp.view_mode_for_test(),
            super::cell_inspector::InspectorViewMode::Raw
        );
        let err = insp.pretty_json_error_for_test().unwrap();
        assert!(
            err.contains("line 1, column 19 (byte 18)"),
            "expected error position: {err}"
        );
        let (raw_line, _) = insp.line_preview_for_test(0).unwrap();
        assert_eq!(raw_line, invalid_json);
    });

    // 3. Stack trace and Markdown detection.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(2, 1, false, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        let insp = q.cell_inspector.read(cx);
        insp.inspected_coord_for_test() == Some((3, 1)) && !insp.is_loading_for_test()
    });
    cx.update(|cx| {
        assert_eq!(
            view.read(cx)
                .cell_inspector
                .read(cx)
                .detected_format_for_test(),
            Some(quarry_workbench::CellFormat::StackTrace)
        );
    });

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(3, 1, false, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        let insp = q.cell_inspector.read(cx);
        insp.inspected_coord_for_test() == Some((4, 1)) && !insp.is_loading_for_test()
    });
    cx.update(|cx| {
        assert_eq!(
            view.read(cx)
                .cell_inspector
                .read(cx)
                .detected_format_for_test(),
            Some(quarry_workbench::CellFormat::Markdown)
        );
    });

    // 4. Horizontal panning (Right) reaches TAIL_MARKER at col 190 of a 200-char line, and
    //    vertical keyboard scrolling (PageDown) advances top_line below the first screen.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(4, 1, false, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        let insp = q.cell_inspector.read(cx);
        insp.inspected_coord_for_test() == Some((5, 1))
            && !insp.is_loading_for_test()
            && insp.line_count_for_test() >= 60
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.read(cx)
            .cell_inspector
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    // Pan right 8 times (8 * 24 = 192 chars) so TAIL_MARKER is at the leading edge of line 0.
    for _ in 0..8 {
        cx.dispatch_keystroke(
            win.into(),
            Keystroke {
                modifiers: Modifiers::default(),
                key: "right".into(),
                key_char: None,
            },
        );
    }
    // Single Down keystroke must strictly advance the viewport top line even while line 1 is visible.
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "down".into(),
            key_char: None,
        },
    );
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let insp = view.read(cx).cell_inspector.read(cx);
        assert_eq!(insp.top_line_for_test(), 1);
        assert!(
            insp.scroll_offset_y_for_test() >= 19.0,
            "Down must strictly scroll the uniform list top item to line 1 (got offset_y={})",
            insp.scroll_offset_y_for_test()
        );
        // Simulate wheel/trackpad scrolling to line 10 (200 px) while keyboard top_line is still 1.
        insp.set_scroll_offset_y_for_test(200.0);
    });
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "down".into(),
            key_char: None,
        },
    );
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let insp = view.read(cx).cell_inspector.read(cx);
        assert_eq!(
            insp.top_line_for_test(),
            11,
            "Down after mouse-wheel scroll to line 10 must advance to line 11 rather than jumping back"
        );
        assert!(
            insp.scroll_offset_y_for_test() >= 219.0,
            "viewport offset must advance to line 11 (got offset_y={})",
            insp.scroll_offset_y_for_test()
        );
    });
    // Page down 3 times (11 + 3 * 16 = line 59) below the first screen.
    for _ in 0..3 {
        cx.dispatch_keystroke(
            win.into(),
            Keystroke {
                modifiers: Modifiers::default(),
                key: "pagedown".into(),
                key_char: None,
            },
        );
    }
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let insp = view.read(cx).cell_inspector.read(cx);
        assert!(insp.h_offset_chars_for_test() >= 180);
        let (panned_line, _) = insp.line_preview_for_test(0).unwrap();
        assert!(
            panned_line.contains("TAIL_MARKER") || panned_line.contains("MARKER"),
            "horizontal panning must reach TAIL_MARKER at end of 200-char line (got {panned_line:?})"
        );
        assert!(
            insp.top_line_for_test() >= 48,
            "PageDown must scroll below the first screen (got top_line={})",
            insp.top_line_for_test()
        );
        assert!(
            insp.scroll_offset_y_for_test() > 20.0,
            "PageDown must strictly advance the rendered scroll viewport (got offset_y={})",
            insp.scroll_offset_y_for_test()
        );
    });

    // 5. 10 MiB single-line cell stays bounded to MAX_INSPECTOR_LINE_BYTES and renders cleanly.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_cursor(5, 1, false, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        let insp = q.cell_inspector.read(cx);
        insp.inspected_coord_for_test() == Some((6, 1))
            && !insp.is_loading_for_test()
            && insp.line_count_for_test() == 1
    });
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        let insp = view.read(cx).cell_inspector.read(cx);
        let (preview, truncated) = insp.line_preview_for_test(0).unwrap();
        assert_eq!(preview.len(), quarry_workbench::MAX_INSPECTOR_LINE_BYTES);
        assert_eq!(
            truncated,
            10 * 1024 * 1024 - quarry_workbench::MAX_INSPECTOR_LINE_BYTES
        );
    })
    .unwrap();

    // 6. Pressing Escape inside the focused Cell Inspector closes it and restores grid focus.
    cx.update_window(win.into(), |_, window, cx| {
        view.read(cx)
            .cell_inspector
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.dispatch_keystroke(
        win.into(),
        Keystroke {
            modifiers: Modifiers::default(),
            key: "escape".into(),
            key_char: None,
        },
    );
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!view.read(cx).cell_inspector.read(cx).is_open());
        assert!(
            view.read(cx).table.focus_handle(cx).is_focused(window),
            "closing Cell Inspector with Escape must restore grid focus"
        );
    })
    .unwrap();

    // 6. Command Palette ToggleCellInspector opens the drawer cleanly.
    cx.update_window(win.into(), |_, window, cx| {
        let doc_id = controller.read(cx).scheduler().active_document(win_id);
        view.update(cx, |q, cx| {
            q.execute_palette_command(
                win_id,
                doc_id,
                quarry_workbench::CommandId::ToggleCellInspector,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(view.read(cx).cell_inspector.read(cx).is_open());
    });
}

#[gpui_kit::test]
fn cell_inspector_keeps_chosen_json_view_across_cells_until_closed(cx: &mut TestAppContext) {
    use super::cell_inspector::InspectorViewMode::{Pretty, Raw};

    let dir = tempfile::tempdir().unwrap();
    let csv_path = dir.path().join("inspect_sticky.csv");
    let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let mut csv = String::from("kind,payload\n");
    csv.push_str(&format!("first,{}\n", quote(r#"{"event":"a","n":1}"#)));
    csv.push_str(&format!(
        "second,{}\n",
        quote(r#"{"event":"b","tags":[1,2]}"#)
    ));
    csv.push_str(&format!("broken,{}\n", quote(r#"{"event": [1, ]}"#)));
    csv.push_str("plain,not json at all\n");
    std::fs::write(&csv_path, csv).unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(vec![csv_path], OpenOptions::default(), None, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.available_rows == 4)
    });

    // Selects a grid cell (display row, column) and waits for the drawer to finish loading it.
    let select = |cx: &mut TestAppContext, row: usize, col: usize| {
        cx.update_window(win.into(), |_, window, cx| {
            view.update(cx, |q, cx| {
                q.apply_display_cursor(row, col, false, window, cx)
            });
            window.render_frame(cx);
        })
        .unwrap();
        let source_row = row as u64 + 1;
        wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
            let insp = q.cell_inspector.read(cx);
            insp.inspected_coord_for_test() == Some((source_row, col))
                && !insp.is_loading_for_test()
                && insp.detected_format_for_test().is_some()
        });
    };
    let toggle_drawer = |cx: &mut TestAppContext| {
        cx.update_window(win.into(), |_, window, cx| {
            view.update(cx, |q, cx| {
                q.toggle_cell_inspector_action(&super::ToggleCellInspector, window, cx);
            });
            window.render_frame(cx);
        })
        .unwrap();
    };
    let choose = |cx: &mut TestAppContext, mode| {
        cx.update(|cx| {
            view.read(cx)
                .cell_inspector
                .clone()
                .update(cx, |i, cx| i.set_view_mode(mode, cx));
        });
    };
    let modes = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let insp = view.read(cx).cell_inspector.read(cx);
            (
                insp.view_mode_for_test(),
                insp.preferred_view_mode_for_test(),
            )
        })
    };

    // The drawer opens on Raw; the user picks Pretty JSON.
    toggle_drawer(cx);
    select(cx, 0, 1);
    assert_eq!(modes(cx), (Raw, Raw));
    choose(cx, Pretty);
    assert_eq!(modes(cx), (Pretty, Pretty));

    // Another valid JSON cell keeps Pretty JSON and shows formatted lines.
    select(cx, 1, 1);
    assert_eq!(modes(cx), (Pretty, Pretty));
    assert!(
        cx.update(|cx| view.read(cx).cell_inspector.read(cx).line_count_for_test()) >= 3,
        "second JSON cell must render pretty-printed lines"
    );

    // Invalid JSON and plain text fall back to Raw without forgetting the choice.
    select(cx, 2, 1);
    assert_eq!(modes(cx), (Raw, Pretty));
    assert!(
        cx.update(|cx| view
            .read(cx)
            .cell_inspector
            .read(cx)
            .pretty_json_error_for_test())
            .is_some()
    );
    select(cx, 3, 1);
    assert_eq!(modes(cx), (Raw, Pretty));
    select(cx, 0, 0);
    assert_eq!(modes(cx), (Raw, Pretty));

    // Selecting a whole row leaves the drawer without a cell, but keeps the choice.
    let win_id = cx.update(|cx| view.read(cx).window_id);
    cx.update(|cx| {
        controller.update(cx, |c, cx| c.select_row_active(win_id, 2, false, false, cx));
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.cell_inspector
            .read(cx)
            .inspected_coord_for_test()
            .is_none()
    });
    assert_eq!(modes(cx), (Raw, Pretty));

    // Returning to a valid JSON cell, in any row, shows Pretty JSON again.
    select(cx, 0, 1);
    assert_eq!(modes(cx), (Pretty, Pretty));

    // Choosing Raw explicitly also carries across cells.
    choose(cx, Raw);
    select(cx, 1, 1);
    assert_eq!(modes(cx), (Raw, Raw));

    // Clicking Raw on an invalid JSON cell (where Raw is already shown) still records the choice,
    // so the next valid JSON cell stays on its one-line raw text.
    choose(cx, Pretty);
    select(cx, 2, 1);
    assert_eq!(modes(cx), (Raw, Pretty));
    choose(cx, Raw);
    assert_eq!(modes(cx), (Raw, Raw));
    select(cx, 0, 1);
    assert_eq!(modes(cx), (Raw, Raw));
    cx.update(|cx| {
        let insp = view.read(cx).cell_inspector.read(cx);
        assert_eq!(insp.line_count_for_test(), 1);
        let (line, _) = insp.line_preview_for_test(0).unwrap();
        assert_eq!(line, r#"{"event":"a","n":1}"#);
    });

    // Closing the drawer resets the choice: reopening starts on Raw.
    choose(cx, Pretty);
    assert_eq!(modes(cx), (Pretty, Pretty));
    toggle_drawer(cx);
    cx.update(|cx| assert!(!view.read(cx).cell_inspector.read(cx).is_open()));
    toggle_drawer(cx);
    select(cx, 1, 1);
    assert_eq!(modes(cx), (Raw, Raw));
}

#[gpui_kit::test]
fn rectangular_selection_smart_copy_contracts_streaming_and_error_preservation(
    cx: &mut TestAppContext,
) {
    use super::grid::GridAction;
    use super::menus::{CopyAsCsv, CopyAsJson, CopyAsMarkdown, CopyAsSqlIn, CopySelection};
    use quarry_workbench::CommandId;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("smart_copy_main.csv");
    // Column 0: id, Column 1: secret (will be hidden), Column 2: note, Column 3: tag
    // Row 1 (display 0): leading zero, large int, literal NULL, KEEP
    // Row 2 (display 1): empty string, pipe/backslash/CRLF, KEEP
    // Row 3 (display 2): ragged row (missing cols 2 & 3 -> Absent)
    let mut csv = String::from("id,secret,note,tag\n");
    csv.push_str("007,SECRET_1,NULL,KEEP\n");
    csv.push_str("9007199254740993123,SECRET_2,\"a|b\\c\r\nO'Brien\",KEEP\n");
    csv.push_str("\"\",SECRET_3\n");
    for i in 4..=150 {
        let tag = if i % 2 == 0 { "KEEP" } else { "DROP" };
        csv.push_str(&format!("{i:04},SECRET_{i},note_{i},{tag}\n"));
    }
    std::fs::write(&path, &csv).unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.open_paths(win_id, vec![path], OpenOptions::default(), None, cx)
                .unwrap();
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.total_rows == 150)
    });

    // 1. Select cell (0, 0) and extend with Shift+Down x2 and Shift+Right x1 -> 3x2 display range.
    cx.update_window(win.into(), |_, window, cx| {
        view.read(cx).table.focus_handle(cx).focus(window, cx);
        view.update(cx, |q, cx| {
            q.apply_display_cursor(0, 0, false, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let shift_mods = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    for key in ["down", "down", "right"] {
        cx.dispatch_keystroke(
            win.into(),
            Keystroke {
                modifiers: shift_mods,
                key: key.into(),
                key_char: None,
            },
        );
    }
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        let range = controller
            .read(cx)
            .active_cell_range(win_id)
            .expect("Shift+Arrow must establish DisplayCellRange");
        assert_eq!(range.row_count(), 3);
        assert_eq!(range.col_count(), 2);
        assert_eq!(range.summary_label(), "3×2 cells");
    })
    .unwrap();

    // 2. Shift+Click extends the range to (2, 2) -> 3x3 display range.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.handle_grid_action(
                GridAction::ShiftSelectCell {
                    table_row: 2,
                    table_col: 3, // display col 2 (`note`)
                },
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let range = controller.read(cx).active_cell_range(win_id).unwrap();
        assert_eq!(range.row_count(), 3);
        assert_eq!(range.col_count(), 3);
    });

    // 3. Reorder shown columns to [note(2), id(0), tag(3)], hiding `secret(1)` -> must clear cell_range!
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.set_active_shown_columns(win_id, vec![2, 0, 3], cx);
        });
        view.update(cx, |q, cx| {
            q.table.update(cx, |t, cx| t.refresh(cx));
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(
            controller.read(cx).active_cell_range(win_id).is_none(),
            "column view change must cleanly clear DisplayCellRange"
        );
    });

    // Apply sparse cell edit on source row 1 (`007` row), col 0 (`id`) -> `007_EDITED`.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).unwrap();
            doc.begin_cell_edit(1, 0, b"007".to_vec()).unwrap();
            doc.cell_edit.as_mut().unwrap().draft = "007_EDITED".into();
            doc.commit_edits();
            cx.notify();
        });
    });

    // 4. Select display range rows 0..=2, shown cols 0..=1 (`note`, `id` — skipping hidden `secret`).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (2, 1), window, cx);
            q.copy_action(&CopySelection, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let tsv = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("TSV copied");
    assert!(
        !tsv.contains("SECRET_"),
        "Copy Range must NEVER include hidden columns: {tsv}"
    );
    assert_eq!(
        tsv,
        "NULL\t007_EDITED\n\"a|b\\c\r\nO'Brien\"\t9007199254740993123\n\t"
    );

    // 5. Smart Copy: JSON (display order, verbatim strings, null for absent, "" for empty, "NULL" for literal NULL).
    cx.update_window(win.into(), |_, window, cx| {
        let doc_id = controller.read(cx).scheduler().active_document(win_id);
        view.update(cx, |q, cx| {
            q.execute_palette_command(win_id, doc_id, CommandId::CopyAsJson, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let json = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("JSON copied");
    assert_eq!(
        json,
        "[\n  {\"note\": \"NULL\", \"id\": \"007_EDITED\"},\n  {\"note\": \"a|b\\\\c\\r\\nO'Brien\", \"id\": \"9007199254740993123\"},\n  {\"note\": null, \"id\": \"\"}\n]"
    );

    // 6. Smart Copy: ANSI SQL IN multi-column row tuples.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.copy_as_sql_in_action(&CopyAsSqlIn, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let sql_multi = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("SQL IN copied");
    assert_eq!(
        sql_multi,
        "IN (('NULL', '007_EDITED'), ('a|b\\c\r\nO''Brien', '9007199254740993123'), (NULL, ''))"
    );

    // 7. Smart Copy: Markdown pipe table escaping `\` -> `\\`, `|` -> `\|`, CRLF -> `<br>`.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.copy_as_markdown_action(&CopyAsMarkdown, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let md = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("Markdown copied");
    assert_eq!(
        md,
        "| note | id |\n| --- | --- |\n| NULL | 007_EDITED |\n| a\\|b\\\\c<br>O'Brien | 9007199254740993123 |\n|  |  |"
    );

    // 8. Smart Copy: CSV verbatim strings + absent -> empty.
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.copy_as_csv_action(&CopyAsCsv, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let csv_out = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("CSV copied");
    assert_eq!(
        csv_out,
        "NULL,007_EDITED\n\"a|b\\c\r\nO'Brien\",9007199254740993123\n,"
    );

    // 9. Smart Copy: single-column SQL IN on shown col 1 (`id`).
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 1), (2, 1), window, cx);
            q.copy_as_sql_in_action(&CopyAsSqlIn, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let sql_single = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("single-col SQL IN copied");
    assert_eq!(sql_single, "IN ('007_EDITED', '9007199254740993123', '')");

    // 10. Post-escape byte cap overflow preserves the pre-existing clipboard sentinel cleanly.
    cx.update_window(win.into(), |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("SENTINEL_CLIPBOARD".into()));
        view.update(cx, |q, cx| {
            q.smart_copy_limit_override = Some(32);
            q.apply_display_range((0, 0), (2, 1), window, cx);
            q.copy_as_json_action(&CopyAsJson, window, cx);
            q.smart_copy_limit_override = None;
        });
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("SENTINEL_CLIPBOARD"),
        "post-escape byte-limit overflow must preserve the existing clipboard"
    );

    // 11. Distinct Copy Row contract: selecting row 1 via row gutter copies ALL source columns
    // in physical file order, INCLUDING hidden `secret`!
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.select_row_active(win_id, 1, false, false, cx);
        });
        view.update(cx, |q, cx| {
            q.copy_action(&CopySelection, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let copied_row = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("Copy Row output");
    assert_eq!(
        copied_row, "007_EDITED\tSECRET_1\tNULL\tKEEP",
        "Copy Row must keep existing contract: every actual source field in file order, including hidden columns"
    );

    // 12. Large filtered selection (>64 rows) extending past the viewport buffer:
    //     let controller sync & filtered page load finish BEFORE pressing Copy to verify
    //     PendingDisplayCursor preserves the rectangular anchor instead of collapsing it.
    cx.update_window(win.into(), |_, window, cx| {
        controller
            .update(cx, |c, cx| {
                c.start_filter_active(
                    win_id,
                    quarry_core::FilterQuery::single(
                        3,
                        quarry_core::FilterOperator::Equals,
                        b"KEEP".to_vec(),
                    ),
                    cx,
                )
            })
            .unwrap();
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filter_active && s.filter_done && s.available_rows == 76)
    });
    cx.update(|cx| {
        assert!(
            controller.read(cx).active_cell_range(win_id).is_none(),
            "applying filter must clear DisplayCellRange"
        );
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (75, 1), window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    // Wait for filtered page read & sync_from_controller to resolve the pending endpoint.
    wait_for_ui(cx, win, &controller, &view, |q, _, _| {
        q.pending_display_cursor.is_none()
    });
    cx.update(|cx| {
        let range = controller
            .read(cx)
            .active_cell_range(win_id)
            .expect("resolving pending filtered endpoint must preserve DisplayCellRange");
        assert_eq!(range.row_count(), 76);
        assert_eq!(range.col_count(), 2);
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.copy_as_json_action(&CopyAsJson, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, _| {
        q.active_copy_task.is_none()
    });
    let filtered_json = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("filtered background JSON copied");
    assert!(!filtered_json.contains("SECRET_"));
    assert!(filtered_json.contains("\"id\": \"007_EDITED\""));
    assert!(filtered_json.contains("\"id\": \"0150\""));
    assert!(filtered_json.contains("\"note\": \"note_150\""));

    // 13. Jumping to a bookmark clears the rectangular range so Cmd/Ctrl+C targets the row.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).unwrap();
            doc.clear_filter().unwrap();
            let _ = doc.toggle_bookmark_row(5);
            cx.notify();
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.filter_active)
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (2, 1), window, cx);
        });
        controller.update(cx, |c, cx| {
            c.jump_to_bookmark_active(win_id, 5, cx).unwrap();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(
            controller.read(cx).active_cell_range(win_id).is_none(),
            "bookmark jump must clear active DisplayCellRange"
        );
    });
}

#[gpui_kit::test]
fn smart_copy_json_array_fallback_and_invalid_utf8_preserves_clipboard(cx: &mut TestAppContext) {
    use super::menus::{CopyAsCsv, CopyAsJson, CopyAsMarkdown};

    let dir = tempfile::tempdir().unwrap();
    let dup_path = dir.path().join("dup_headers.csv");
    std::fs::write(&dup_path, "name,name\n007,alpha\n008,beta\n").unwrap();

    let first_row_opts = OpenOptions {
        header_mode: HeaderMode::FirstRow,
        ..OpenOptions::default()
    };
    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.open_paths(win_id, vec![dup_path], first_row_opts, None, cx)
                .unwrap();
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.total_rows == 2)
    });

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (1, 1), window, cx);
            q.copy_as_json_action(&CopyAsJson, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let json = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("JSON array fallback");
    assert_eq!(json, "[\n  [\"007\", \"alpha\"],\n  [\"008\", \"beta\"]\n]");

    // Invalid UTF-8 cell must refuse Smart Copy cleanly without touching clipboard.
    let bad_path = dir.path().join("bad_utf8.csv");
    std::fs::write(&bad_path, b"a,b\nok,\xff\xfe\n").unwrap();
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.open_paths(
                win_id,
                vec![bad_path.clone()],
                first_row_opts,
                Some(quarry_core::Encoding::Utf8),
                cx,
            )
            .unwrap();
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filename == "bad_utf8.csv" && s.index_done)
    });
    cx.update_window(win.into(), |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("KEEP_EXISTING".into()));
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (0, 1), window, cx);
            q.copy_as_csv_action(&CopyAsCsv, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("KEEP_EXISTING"),
        "invalid UTF-8 Smart Copy must preserve the existing clipboard"
    );

    // Invalid UTF-8 in a selected header must refuse header-dependent formats (Markdown & JSON)
    // without lossy replacement or silent JSON array fallback, preserving the existing clipboard.
    let bad_hdr_path = dir.path().join("bad_header_utf8.csv");
    std::fs::write(&bad_hdr_path, b"id,\xffbad\n007,ok\n").unwrap();
    cx.update_window(win.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            c.open_paths(
                win_id,
                vec![bad_hdr_path.clone()],
                first_row_opts,
                Some(quarry_core::Encoding::Utf8),
                cx,
            )
            .unwrap();
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filename == "bad_header_utf8.csv" && s.index_done)
    });
    cx.update_window(win.into(), |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("KEEP_ON_BAD_HEADER".into()));
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (0, 1), window, cx);
            q.copy_as_markdown_action(&CopyAsMarkdown, window, cx);
            q.copy_as_json_action(&CopyAsJson, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("KEEP_ON_BAD_HEADER"),
        "invalid UTF-8 header must refuse Markdown and JSON Smart Copy and preserve clipboard"
    );
}

#[gpui_kit::test]
fn shift_click_pointer_route_preserves_range_and_column_click_cancels_pending_range(
    cx: &mut TestAppContext,
) {
    use super::menus::{CopyAsJson, CopySelection};

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1. With no document open, Copy As handlers are not registered so native menus stay disabled.
    cx.update_window(win.into(), |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("NO_DOC_SENTINEL".into()));
        window.dispatch_action(Box::new(CopyAsJson), cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("NO_DOC_SENTINEL")
    );
    cx.update(|cx| {
        assert!(
            controller.read(cx).window_message(win_id).is_none(),
            "CopyAsJson must not execute when no document is open"
        );
    });

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shift_click.csv");
    std::fs::write(
        &path,
        "id,secret,note\n001,SEC_1,alpha\n002,SEC_2,beta\n003,SEC_3,gamma\n",
    )
    .unwrap();

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.total_rows == 3)
    });

    // Hide `secret` (source col 1) so shown columns are [id (table col 1), note (table col 2)].
    cx.update_window(win.into(), |_, _, cx| {
        controller.update(cx, |c, cx| {
            c.active_document_mut(win_id)
                .unwrap()
                .set_column_shown(1, false)
                .unwrap();
            cx.notify();
        });
    })
    .unwrap();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    // Dispatch MouseDown and MouseUp in separate window updates (matching real OS event ticks
    // where GPUI flushes observers, table events, and renders between press and release).
    let click_cell = |cx: &mut TestAppContext,
                      table_row: usize,
                      table_col: usize,
                      down_mods: Modifiers,
                      up_mods: Modifiers| {
        let position = cx
            .update_window(win.into(), |_, window, cx| {
                let col_bounds = window.find(("col-header", table_col)).bounds();
                let row_bounds = window.find(("row", table_row)).bounds();
                let position = point(col_bounds.center().x, row_bounds.center().y);
                window.dispatch_event(
                    MouseMoveEvent {
                        position,
                        pressed_button: None,
                        modifiers: down_mods,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: down_mods,
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                position
            })
            .unwrap();
        cx.update_window(win.into(), |_, window, cx| {
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: up_mods,
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
    };

    // 2. Click cell (0, table col 1 = `id`), then Shift+Click cell (2, table col 2 = `note`)
    //    sending BOTH MouseDown and MouseUp through the table's pointer route.
    click_cell(cx, 0, 1, Modifiers::none(), Modifiers::none());
    cx.update(|cx| {
        assert_eq!(
            controller.read(cx).active_selection(win_id),
            Some(quarry_workbench::GridSelection::Cell { row: 1, column: 0 }),
            "plain click must select cell (row 1, source col 0)"
        );
    });
    click_cell(cx, 2, 2, Modifiers::shift(), Modifiers::shift());
    cx.update(|cx| {
        let range = controller
            .read(cx)
            .active_cell_range(win_id)
            .expect("Shift+Click range must survive mouse release");
        assert_eq!(range.row_count(), 3);
        assert_eq!(range.col_count(), 2);
        assert_eq!(
            controller
                .read(cx)
                .active_document(win_id)
                .unwrap()
                .selected_row_count(),
            0,
            "Shift+Click mouse release must not escalate to physical row selection"
        );
    });
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.copy_action(&CopySelection, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("001\talpha\n002\tbeta\n003\tgamma"),
        "Cmd/Ctrl+C after Shift+Click must copy the display-space range without hidden columns"
    );

    // 3. Even if Shift is released between MouseDown and MouseUp, mouse-up must preserve the range.
    click_cell(cx, 1, 2, Modifiers::shift(), Modifiers::none());
    cx.update(|cx| {
        let range = controller
            .read(cx)
            .active_cell_range(win_id)
            .expect("Shift+Click range must survive releasing Shift before MouseUp");
        assert_eq!(range.row_count(), 2);
        assert_eq!(range.col_count(), 2);
        assert_eq!(
            controller
                .read(cx)
                .active_document(win_id)
                .unwrap()
                .selected_row_count(),
            0
        );
    });

    // 4. Selecting a column header while a pending_display_cursor with range_anchor is queued
    //    must cancel the pending replay rather than restoring the old rectangle on sync.
    cx.update_window(win.into(), |_, window, cx| {
        let (doc_id, view_revision, selection_revision) = {
            let c = controller.read(cx);
            let doc = c.active_document(win_id).unwrap();
            (
                c.scheduler().active_document(win_id).unwrap(),
                doc.view_revision,
                doc.selection_revision,
            )
        };
        view.update(cx, |q, _| {
            q.pending_display_cursor = Some(super::PendingDisplayCursor {
                doc_id,
                view_revision,
                selection_revision,
                display_row: 2,
                source_col: 2,
                range_anchor: Some(quarry_workbench::DisplayCellCoord::new(0, 0)),
            });
        });
        controller.update(cx, |c, cx| {
            c.select_column_active(win_id, 0, false, false, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let doc = controller.read(cx).active_document(win_id).unwrap();
        assert!(
            doc.selected_columns.contains(&0),
            "newer column selection must remain active"
        );
        assert!(
            doc.active_cell_range().is_none(),
            "stale pending range must not overwrite the newer column selection"
        );
        assert!(
            view.read(cx).pending_display_cursor.is_none(),
            "pending_display_cursor must be cleared when selection_revision advances"
        );
    });

    // 5. External-application clipboard changes during an in-flight background Smart Copy
    //    must be preserved instead of overwritten when the worker finishes.
    let big_path = dir.path().join("external_clip_race.csv");
    let mut big_csv = String::from("id,val\n");
    for i in 1..=80 {
        big_csv.push_str(&format!("{i:03},row_{i}\n"));
    }
    std::fs::write(&big_path, big_csv).unwrap();
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![big_path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.filename == "external_clip_race.csv" && s.index_done)
    });
    cx.update_window(win.into(), |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("BEFORE_COPY".into()));
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (79, 1), window, cx);
            q.copy_as_json_action(&CopyAsJson, window, cx);
            assert!(
                q.active_copy_task.is_some(),
                "80-row range (>64 sync max) must spawn background Smart Copy task"
            );
        });
        // Simulate another application updating the OS clipboard without touching Quarry's
        // app-scoped AppClipboardGeneration.
        cx.write_to_clipboard(ClipboardItem::new_string("FROM_EXTERNAL_APP".into()));
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, _| {
        q.active_copy_task.is_none()
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("FROM_EXTERNAL_APP"),
        "background Smart Copy must not overwrite newer clipboard content written by another app"
    );
}

#[gpui_kit::test]
async fn pinned_columns_cap_unpin_on_hide_structural_remap_and_jump_across_col_64(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wide80.csv");
    let mut csv = String::new();
    for c in 0..80 {
        if c > 0 {
            csv.push(',');
        }
        csv.push_str(&format!("col_{c}"));
    }
    csv.push('\n');
    for r in 0..5 {
        for c in 0..80 {
            if c > 0 {
                csv.push(',');
            }
            csv.push_str(&format!("r{r}_c{c}"));
        }
        csv.push('\n');
    }
    std::fs::write(&path, csv).unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.headers.len() == 80)
    });

    // 1. Pinning a column to the left must keep table cell selection aligned to the same source cell.
    cx.update_window(win.into(), |_, window, cx| {
        // Select data row 0 (source row 1), source col 1 (table col 2 before any pins).
        controller.update(cx, |c, cx| {
            c.select_cell_active(win_id, Some((1, 1)), cx);
        });
        let table = view.read(cx).table.clone();
        table.update(cx, |table, cx| table.set_selected_cell(0, 2, cx));
        assert_eq!(view.read(cx).table.read(cx).selected_cell(), Some((0, 2)));

        // Pin source col 2 left -> visible columns become [2, 0, 1, 3, ...], so source col 1 moves
        // from table col 2 to table col 3!
        view.update(cx, |q, cx| q.set_column_pinned(2, true, cx));
        assert_eq!(
            view.read(cx).table.read(cx).selected_cell(),
            Some((0, 3)),
            "table cell selection must follow source col 1 when col 2 is pinned left"
        );
        assert_eq!(
            view.read(cx)
                .table
                .read(cx)
                .delegate()
                .source_column_at(3, cx),
            Some(1)
        );

        // Pin the rest up to 8 columns (non-dirty); 9th pin must be rejected cleanly.
        for col in [0usize, 5, 10, 12, 15, 20, 25] {
            view.update(cx, |q, cx| q.set_column_pinned(col, true, cx));
        }
        let snap = view.read(cx).snapshot(cx).unwrap();
        assert_eq!(snap.pinned_columns, vec![2, 0, 5, 10, 12, 15, 20, 25]);
        assert!(
            !snap.dirty,
            "pinning columns must remain non-dirty metadata"
        );
        assert_eq!(&snap.shown_columns[..8], &[2, 0, 5, 10, 12, 15, 20, 25]);

        let ninth = controller.update(cx, |c, cx| c.set_column_pinned_active(win_id, 30, true, cx));
        assert!(ninth.is_err(), "pinning a 9th column must fail cleanly");
        window.render_frame(cx);

        // Verify 64-column total paint budget: P + painted_scrolling_columns <= 64.
        let table = view.read(cx).table.read(cx);
        let painted_scroll = table.delegate().painted_scrolling_columns(cx);
        assert!(
            8 + painted_scroll.len() <= quarry_workbench::MAX_VISIBLE_COLUMNS_BUDGET,
            "pinned (8) + scrolling ({}) must stay within 64-column budget",
            painted_scroll.len()
        );
    })
    .unwrap();

    // 2. Jump across column 64 (`col_69`, 1-based `#70`) with 8 pins active.
    cx.update_window(win.into(), |_, window, cx| {
        let doc_id = controller
            .read(cx)
            .scheduler()
            .active_document(win_id)
            .unwrap();
        view.update(cx, |q, cx| {
            q.jump_to_column_from_palette(win_id, doc_id, 69, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        let snap = view.read(cx).snapshot(cx).unwrap();
        let table = view.read(cx).table.read(cx);
        let expected_table_col = snap.shown_columns.iter().position(|&c| c == 69).unwrap() + 1;
        assert_eq!(table.selected_cell(), Some((0, expected_table_col)));
        let vp_w = table.horizontal_scroll_handle.bounds().size.width;
        let expected_x = table
            .delegate()
            .horizontal_center_offset_for_col(expected_table_col, vp_w, cx)
            .expect("unpinned column #70 must produce horizontal center offset");
        assert!(f32::from(expected_x) < 0.0);
        assert!(
            (f32::from(table.horizontal_scroll_handle.offset().x) - f32::from(expected_x)).abs()
                < 1.0
        );
        // Jumping to a pinned column does not need horizontal scrolling.
        assert!(
            table
                .delegate()
                .horizontal_center_offset_for_col(1, vp_w, cx)
                .is_none()
        );
    })
    .unwrap();

    // 3. Hiding an unpinned column via Columns panel layout keeps pin order separate from
    //    underlying column order (so Unpin All & Save never promote pinned columns ahead of
    //    earlier columns), and hiding a pinned column auto-unpins it.
    cx.update_window(win.into(), |_, window, cx| {
        let snap = view.read(cx).snapshot(cx).unwrap();
        // Verify viewport-derived scrolling range finds the last column even when very wide.
        let table = view.read(cx).table.clone();
        table.update(cx, |table, cx| {
            let mut table_widths = Vec::with_capacity(snap.shown_columns.len() + 1);
            table_widths.push(px(table.delegate().gutter_width_px(cx)));
            for &src in &snap.shown_columns {
                table_widths.push(px(table.delegate().width_for_source_col(src)));
            }
            if let Some(last_w) = table_widths.last_mut() {
                *last_w = px(900.0);
            }
            table.delegate_mut().set_widths(&table_widths, cx);
            let vp_w = px(500.0);
            let total_scroll_w: f32 = snap
                .shown_columns
                .iter()
                .skip(snap.pinned_columns.len())
                .map(|&src| table.delegate().width_for_source_col(src))
                .sum();
            let far_right = px(-(total_scroll_w - 500.0).max(0.0));
            let derived = table
                .delegate()
                .scrolling_columns_for_viewport(far_right, vp_w, cx);
            let last_scroll_ix = snap.shown_columns.len() - snap.pinned_columns.len() - 1;
            assert!(
                derived.contains(&last_scroll_ix),
                "scrolling_columns_for_viewport must include wide final column {last_scroll_ix}, got {derived:?}"
            );
            assert!(
                derived.len()
                    <= quarry_workbench::MAX_VISIBLE_COLUMNS_BUDGET
                        - snap.pinned_columns.len()
            );
            table.delegate_mut().reset_widths();
        });

        let mut shown_flags = vec![true; snap.headers.len()];
        shown_flags[1] = false; // hide unpinned col 1 while col 2 is pinned
        let order_before = snap.column_order.clone();
        controller.update(cx, |c, cx| {
            c.set_active_column_layout(win_id, order_before.clone(), shown_flags.clone(), cx);
        });
        window.render_frame(cx);
        let after_hide_unpinned = view.read(cx).snapshot(cx).unwrap();
        assert_eq!(
            after_hide_unpinned.column_order, order_before,
            "hiding an unpinned column via Columns panel must not promote pin order into column_order"
        );
        assert_eq!(after_hide_unpinned.pinned_columns[0], 2);

        // Re-show col 1 and hide pinned col 2 via Columns panel layout -> auto-unpins col 2 without reordering.
        shown_flags[1] = true;
        shown_flags[2] = false;
        controller.update(cx, |c, cx| {
            c.set_active_column_layout(win_id, order_before.clone(), shown_flags, cx);
        });
        window.render_frame(cx);
        let updated = view.read(cx).snapshot(cx).unwrap();
        assert_eq!(updated.column_order, order_before);
        assert!(!updated.pinned_columns.contains(&2));
        assert_eq!(updated.pinned_columns, vec![0, 5, 10, 12, 15, 20, 25]);
    })
    .unwrap();

    // 4. Delete Selected Columns remaps surviving pinned columns identically to ColumnView.
    cx.update_window(win.into(), |_, window, cx| {
        // Delete column 0 (pinned) and column 1 (unpinned): remaining pins shift down by 2.
        controller.update(cx, |c, cx| {
            c.select_column_active(win_id, 0, false, false, cx);
            c.select_column_active(win_id, 1, false, true, cx);
            c.start_delete_selected_columns_active(win_id, vec![0, 1], cx)
                .unwrap();
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| !s.structural_running && s.headers.len() == 78)
    });
    cx.update(|cx| {
        let snap = view.read(cx).snapshot(cx).unwrap();
        assert_eq!(
            snap.pinned_columns,
            vec![3, 8, 10, 13, 18, 23],
            "surviving pinned columns must remap across Delete Selected Columns"
        );
    });
}

#[gpui_kit::test]
async fn frozen_header_band_excludes_sort_filter_and_persists_header_edit_with_undo_redo(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preamble.csv");
    std::fs::write(
        &path,
        "Report,Q4 Summary\nGenerated,2026-11-28\nid,amount\n3,300\n1,100\n2,200\n",
    )
    .unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    header_offset_rows: 2,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    let (doc_id, initial_header_rev) = cx.update(|cx| {
        let snap = view.read(cx).snapshot(cx).unwrap();
        assert_eq!(snap.header_offset_rows, 2);
        assert_eq!(snap.preamble_row_count, 2);
        assert_eq!(snap.frozen_header_row_count, 3);
        assert_eq!(snap.headers, vec!["id", "amount"]);
        assert_eq!(
            snap.available_rows, 3,
            "preamble rows must not appear as data rows"
        );
        (snap.document_id, snap.header_revision)
    });

    // Editing a frozen preamble cell counts as a header edit with Undo/Redo and Save persistence.
    cx.update_window(win.into(), |_, window, cx| {
        controller
            .update(cx, |c, cx| {
                c.edit_preamble_cell_active(win_id, doc_id, 0, 1, "Q4 Revised".into(), cx)
            })
            .unwrap();
        window.render_frame(cx);
        let snap = view.read(cx).snapshot(cx).unwrap();
        assert!(snap.dirty);
        assert!(snap.header_revision > initial_header_rev);

        // Undo reverts the preamble edit and clears dirty.
        view.update(cx, |q, cx| q.undo_action(&super::UndoEdit, window, cx));
        window.render_frame(cx);
        assert!(!view.read(cx).snapshot(cx).unwrap().dirty);

        // Redo restores the preamble edit.
        view.update(cx, |q, cx| q.redo_action(&super::RedoEdit, window, cx));
        window.render_frame(cx);
        assert!(view.read(cx).snapshot(cx).unwrap().dirty);

        // Save persists the edited preamble row on disk.
        view.update(cx, |q, cx| q.save_in_place(cx));
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| !s.saving && !s.dirty)
    });
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.starts_with("Report,Q4 Revised\nGenerated,2026-11-28\nid,amount\n"),
        "saved file must preserve edited frozen header band: {saved}"
    );
}

#[gpui_kit::test]
async fn semantic_tinting_defaults_off_toggles_caches_and_preserves_distinct_a11y_labels(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("semantic.csv");
    std::fs::write(
        &path,
        "num,flag,ts,note\n42.5,true,2026-11-28T10:00:00Z,NULL\n-7,false,2026-11-28,\n100,yes,hello\n",
    )
    .unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    cx.update_window(win.into(), |_, window, cx| {
        // Off by default; cache stays empty until toggled on.
        assert!(!controller.read(cx).semantic_tinting_enabled());
        assert!(!view.read(cx).menu_check_state_for_test(cx).semantic_tinting);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).table.read(cx).delegate().semantic_cache_len(),
            0
        );

        // Distinct accessible descriptions for literal NULL vs empty vs missing/absent.
        let delegate = view.read(cx).table.read(cx).delegate();
        assert_eq!(
            delegate.cell_label(0, 4, cx).as_deref(),
            Some("note: NULL (literal NULL)")
        );
        assert_eq!(
            delegate.cell_label(1, 4, cx).as_deref(),
            Some("note: empty")
        );
        assert_eq!(
            delegate.cell_label(2, 4, cx).as_deref(),
            Some("note: Field is absent from this row.")
        );

        // Toggle semantic tinting on -> menu checkmark updates & cache populates on paint.
        view.update(cx, |q, cx| {
            q.toggle_semantic_tinting_action(&super::ToggleSemanticTinting, window, cx);
        });
        window.render_frame(cx);
        assert!(controller.read(cx).semantic_tinting_enabled());
        assert!(view.read(cx).menu_check_state_for_test(cx).semantic_tinting);
        assert!(
            view.read(cx).table.read(cx).delegate().semantic_cache_len() > 0,
            "semantic cache must populate for visible cells when enabled"
        );
        assert!(
            quarry_workbench::theme::palette_meets_wcag_aa(&controller.read(cx).active_palette()),
            "active palette semantic tokens must meet >= 4.5:1 WCAG AA contrast"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn focus_mode_at_minimum_window_size_achieves_95_percent_viewport_and_checked_menu(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("focus.csv");
    let mut csv = String::from("id,name,score\n");
    for i in 1..=50 {
        csv.push_str(&format!("{i},item_{i},{}\n", i * 10));
    }
    std::fs::write(&path, csv).unwrap();

    let controller = init_test_app(cx);
    let window_id = cx.update(|cx| controller.update(cx, |c, _| c.allocate_window()));
    let mut view_slot = None;
    let controller_clone = controller.clone();
    let win = cx.open_window(
        size(
            px(crate::MIN_WINDOW_WIDTH_PX),
            px(crate::MIN_WINDOW_HEIGHT_PX),
        ),
        |window, cx| {
            let quarry =
                cx.new(|cx| QuarryWindow::new(window_id, controller_clone.clone(), window, cx));
            view_slot = Some(quarry.clone());
            Root::new(quarry, window, cx)
        },
    );
    let view = view_slot.unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, _| c.register_window_handle(window_id, win));
    });

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    cx.update_window(win.into(), |_, window, cx| {
        window.activate_window();
        assert!(!view.read(cx).is_focus_mode());
        let normal_table_h = f32::from(window.find("table").bounds().size.height);

        // Open Find Bar, Query Bar & Cell Inspector before entering Focus Mode: entering Focus
        // Mode must close all of them so data rows still meet the >= 95% height requirement cleanly.
        view.update(cx, |q, cx| {
            q.find_bar
                .update(cx, |bar, cx| bar.open_find(false, window, cx));
            q.query_bar
                .update(cx, |bar, cx| bar.open_and_focus(window, cx));
            q.toggle_cell_inspector_action(&super::ToggleCellInspector, window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).find_bar.read(cx).is_open());
        assert!(view.read(cx).query_bar.read(cx).is_open());
        assert!(view.read(cx).cell_inspector.read(cx).is_open());

        // Enter Focus Mode.
        view.update(cx, |q, cx| {
            q.toggle_focus_mode_action(&super::ToggleFocusMode, window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).is_focus_mode());
        assert!(!view.read(cx).find_bar.read(cx).is_open());
        assert!(!view.read(cx).query_bar.read(cx).is_open());
        assert!(!view.read(cx).cell_inspector.read(cx).is_open());
        let menu_state = view.read(cx).menu_check_state_for_test(cx);
        assert!(menu_state.focus_mode);

        // Confirm checked View -> Focus Mode item in the actual global installed application menus.
        let global_menus = gpui_kit::base::GlobalState::global(cx).app_menus();
        let view_menu = global_menus
            .iter()
            .find(|m| m.name.as_ref() == "View")
            .expect("View menu");
        let focus_checked = view_menu.items.iter().any(|item| {
            matches!(
                item,
                gpui_kit::OwnedMenuItem::Action {
                    name,
                    checked: true,
                    ..
                } if name == "Focus Mode"
            )
        });
        assert!(
            focus_checked,
            "View -> Focus Mode must be checked in global app menus while active"
        );

        // Measure actual drawable content height ratio at minimum window size (860 x 540).
        let drawable_h = f32::from(window.viewport_size().height);
        let focus_table_h = f32::from(window.find("table").bounds().size.height);
        let header_h = f32::from(window.find(("col-header", 1usize)).bounds().size.height);
        assert!(
            focus_table_h > normal_table_h,
            "Focus Mode must expand grid height ({focus_table_h} > {normal_table_h})"
        );
        // Even counting the compact 26 px column header row as chrome, data rows occupy >= 95%.
        let data_rows_h = (focus_table_h - header_h).max(0.0);
        let ratio_excluding_header = data_rows_h / drawable_h;
        assert!(
            ratio_excluding_header >= 0.95,
            "Focus Mode data rows ({data_rows_h:.1}px, header={header_h:.1}px) / drawable height ({drawable_h:.1}px) = {:.2}% must be >= 95%",
            ratio_excluding_header * 100.0
        );
    })
    .unwrap();

    // Open a second window (inactive after re-activating window 1) with Focus Mode OFF, then
    // toggle a shared controller preference (Semantic Tinting) from active window 1: inactive
    // window 2 must NOT overwrite window 1's checked Focus Mode menu item!
    let (_win2, _view2) = open_test_window(cx, &controller);
    cx.update_window(win.into(), |_, window, cx| {
        window.activate_window();
        view.update(cx, |q, cx| {
            q.toggle_semantic_tinting_action(&super::ToggleSemanticTinting, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        let global_menus = gpui_kit::base::GlobalState::global(cx).app_menus();
        let view_menu = global_menus
            .iter()
            .find(|m| m.name.as_ref() == "View")
            .expect("View menu");
        let focus_still_checked = view_menu.items.iter().any(|item| {
            matches!(
                item,
                gpui_kit::OwnedMenuItem::Action {
                    name,
                    checked: true,
                    ..
                } if name == "Focus Mode"
            )
        });
        let tint_checked = view_menu.items.iter().any(|item| {
            matches!(
                item,
                gpui_kit::OwnedMenuItem::Action {
                    name,
                    checked: true,
                    ..
                } if name == "Semantic Value Tinting"
            )
        });
        assert!(
            focus_still_checked,
            "inactive window must NOT overwrite active window's checked Focus Mode menu state"
        );
        assert!(
            tint_checked,
            "Semantic Value Tinting checkmark must stay synchronized"
        );

        // Exit Focus Mode via keyboard action.
        view.update(cx, |q, cx| {
            q.toggle_focus_mode_action(&super::ToggleFocusMode, window, cx);
        });
        window.render_frame(cx);
        assert!(!view.read(cx).is_focus_mode());
        assert!(!view.read(cx).menu_check_state_for_test(cx).focus_mode);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn full_grid_lines_flush_column_padding_across_gutter_pinned_and_scrolling_columns(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grid_lines.csv");
    std::fs::write(
        &path,
        "Report,Q4 Summary\nid,customer,amount,notes\n1,Acme,120.50,Renewal\n2,Globex,84.00,Pending\n",
    )
    .unwrap();

    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    header_offset_rows: 1,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();

    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.headers.len() == 4 && s.preamble_row_count == 1)
    });

    cx.update_window(win.into(), |_, window, cx| {
        // Verify shared vertical divider contract for 0 pins, 1 pin, and 2 pins.
        assert_eq!(
            crate::grid::column_right_divider(0, 0),
            crate::grid::VerticalDivider::GutterBoundary
        );
        assert_eq!(crate::grid::column_right_divider(0, 0).width_px(), 1.0);
        assert_eq!(
            crate::grid::column_right_divider(1, 0),
            crate::grid::VerticalDivider::Hairline
        );
        assert_eq!(
            crate::grid::column_right_divider(0, 1),
            crate::grid::VerticalDivider::Hairline
        );
        assert_eq!(
            crate::grid::column_right_divider(1, 1),
            crate::grid::VerticalDivider::PinnedBoundary
        );
        assert_eq!(crate::grid::column_right_divider(1, 1).width_px(), 2.0);
        assert_eq!(
            crate::grid::column_right_divider(2, 1),
            crate::grid::VerticalDivider::Hairline
        );
        assert_eq!(
            crate::grid::column_right_divider(1, 2),
            crate::grid::VerticalDivider::Hairline
        );
        assert_eq!(
            crate::grid::column_right_divider(2, 2),
            crate::grid::VerticalDivider::PinnedBoundary
        );

        // Verify internal cell padding constants match DataTable's outer `render_th` right padding
        // so header absolute right-edge dividers align to the exact column boundary.
        assert_eq!(
            px(crate::grid::GRID_CELL_PAD_X_SINGLE_PX),
            gpui_kit::component::Size::Small.table_cell_padding().right
        );
        assert_eq!(
            px(crate::grid::GRID_CELL_PAD_X_WRAP_PX),
            gpui_kit::component::Size::Size(px(crate::WRAPPED_ROW_HEIGHT_PX))
                .table_cell_padding()
                .right
        );

        // Pin first column so gutter, pinned, and scrolling boundaries are all exercised.
        controller.update(cx, |c, cx| {
            assert_eq!(c.set_column_pinned_active(win_id, 0, true, cx), Ok(true));
        });
        window.render_frame(cx);

        let table = view.read(cx).table.clone();
        let col_count = table.read(cx).delegate().columns_count(cx);
        assert_eq!(col_count, 5, "gutter + 4 data columns");
        let zero_edges = gpui_kit::Edges::all(px(0.));
        for col_ix in 0..col_count {
            let col = table.read(cx).delegate().column(col_ix, cx);
            assert_eq!(
                col.paddings,
                Some(zero_edges),
                "column {col_ix} must have zero outer padding so full vertical grid lines connect edge-to-edge"
            );
        }

        // Toggle Word Wrap on and render a frame to ensure wrapped padding + grid lines stay clean.
        view.update(cx, |q, cx| {
            q.toggle_word_wrap_action(&super::ToggleWordWrap, window, cx);
        });
        window.render_frame(cx);
        assert!(controller.read(cx).effective_word_wrap(win_id).is_active());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn custom_toml_themes_apply_persist_import_and_fallback_on_low_contrast(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let pref_file = dir.path().join("theme-preferences");
    let sample_csv = dir.path().join("custom_theme.csv");
    std::fs::write(&sample_csv, "id,name\n1,Ada\n2,Grace\n").unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        WorkbenchController::reset_for_test_with_theme(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
            quarry_workbench::ThemePreferences::load_from(Some(pref_file.clone()), true),
            Some(home.path().to_path_buf()),
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let (handle2, view2) = open_test_window(cx, &controller);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![sample_csv.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    // 1. Open the Custom Themes dialog via action and verify it renders cleanly.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.theme_custom_action(&crate::menus::ThemeCustom, window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).editing);
    })
    .unwrap();

    // 2. Create and apply the sample custom theme (`tokyo-night.toml`).
    cx.update_window(handle.into(), |_, window, cx| {
        let resolved = controller
            .update(cx, |c, cx| c.install_sample_custom_theme(cx))
            .expect("sample custom theme must install and pass WCAG AA");
        crate::apply_resolved_theme(&resolved, cx);
        window.render_frame(cx);
        assert!(gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(resolved.source_label, "Custom (Tokyo Night)");
        assert_eq!(
            controller.read(cx).active_palette().canvas,
            quarry_workbench::Rgba::rgb(0x1a, 0x1b, 0x26)
        );
        assert_eq!(
            view.read(cx).menu_check_state_for_test(cx).theme,
            crate::menus::ThemeMenuSelection::Custom
        );
    })
    .unwrap();
    // Both windows must reflect the newly applied custom theme check state and render cleanly.
    cx.update_window(handle2.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(
            view2.read(cx).menu_check_state_for_test(cx).theme,
            crate::menus::ThemeMenuSelection::Custom
        );
    })
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&pref_file).unwrap(),
        "theme=custom:tokyo-night\n"
    );

    // 3. Import a valid external `.toml` theme and verify it applies and persists.
    let solarized_src = dir.path().join("Solarized Light.toml");
    std::fs::write(
        &solarized_src,
        "name = \"Solarized Light\"\nappearance = \"light\"\n[colors]\ncanvas = \"#fdf6e3\"\ntext = \"#3b4c52\"\naccent = \"#268bd2\"\n",
    )
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        let resolved = controller
            .update(cx, |c, cx| c.import_custom_theme(&solarized_src, cx))
            .expect("valid external custom theme should import and apply");
        crate::apply_resolved_theme(&resolved, cx);
        window.render_frame(cx);
        assert!(!gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(resolved.source_label, "Custom (Solarized Light)");
        assert_eq!(
            controller.read(cx).active_palette().canvas,
            quarry_workbench::Rgba::rgb(0xfd, 0xf6, 0xe3)
        );
    })
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&pref_file).unwrap(),
        "theme=custom:Solarized-Light\n"
    );

    // 4. Reject a low-contrast external `.toml` import and a colliding import without altering the active theme.
    let colliding_src = dir.path().join("Solarized-Light.toml");
    std::fs::write(
        &colliding_src,
        "name = \"Collision\"\n[colors]\ncanvas = \"#000000\"\ntext = \"#ffffff\"\n",
    )
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        let err = controller
            .update(cx, |c, cx| c.import_custom_theme(&colliding_src, cx))
            .expect_err("colliding import must not overwrite existing theme");
        assert!(err.contains("already exists"), "unexpected error: {err}");
        assert_eq!(
            controller.read(cx).resolved_theme().source_label,
            "Custom (Solarized Light)"
        );
        window.render_frame(cx);
    })
    .unwrap();

    let low_contrast_src = dir.path().join("Low Contrast.toml");
    std::fs::write(
        &low_contrast_src,
        "name = \"Low Contrast\"\n[colors]\ncanvas = \"#ffffff\"\ntext = \"#bbbbbb\"\n",
    )
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        let err = controller
            .update(cx, |c, cx| c.import_custom_theme(&low_contrast_src, cx))
            .expect_err("low-contrast import must fail WCAG AA validation");
        assert!(err.contains("WCAG AA"), "unexpected import error: {err}");
        assert!(
            controller
                .read(cx)
                .theme_warning()
                .is_some_and(|w| w.contains("WCAG AA"))
        );
        // Active theme stays Solarized Light.
        assert_eq!(
            controller.read(cx).resolved_theme().source_label,
            "Custom (Solarized Light)"
        );
        window.render_frame(cx);
    })
    .unwrap();

    // 5. Switch back to Tokyo Night, then break its contrast on disk and click Reload ->
    //    must fall back to built-in LIGHT with a visible WCAG AA warning.
    let themes_dir = cx.update(|cx| {
        controller
            .read(cx)
            .custom_themes_dir()
            .expect("custom themes dir")
            .to_path_buf()
    });
    cx.update_window(handle.into(), |_, window, cx| {
        let resolved = controller
            .update(cx, |c, cx| {
                c.set_theme_preference(
                    quarry_workbench::ThemePreference::Custom("tokyo-night".into()),
                    cx,
                )
            })
            .unwrap();
        crate::apply_resolved_theme(&resolved, cx);
        window.render_frame(cx);
        assert!(gpui_kit::component::Theme::global(cx).mode.is_dark());
    })
    .unwrap();

    std::fs::write(
        themes_dir.join("tokyo-night.toml"),
        "name = \"Tokyo Night Broken\"\n[colors]\ncanvas = \"#1a1b26\"\ntext = \"#24283b\"\n",
    )
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        let fallback = controller
            .update(cx, |c, cx| c.refresh_custom_themes(cx))
            .expect("reloading broken active custom theme must return Light fallback");
        crate::apply_resolved_theme(&fallback, cx);
        window.render_frame(cx);
        assert!(!gpui_kit::component::Theme::global(cx).mode.is_dark());
        assert_eq!(fallback.palette, quarry_workbench::LIGHT);
        assert_eq!(fallback.source_label, "Light (Custom theme fallback)");
        assert!(
            controller
                .read(cx)
                .theme_warning()
                .is_some_and(|w| w.contains("WCAG AA"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn custom_keybindings_apply_reload_update_menus_palette_and_recover_from_errors(
    cx: &mut TestAppContext,
) {
    use gpui_kit::Action as _;

    let dir = tempfile::tempdir().unwrap();
    let keymap_path = dir.path().join("quarry/keymap.toml");
    let sample_csv = dir.path().join("keymap_test.csv");
    std::fs::write(&sample_csv, "id,name\n1,Ada\n2,Grace\n").unwrap();

    let is_macos = cfg!(target_os = "macos");
    let has_action_key = |cx: &App, action_name: &str, key: &str| -> bool {
        cx.key_bindings().borrow().bindings().any(|b| {
            b.action().name() == action_name
                && b.keystrokes().len() == 1
                && b.keystrokes()[0].key() == key
        })
    };
    let palette_action_name = crate::menus::OpenCommandPalette.name();
    let quit_action_name = crate::menus::QuitApp.name();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller = WorkbenchController::reset_for_test_with_keymap(
            cx,
            WorkbenchSchedulerConfig {
                index_cache_enabled: false,
                ..WorkbenchSchedulerConfig::default()
            },
            Some(keymap_path.clone()),
        );
        let initial = controller.read(cx).resolved_keymap().clone();
        crate::menus::apply_keymap_bindings(&initial, cx).expect("initial defaults must bind");
        install_menus(cx);
        controller
    });
    let (handle, view) = open_test_window(cx, &controller);
    let (handle2, view2) = open_test_window(cx, &controller);

    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![sample_csv.clone()],
                OpenOptions::default(),
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| i.index_done)
    });

    // 1. Defaults active: OpenCommandPalette is bound to k, QuitApp is bound to q, base bindings intact.
    let base_count = cx.update(|cx| {
        assert!(has_action_key(cx, palette_action_name, "k"));
        assert!(!has_action_key(cx, palette_action_name, "p"));
        assert!(has_action_key(cx, quit_action_name, "q"));
        cx.key_bindings().borrow().bindings().count()
    });
    assert!(
        base_count > 30,
        "expected base + Quarry bindings, got {base_count}"
    );

    // 2. Open the Keybindings dialog and click "Create Sample Keymap" to create keymap.toml.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_keybindings_action(&crate::menus::OpenKeybindings, window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).editing);
        window.click("keybindings-create-sample", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(keymap_path.exists());
    let sample_bytes = std::fs::read(&keymap_path).unwrap();
    // Clicking "Create Sample Keymap" again must preserve the existing file.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("keybindings-create-sample", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(std::fs::read(&keymap_path).unwrap(), sample_bytes);

    // 3. Write custom overrides, click the real "Reload" button, then click "Close".
    std::fs::write(
        &keymap_path,
        "[bindings]\ncommand_palette = \"primary-p\"\ntoggle_word_wrap = \"alt-w\"\ngo_to_row_or_column = \"\"\n",
    )
    .unwrap();
    let gen_before = cx.update(|cx| view2.read(cx).last_menu_state_for_test().keymap_generation);
    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        window.click("keybindings-reload", cx);
        window.render_frame(cx);
        let resolved = controller.read(cx).resolved_keymap().clone();
        assert_eq!(resolved.override_count, 3);
        assert!(!resolved.using_fallback);
        assert!(resolved.warning.is_none());
        assert!(has_action_key(cx, palette_action_name, "p"));
        assert!(!has_action_key(cx, palette_action_name, "k"));
        assert!(has_action_key(cx, quit_action_name, "q"));
        assert_eq!(
            resolved.display_shortcut_for_command(
                quarry_workbench::CommandId::OpenCommandPalette,
                is_macos,
            ),
            Some(Some(if is_macos { "⌘P" } else { "Ctrl+P" }.to_owned()))
        );
        assert_eq!(
            resolved.display_shortcut_for_command(
                quarry_workbench::CommandId::GoToRowOrColumn,
                is_macos,
            ),
            Some(None)
        );
        window.click("keybindings-close", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|cx| view.read(cx).editing));

    // Real keystroke dispatch on Window 1: old primary-k must NOT open palette; new primary-p MUST!
    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        let fh = view.read(cx).focus_handle.clone();
        fh.focus(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle.into(), &format!("{PRIMARY_MOD}-k"));
    cx.run_until_parked();
    assert!(
        !cx.update(|cx| view.read(cx).command_palette.read(cx).is_open()),
        "old default primary-k must not open Command Palette after rebind"
    );
    cx.simulate_keystrokes(handle.into(), &format!("{PRIMARY_MOD}-p"));
    cx.run_until_parked();
    assert!(
        cx.update(|cx| view.read(cx).command_palette.read(cx).is_open()),
        "rebound primary-p must open Command Palette live"
    );
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |q, cx| {
            q.command_palette.update(cx, |p, cx| p.close(cx));
        });
        window.render_frame(cx);
    })
    .unwrap();

    // Activate Window 2 and flush window activation + render: its synced `last_menu_state` must
    // advance `keymap_generation`.
    cx.update_window(handle2.into(), |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle2.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            view2.read(cx).last_menu_state_for_test().keymap_generation > gen_before,
            "Window 2 must actually re-sync its menu state on activation after keymap reload"
        );
    })
    .unwrap();

    // 4. Reject a global override that would shadow Paste in text inputs and safely fall back.
    std::fs::write(&keymap_path, "[bindings]\nnew_window = \"primary-v\"\n").unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        view.update(cx, |q, cx| {
            q.open_keybindings_action(&crate::menus::OpenKeybindings, window, cx);
        });
        window.render_frame(cx);
        assert!(controller.read(cx).resolved_keymap().using_fallback);
        assert!(
            controller
                .read(cx)
                .keymap_warning()
                .is_some_and(|w| w.contains("text inputs"))
        );
    })
    .unwrap();
    cx.run_until_parked();

    // 5. Write a conflicting keymap.toml, click "Reload", close dialog, verify restored primary-k dispatch.
    std::fs::write(
        &keymap_path,
        "[bindings]\ncommand_palette = \"primary-f\"\n",
    )
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("keybindings-reload", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).resolved_keymap().using_fallback);
        assert!(
            controller
                .read(cx)
                .keymap_warning()
                .is_some_and(|w| w.contains("Keymap conflict"))
        );
        assert!(has_action_key(cx, palette_action_name, "k"));
        assert!(!has_action_key(cx, palette_action_name, "p"));
        window.click("keybindings-close", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        let fh = view.read(cx).focus_handle.clone();
        fh.focus(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle.into(), &format!("{PRIMARY_MOD}-k"));
    cx.run_until_parked();
    assert!(
        cx.update(|cx| view.read(cx).command_palette.read(cx).is_open()),
        "restored default primary-k must open Command Palette after conflict fallback"
    );
}

#[gpui_kit::test]
async fn in_app_updates_opt_in_prompt_and_settings_persist_offline_by_default(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let pref_path = dir.path().join("quarry/update-preferences");
    let ctx = quarry_workbench::InstallContext {
        current_version: quarry_workbench::AppVersion::parse("0.2.0-beta.8").unwrap(),
        current_build: Some(500),
        install_method: quarry_workbench::InstallMethod::LinuxDeb,
        arch: "arm64".into(),
        install_prefix: None,
    };
    let mut prefs = quarry_workbench::UpdatePreferences::load_from(Some(pref_path.clone()), true);
    prefs.record_packaged_launch(&ctx).unwrap();
    prefs.record_packaged_launch(&ctx).unwrap();
    assert!(prefs.should_show_opt_in_prompt(&ctx));

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        install_menus(cx);
        controller.update(cx, |c, cx| {
            c.set_update_state_for_test(prefs, ctx.clone(), true, cx);
        });
        controller
    });
    let (handle, view) = open_test_window(cx, &controller);

    // 1. Deferred sync opens the one-time ask-before-first-check dialog cleanly.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.maybe_open_update_opt_in_prompt(window, cx));
        window.render_frame(cx);
        assert!(view.read(cx).editing);
        window.click("update-opt-in-decline", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    assert!(
        cx.update(|cx| !controller.read(cx).update_prefs.auto_check_enabled()),
        "declining opt-in must keep automatic checks disabled"
    );
    let saved = std::fs::read_to_string(&pref_path).unwrap();
    assert!(saved.contains("auto_check=false\n"), "saved prefs: {saved}");

    // 2. Open Update Settings… via menu action, toggle both checkboxes, and verify persistence.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.update_settings_action(&crate::menus::UpdateSettings, window, cx);
        });
        window.render_frame(cx);
        window.click("update-settings-auto-toggle", cx);
        window.click("update-settings-beta-toggle", cx);
        window.render_frame(cx);
        window.click("update-settings-close", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    let reloaded = quarry_workbench::UpdatePreferences::load_from(Some(pref_path), true);
    assert!(reloaded.auto_check_enabled());
    assert!(!reloaded.include_beta_enabled(&ctx.current_version));
}

#[gpui_kit::test]
async fn in_app_updates_banner_renders_hides_in_focus_mode_and_persists_dismissal(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let pref_path = dir.path().join("quarry/update-preferences");
    let ctx = quarry_workbench::InstallContext {
        current_version: quarry_workbench::AppVersion::parse("0.2.0-beta.8").unwrap(),
        current_build: None,
        install_method: quarry_workbench::InstallMethod::LinuxDeb,
        arch: "arm64".into(),
        install_prefix: None,
    };
    let prefs = quarry_workbench::UpdatePreferences::load_from(Some(pref_path.clone()), true);
    let manifest = quarry_workbench::UpdateManifest {
        schema_version: 1,
        generated_at: "2026-12-02T02:00:00Z".into(),
        stable: None,
        beta: Some(quarry_workbench::ReleaseChannelEntry {
            version: "0.2.0-beta.9".into(),
            tag: "v0.2.0-beta.9".into(),
            build: Some(520),
            published_at: "2026-12-02T02:00:00Z".into(),
            release_notes_url: "https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.9"
                .into(),
            summary: "Adds opt-in in-app updates.".into(),
            assets: quarry_workbench::ReleaseAssets {
                linux_arm64_deb: Some(
                    "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-arm64.deb"
                        .into(),
                ),
                ..Default::default()
            },
            asset_sha256: quarry_workbench::ReleaseAssetDigests {
                linux_arm64_deb: Some("a".repeat(64)),
                ..Default::default()
            },
        }),
    };

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        install_menus(cx);
        controller.update(cx, |c, cx| {
            c.set_update_state_for_test(prefs, ctx, false, cx);
            c.apply_manifest_check_result(false, Ok(manifest), 1_800_000_000, cx);
        });
        controller
    });
    let (handle, _view) = open_test_window(cx, &controller);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(controller.read(cx).visible_available_update().is_some());
        window.click("update-banner-copy-cmd", cx);
        window.render_frame(cx);
        let clip = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(
            clip,
            format!(
                "sudo sh -eu -c 'd=$(mktemp -d /tmp/quarry-update.XXXXXX); trap \"rm -rf -- \\\"\\$d\\\"\" EXIT; chmod 0755 \"$d\" && install -m 0644 -- \"$1\" \"$d/$1\" && printf \"%s  %s\\n\" \"$2\" \"$d/$1\" | sha256sum -c - && apt-get install \"$d/$1\"' _ 'Quarry-v0.2.0-beta.9-linux-arm64.deb' '{}'",
                "a".repeat(64)
            )
        );
        window.click("update-banner-dismiss", cx);
        window.render_frame(cx);
        assert!(controller.read(cx).visible_available_update().is_none());
    })
    .unwrap();

    let reloaded = quarry_workbench::UpdatePreferences::load_from(Some(pref_path), true);
    assert_eq!(reloaded.dismissed_version.as_deref(), Some("0.2.0-beta.9"));
}

#[gpui_kit::test]
async fn in_app_updates_disabling_beta_clears_or_downgrades_offered_beta_update(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let pref_path = dir.path().join("updates.toml");
    let ctx = quarry_workbench::InstallContext {
        current_version: quarry_workbench::AppVersion::parse("0.2.0-beta.8").unwrap(),
        current_build: None,
        install_method: quarry_workbench::InstallMethod::LinuxDeb,
        arch: "arm64".into(),
        install_prefix: None,
    };
    let prefs = quarry_workbench::UpdatePreferences::load_from(Some(pref_path), true);
    let beta_only_manifest = quarry_workbench::UpdateManifest {
        schema_version: 1,
        generated_at: "2026-12-02T02:00:00Z".into(),
        stable: None,
        beta: Some(quarry_workbench::ReleaseChannelEntry {
            version: "0.2.0-beta.9".into(),
            tag: "v0.2.0-beta.9".into(),
            build: Some(520),
            published_at: "2026-12-02T02:00:00Z".into(),
            release_notes_url: "https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.9"
                .into(),
            summary: "Adds opt-in in-app updates.".into(),
            assets: quarry_workbench::ReleaseAssets {
                linux_arm64_deb: Some(
                    "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-arm64.deb"
                        .into(),
                ),
                ..Default::default()
            },
            asset_sha256: quarry_workbench::ReleaseAssetDigests {
                linux_arm64_deb: Some("a".repeat(64)),
                ..Default::default()
            },
        }),
    };

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        controller.update(cx, |c, cx| {
            c.set_update_state_for_test(prefs, ctx, false, cx);
            c.apply_manifest_check_result(false, Ok(beta_only_manifest), 1_800_000_000, cx);
        });
        controller
    });

    cx.update(|cx| {
        assert_eq!(
            controller
                .read(cx)
                .visible_available_update()
                .map(|u| u.entry.version.as_str()),
            Some("0.2.0-beta.9")
        );
        controller
            .update(cx, |c, cx| c.set_include_beta_updates(false, cx))
            .unwrap();
        assert!(controller.read(cx).available_update.is_none());
        assert!(controller.read(cx).visible_available_update().is_none());
        controller
            .update(cx, |c, cx| c.set_include_beta_updates(true, cx))
            .unwrap();
        assert_eq!(
            controller
                .read(cx)
                .visible_available_update()
                .map(|u| u.entry.version.as_str()),
            Some("0.2.0-beta.9")
        );
    });
}

#[gpui_kit::test]
async fn in_app_updates_production_window_startup_opens_opt_in_prompt_without_panic(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let pref_path = dir.path().join("quarry/update-preferences");
    let ctx = quarry_workbench::InstallContext {
        current_version: quarry_workbench::AppVersion::parse("0.2.0-beta.8").unwrap(),
        current_build: Some(500),
        install_method: quarry_workbench::InstallMethod::MacOsSparkleBundle,
        arch: "arm64".into(),
        install_prefix: None,
    };
    let mut prefs = quarry_workbench::UpdatePreferences::load_from(Some(pref_path), true);
    prefs.record_packaged_launch(&ctx).unwrap();
    prefs.record_packaged_launch(&ctx).unwrap();
    assert!(prefs.should_show_opt_in_prompt(&ctx));

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        install_menus(cx);
        controller.update(cx, |c, cx| {
            c.set_update_state_for_test(prefs, ctx, true, cx);
        });
        // Exercise the exact production `open_quarry_window` startup path (no manual helper call).
        crate::open_quarry_window(controller.clone(), Vec::new(), None, cx);
        controller
    });
    cx.run_until_parked();

    assert!(
        cx.update(|cx| !controller.read(cx).update_opt_in_prompt_pending),
        "production open_quarry_window must consume and display the second-launch opt-in prompt"
    );
}

#[gpui_kit::test]
async fn in_app_updates_failed_pref_write_surfaces_error_and_preserves_committed_state(
    cx: &mut TestAppContext,
) {
    let ctx = quarry_workbench::InstallContext {
        current_version: quarry_workbench::AppVersion::parse("0.2.0-beta.8").unwrap(),
        current_build: None,
        install_method: quarry_workbench::InstallMethod::LinuxDeb,
        arch: "arm64".into(),
        install_prefix: None,
    };
    // persist_enabled=true with path=None guarantees every write returns Err(no writable dir).
    let prefs = quarry_workbench::UpdatePreferences::load_from(None, true);

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        install_menus(cx);
        controller.update(cx, |c, cx| {
            c.set_update_state_for_test(prefs, ctx.clone(), false, cx);
        });
        controller
    });
    let (handle, view) = open_test_window(cx, &controller);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.update_settings_action(&crate::menus::UpdateSettings, window, cx);
        });
        window.render_frame(cx);
        window.click("update-settings-auto-toggle", cx);
        window.render_frame(cx);
        window.click("update-settings-beta-toggle", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        let c = controller.read(cx);
        assert!(
            !c.update_prefs.auto_check_enabled(),
            "failed write must leave auto_check rolled back to false"
        );
        assert!(
            c.update_prefs.include_beta_enabled(&ctx.current_version),
            "failed write must leave include_beta rolled back to default true for prerelease"
        );
        assert!(
            c.update_prefs.load_error.is_some(),
            "failed preference write must surface an error message in Update Settings"
        );
    });
}

#[gpui_kit::test]
async fn in_app_updates_sparkle_relaunch_retries_after_wait_and_isolates_ordinary_quit(
    cx: &mut TestAppContext,
) {
    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        install_menus(cx);
        controller
    });
    let (_handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1) Simulate an active inline edit blocking Sparkle relaunch -> Wait keeps review armed.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.set_window_editing(win_id, true, cx);
            c.queue_sparkle_quit_review_for_test(cx);
            let wait = c.request_sparkle_quit(cx);
            assert!(matches!(wait, Some(CloseReviewAction::Wait { .. })));
            assert!(
                c.has_pending_sparkle_quit_review(),
                "Wait must keep pending_sparkle_quit_review armed for retry"
            );
            // Clearing the edit allows retry to finalize quit with for_sparkle=true.
            c.set_window_editing(win_id, false, cx);
            let proceed = c.request_sparkle_quit(cx);
            assert!(matches!(proceed, Some(CloseReviewAction::Proceed)));
            assert_eq!(c.take_quit_complete(), (true, true));
        });
    });

    // 2) Ordinary Cmd+Q must finalize with for_sparkle=false so it never hijacks a deferred block.
    cx.update(|cx| {
        let controller2 =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        controller2.update(cx, |c, cx| {
            let proceed = c.request_quit(cx);
            assert!(matches!(proceed, CloseReviewAction::Proceed));
            assert_eq!(c.take_quit_complete(), (true, false));
        });
    });
}

#[gpui_kit::test]
async fn in_app_updates_failed_background_check_advances_throttle(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let pref_path = dir.path().join("quarry/update-preferences");
    let ctx = quarry_workbench::InstallContext {
        current_version: quarry_workbench::AppVersion::parse("0.2.0-beta.8").unwrap(),
        current_build: None,
        install_method: quarry_workbench::InstallMethod::LinuxDeb,
        arch: "arm64".into(),
        install_prefix: None,
    };
    let mut prefs = quarry_workbench::UpdatePreferences::load_from(Some(pref_path.clone()), true);
    prefs.set_auto_check(true).unwrap();
    assert!(prefs.should_run_background_check(&ctx, 1_800_000_000));

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        let controller =
            WorkbenchController::reset_for_test(cx, WorkbenchSchedulerConfig::default());
        controller.update(cx, |c, cx| {
            c.set_update_state_for_test(prefs, ctx.clone(), false, cx);
            // Simulate dispatching a background check that subsequently fails.
            let _ = c.update_prefs.set_last_checked_unix(1_800_000_000);
            c.apply_manifest_check_result(
                false,
                Err(quarry_workbench::UpdateCheckError::SignatureVerificationFailed),
                1_800_000_001,
                cx,
            );
        });
        controller
    });

    cx.update(|cx| {
        let c = controller.read(cx);
        assert!(
            !c.update_prefs
                .should_run_background_check(&ctx, 1_800_000_000 + 60),
            "failed background check must still honor 24h throttle"
        );
    });
}

#[gpui_kit::test]
fn combine_v2_folder_align_drift_report_and_accessibility_semantics(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("part10.csv"), "b;a;c\n10;x;z\n").unwrap();
    std::fs::write(dir.path().join("part2.csv"), "a,b\n2,y\n").unwrap();
    std::fs::write(dir.path().join("._part2.csv"), "appledouble").unwrap();
    std::fs::write(dir.path().join("part3.csv.gz"), b"\x1f\x8b\x08\x00").unwrap();

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("welcome-combine", cx);
        window.render_frame(cx);
        assert!(window.find("combine-add-folder").visible());
        assert!(window.find("combine-sort-natural").visible());
    })
    .unwrap();

    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.combine_expand_folder(dir.path().to_path_buf(), "*.csv".to_owned(), 0, cx);
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).combine();
        !wf.busy() && wf.paths.len() == 2
    });

    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.combine_set_schema_mode(quarry_core::CombineSchemaMode::AlignByHeader, cx);
        });
    });

    // Drive the actual source-column checkbox and Check Files button through the GPUI dialog.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("combine-source-file-toggle", cx);
        window.render_frame(cx);
        window.click("combine-check", cx);
        window.render_frame(cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).combine();
        !wf.busy() && wf.plan.is_some()
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("combine-schema-select").visible());
        assert!(window.find("combine-header-match-select").visible());
        assert!(window.find("combine-depth-select").visible());
        assert!(window.find("combine-delimiter-select").visible());
        assert!(window.find("combine-encoding-select").visible());
        assert!(window.find("combine-source-file-toggle").visible());
        let snap = snapshots(window);
        for expected_label in [
            "Schema mode",
            "Header matching mode",
            "Folder recursion depth",
            "Field delimiter",
            "Character encoding",
            "Move part2.csv up",
            "Move part10.csv down",
            "Remove part10.csv",
        ] {
            assert!(
                snap.iter().any(|el| el.label() == Some(expected_label)),
                "expected accessible label {expected_label:?} in Combine dialog snapshots"
            );
        }
    })
    .unwrap();

    // Verify frozen expansion exclusions and schema drift report state rendered by the dialog.
    cx.update(|cx| {
        let wf = controller.read(cx).combine();
        let exp = wf.expansion_report.as_ref().expect("expansion report");
        assert_eq!(exp.compressed_excluded, 1);
        assert_eq!(exp.apple_double_skipped, 1);
        assert!(
            exp.exclusions
                .iter()
                .any(|e| e.relative_path == "part3.csv.gz" && e.detail == "excluded: compressed")
        );
        let plan = wf.plan.as_ref().expect("combine plan");
        assert_eq!(plan.drift.union_headers, vec!["a", "b", "c"]);
        assert_eq!(
            plan.drift.source_file_column.as_deref(),
            Some("_source_file")
        );
        assert!(plan.drift.mixed_delimiters);
        assert!(plan.drift.reserialized);
        assert_eq!(plan.drift.files_with_drift, 2);
        assert!(
            plan.drift
                .entries
                .iter()
                .any(|e| e.display_name == "part10.csv" && e.reordered)
        );
    });

    // Destination inside expanded folder matching `*.csv` is rejected.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.combine_prepare_destination(dir.path().join("combined.csv"), cx);
        });
    });
    assert!(cx.update(|cx| controller.read(cx).combine().destination.is_none()));

    // Writing to a sibling directory produces the exact aligned union + `_source_file`.
    let out_path = out_dir.path().join("combined.csv");
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.combine_prepare_destination(out_path.clone(), cx);
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).combine();
        !wf.busy() && wf.space.is_some()
    });
    cx.update(|cx| {
        controller.update(cx, |c, cx| c.combine_start_write(cx));
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).combine();
        !wf.busy() && wf.result.is_some()
    });
    assert_eq!(
        std::fs::read_to_string(&out_path).unwrap(),
        "a,b,c,_source_file\n2,y,,part2.csv\nx,10,z,part10.csv\n"
    );
    finish_workflow_in_grid(cx, handle, &view, "combine-open-result", &out_path);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_combine_dialog_now(window, cx));
        window.render_frame(cx);
        assert!(window.find("combine-check").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn join_preview_redesign_shows_early_preview_match_rates_zero_match_explanations_and_wide_table(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let main_path = dir.path().join("WideOrders.csv");
    let add_path = dir.path().join("WidePayments.csv");
    let disjoint_path = dir.path().join("Disjoint.csv");
    let out_path = dir.path().join("WideJoined.csv");

    // Build a 68-column wide join (36 main columns + 32 additional columns) with:
    // - populated column 21 (`m21`: "main21_1") alongside genuinely empty column 22 (`m22`: "")
    // - populated trailing column 68 (`p32`: "tail68_1") past the 64-column page boundary
    let main_headers: Vec<String> = std::iter::once("order_id".to_owned())
        .chain((2..=36).map(|i| format!("m{i}")))
        .collect();
    let make_main_row = |id: usize| -> String {
        std::iter::once(id.to_string())
            .chain((2..=36).map(|i| {
                if i == 22 {
                    String::new()
                } else {
                    format!("main{i}_{id}")
                }
            }))
            .collect::<Vec<_>>()
            .join(",")
    };
    std::fs::write(
        &main_path,
        format!(
            "{}\n{}\n{}\n{}\n",
            main_headers.join(","),
            make_main_row(1),
            make_main_row(2),
            make_main_row(3),
        ),
    )
    .unwrap();

    let add_headers: Vec<String> = std::iter::once("order_id".to_owned())
        .chain((2..=32).map(|i| format!("p{i}")))
        .collect();
    let make_add_row = |id: usize| -> String {
        std::iter::once(id.to_string())
            .chain((2..=32).map(|i| format!("pay{i}_{id}")))
            .collect::<Vec<_>>()
            .join(",")
    };
    std::fs::write(
        &add_path,
        format!(
            "{}\n{}\n{}\n",
            add_headers.join(","),
            make_add_row(1),
            make_add_row(2),
        ),
    )
    .unwrap();
    std::fs::write(&disjoint_path, "order_id,p2\n999,none\n").unwrap();

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.open_join_dialog_now(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.join_set_file_side(0, main_path.clone(), cx).unwrap();
            c.join_set_file_side(1, add_path.clone(), cx).unwrap();
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).join();
        !wf.busy() && wf.headers[0].is_some() && wf.headers[1].is_some()
    });

    // Pre-analysis early preview renders output columns & sample rows only (no match rates).
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("join-preview").visible());
        assert!(window.try_find("join-early-preview").is_some());
        assert!(window.try_find("join-plan-summary").is_none());
        assert!(window.try_find(("join-side-summary", 0usize)).is_none());
        assert!(window.try_find(("join-side-rate", 0usize)).is_none());
        let early_row1 = window
            .find(("join-early-table-scroll", 1usize))
            .label()
            .unwrap_or_default()
            .to_owned();
        assert!(early_row1.contains("order_id: 1"));
        assert!(early_row1.contains("m21: main21_1"));
        assert!(early_row1.contains("m22: (empty)"));
        // Verify no provisional percentages appear anywhere in rendered snapshots before analysis.
        assert!(
            !snapshots(window)
                .iter()
                .any(|el| el.label().is_some_and(|l| l.contains('%'))),
            "early preview must not display provisional percentages"
        );
    })
    .unwrap();

    // Click the actual Preview button in the GPUI dialog.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("join-preview", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).join();
        !wf.busy() && wf.plan.is_some()
    });

    // Verify rendered match-rate summary cards, populated column 21 vs empty column 22,
    // horizontal scrolling, and column paging to reach column 65..68.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("join-early-preview").is_none());
        assert!(window.try_find("join-plan-summary").is_some());
        assert!(window.try_find("join-zero-match-badge").is_none());
        assert!(window.try_find("join-zero-match-banner").is_none());

        let main_card = window
            .find(("join-side-summary", 0usize))
            .label()
            .unwrap_or_default()
            .to_owned();
        let add_card = window
            .find(("join-side-summary", 1usize))
            .label()
            .unwrap_or_default()
            .to_owned();
        assert!(
            main_card.contains("WideOrders.csv") && main_card.contains("2 / 3 matched (66.7%)"),
            "unexpected Main summary label: {main_card}"
        );
        assert!(
            add_card.contains("WidePayments.csv") && add_card.contains("2 / 2 matched (100%)"),
            "unexpected Additional summary label: {add_card}"
        );
        assert_eq!(
            window.find(("join-side-rate", 0usize)).label(),
            Some("66.7%")
        );
        assert_eq!(
            window.find(("join-side-rate", 1usize)).label(),
            Some("100%")
        );

        // Page 1 row 1 must show populated column 21 (`m21`) alongside genuinely empty column 22 (`m22`).
        let page1_row1 = window
            .find(("join-preview-table-scroll", 1usize))
            .label()
            .unwrap_or_default()
            .to_owned();
        assert!(
            page1_row1.contains("m21: main21_1"),
            "column 21 must be populated, got: {page1_row1}"
        );
        assert!(
            page1_row1.contains("m22: (empty)"),
            "column 22 must remain genuinely empty, got: {page1_row1}"
        );

        // Scroll the dialog body down so the preview table and paging buttons are in viewport,
        // then scroll the wide table horizontally to bring column 21 into view.
        window.scroll(
            "join-dialog-scroll",
            ScrollDelta::Pixels(point(px(0.), px(-400.))),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find(("join-preview-hdr", 0usize)).visible());
        assert!(!window.find(("join-preview-hdr", 20usize)).visible());
        window.scroll(
            "join-preview-table-scroll",
            ScrollDelta::Pixels(point(px(-1800.), px(0.))),
            cx,
        );
        window.render_frame(cx);
        assert!(
            !window.find(("join-preview-hdr", 0usize)).visible(),
            "horizontal scrolling should move column 1 off-screen"
        );
        assert!(
            window.find(("join-preview-hdr", 20usize)).visible(),
            "horizontal scrolling should reveal column 21 (`m21`)"
        );

        // Page columns forward via the rendered button to inspect columns 65–68 (`p29`..`p32`).
        assert!(window.find("join-preview-cols-next").visible());
        window.click("join-preview-cols-next", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(("join-preview-hdr", 64usize)).label(),
            Some("p29")
        );
        assert_eq!(
            window.find(("join-preview-hdr", 67usize)).label(),
            Some("p32")
        );
        let page2_row1 = window
            .find(("join-preview-table-scroll", 1usize))
            .label()
            .unwrap_or_default()
            .to_owned();
        assert!(
            page2_row1.contains("p29: pay29_1") && page2_row1.contains("p32: pay32_1"),
            "page 2 should display populated columns 65..68, got: {page2_row1}"
        );
    })
    .unwrap();

    // Perform a file-to-file write and confirm early preview does not reappear during or after write.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.join_prepare_destination(out_path.clone(), cx).unwrap();
        });
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("join-run", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("join-early-preview").is_none(),
            "early preview must not reappear while writing"
        );
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).join();
        !wf.busy() && wf.result.is_some()
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("join-early-preview").is_none(),
            "early preview must not reappear after a completed file-to-file join"
        );
        assert!(window.try_find("join-result").is_some());
    })
    .unwrap();
    assert!(out_path.exists());

    // Switch Additional input to disjoint keys and click through all 4 join modes via UI buttons,
    // asserting the rendered zero-match badge and Role::Alert explanation banner on screen.
    cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.join_set_file_side(1, disjoint_path.clone(), cx).unwrap();
        });
    });
    wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
        let wf = controller.read(cx).join();
        !wf.busy() && wf.headers[1].is_some()
    });

    for (mode_ix, expected_fragment) in [
        (0usize, "WideOrders.csv"), // Left
        (1usize, "empty"),          // Inner
        (2usize, "Disjoint.csv"),   // Right
        (3usize, "Full Outer"),     // Full Outer
    ] {
        cx.update_window(handle.into(), |_, window, cx| {
            // Scroll back to top of dialog body to click the join mode button.
            window.scroll(
                "join-dialog-scroll",
                ScrollDelta::Pixels(point(px(0.), px(600.))),
                cx,
            );
            window.render_frame(cx);
            window.click(("join-mode", mode_ix), cx);
            window.render_frame(cx);
            window.click("join-preview", cx);
            window.render_frame(cx);
        })
        .unwrap();
        wait_for_ui(cx, handle, &controller, &view, |_, _, cx| {
            let wf = controller.read(cx).join();
            !wf.busy() && wf.plan.is_some()
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("join-zero-match-badge").is_some());
            let banner = window
                .find("join-zero-match-banner")
                .label()
                .unwrap_or_default()
                .to_owned();
            assert!(
                banner.contains(expected_fragment),
                "mode_ix {mode_ix} rendered alert banner {banner:?} did not mention {expected_fragment:?}"
            );
            assert_eq!(window.find(("join-side-rate", 0usize)).label(), Some("0%"));
            assert_eq!(window.find(("join-side-rate", 1usize)).label(), Some("0%"));
        })
        .unwrap();
    }
}

fn encode_test_zstd(data: &[u8], checksum: bool) -> Vec<u8> {
    use zstd_safe::{CCtx, CParameter, InBuffer, OutBuffer, zstd_sys::ZSTD_EndDirective};

    let mut cctx = CCtx::create();
    cctx.set_parameter(CParameter::ChecksumFlag(checksum))
        .unwrap();
    cctx.set_pledged_src_size(Some(data.len() as u64)).unwrap();
    let mut out = Vec::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    let mut in_buf = InBuffer::around(data);
    loop {
        let mut out_buf = OutBuffer::around(chunk.as_mut_slice());
        let remaining = cctx
            .compress_stream2(&mut out_buf, &mut in_buf, ZSTD_EndDirective::ZSTD_e_end)
            .unwrap();
        let written = out_buf.pos();
        out.extend_from_slice(&chunk[..written]);
        if remaining == 0 && in_buf.pos == data.len() {
            break;
        }
    }
    out
}

#[gpui_kit::test]
fn zstd_compressed_lifecycle_checksum_notice_and_storage_preference(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let pref_file = dir.path().join("prefs/storage-preferences");

    let csv = b"id,city,temp\n1,Quito,18.5\n2,Lima,22.0\n3,Bogota,15.2\n";
    let zst_nock = dir.path().join("weather_nock.csv.zst");
    let zst_nock_2 = dir.path().join("weather_nock_2.csv.zst");
    let zst_ck = dir.path().join("weather_ck.csv.zst");
    std::fs::write(&zst_nock, encode_test_zstd(csv, false)).unwrap();
    std::fs::write(&zst_nock_2, encode_test_zstd(csv, false)).unwrap();
    std::fs::write(&zst_ck, encode_test_zstd(csv, true)).unwrap();

    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::apply_light_theme(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        let prefs = quarry_workbench::StoragePreferences::load_from(Some(pref_file.clone()), true);
        WorkbenchController::reset_for_test_with_prefs(
            cx,
            WorkbenchSchedulerConfig {
                working_directory: scratch.path().to_path_buf(),
                custom_working_directory: true,
                index_cache_enabled: false,
                defer_gzip_decompression: true,
                ..WorkbenchSchedulerConfig::default()
            },
            prefs,
        )
    });
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    // 1. Open checksum-free .csv.zst by default: shows Zstandard read-only label and
    //    "Integrity: structural only (no checksum)", then decompresses cleanly.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![zst_nock.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.find("gzip-start-decompress").visible());
        window.click("gzip-start-decompress", cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| {
            i.is_compressed && !i.compressed_pending && !i.compressed_preview && i.index_done
        })
    });

    cx.update(|cx| {
        let q = view.read(cx);
        let snap = q.snapshot(cx).unwrap();
        let label = snap.compressed_label.as_deref().unwrap_or("");
        assert!(label.contains("Zstandard (read-only)"), "{label}");
        assert!(
            label.contains("Integrity: structural only (no checksum)"),
            "{label}"
        );
        assert!(!q.command_enabled(quarry_workbench::CommandId::Save, cx));
        assert!(q.command_enabled(quarry_workbench::CommandId::SaveAs, cx));
        assert_eq!(
            quarry_workbench::compressed::uncompressed_name(&zst_nock),
            dir.path().join("weather_nock.csv")
        );
    });

    // Reject .csv.zst Save As destination, and succeed to uncompressed .csv.
    let bad_dest = dir.path().join("copy.csv.zst");
    let good_dest = dir.path().join("copy.csv");
    let bad_save = cx.update(|cx| {
        controller.update(cx, |c, cx| {
            c.start_save_active(win_id, None, Some(bad_dest.clone()), None, cx)
        })
    });
    assert!(
        bad_save.is_err(),
        "expected .csv.zst Save As to be rejected"
    );

    cx.update(|cx| {
        controller
            .update(cx, |c, cx| {
                c.start_save_active(win_id, None, Some(good_dest.clone()), None, cx)
            })
            .unwrap();
    });
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| !i.saving) && good_dest.exists()
    });
    assert_eq!(std::fs::read(&good_dest).unwrap(), csv);

    // 2. Open Temporary Storage & Index Cache dialog, toggle Require Zstandard checksums on,
    //    and confirm persistence + rejection of checksum-free .csv.zst while checksummed opens.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.temporary_storage_action(&crate::menus::TemporaryStorage, window, cx)
        });
        window.render_frame(cx);
        assert!(
            window
                .find("storage-require-zstd-checksum-toggle")
                .visible()
        );
        window.click("storage-require-zstd-checksum-toggle", cx);
        window.render_frame(cx);
        window.click("storage-close", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        assert!(controller.read(cx).require_zstd_checksum());
    });
    let reloaded = quarry_workbench::StoragePreferences::load_from(Some(pref_file), true);
    assert_eq!(reloaded.require_zstd_checksum, Some(true));
    assert!(reloaded.require_zstd_checksum());

    // Opening a fresh checksum-free .csv.zst must now fail with a checksum error.
    cx.update(|cx| {
        let outcome = controller.update(cx, |c, cx| {
            c.open_paths(
                win_id,
                vec![zst_nock_2.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                cx,
            )
        });
        let err = outcome.expect_err("expected checksum-free .zst to be rejected");
        assert!(err.text.contains("content checksum"), "{err:?}");
    });

    // Opening checksummed .csv.zst still succeeds and has no structural-only warning.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![zst_ck.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
        window.click("gzip-start-decompress", cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|i| {
            i.is_compressed && !i.compressed_pending && !i.compressed_preview && i.index_done
        })
    });

    cx.update(|cx| {
        let snap = view.read(cx).snapshot(cx).unwrap();
        let label = snap.compressed_label.as_deref().unwrap_or("");
        assert!(label.contains("Zstandard (read-only)"), "{label}");
        assert!(
            !label.contains("structural only"),
            "checksummed zst should not show structural-only notice: {label}"
        );
    });
}

#[gpui_kit::test]
fn row_gutter_width_grows_automatically_as_indexing_and_filtered_rows_advance(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fifteen_thousand.csv");
    {
        use std::io::Write as _;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        writeln!(f, "id,code").unwrap();
        for i in 1..=15_000u32 {
            writeln!(f, "{i},SHP").unwrap();
        }
        f.flush().unwrap();
    }

    let controller = init_test_app(cx);
    let (handle, view) = open_test_window(cx, &controller);
    let win_id = cx.update(|cx| view.read(cx).window_id);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.available_rows == 15_000)
    });

    // 1. After background indexing finishes 15,000 rows (5 digits -> 75.5 px), DataTable col 0
    //    must have refreshed automatically from the 58.0 px preview width without switching tabs.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let table = view.read(cx).table.clone();
        let expected_5 = px(5.0 * 9.5 + 28.0);
        assert_eq!(
            px(table.read(cx).delegate().gutter_width_px(cx)),
            expected_5,
            "delegate gutter width for 15,000 rows (5 digits)"
        );
        assert_eq!(
            table.read(cx).col_width(0),
            Some(expected_5),
            "DataTable column 0 width must refresh automatically once indexing grows past 3 digits"
        );
        let header_w = f32::from(window.find(("col-header", 0usize)).bounds().size.width);
        assert!(
            (header_w - f32::from(expected_5)).abs() < 1.0,
            "rendered gutter header width ({header_w}) must match expected {expected_5:?}"
        );

        // 2. Drive a real header resize drag on column 1 (without releasing the mouse button),
        //    so DataTable holds a live uncommitted drag width while delegate.widths still has
        //    the original 124 px. Select a cell, then advance indexing past 72M rows AND discover
        //    a new trailing column in the same update: gutter must widen to 104 px while preserving
        //    the in-progress drag width both immediately after refresh and after mouse-up.
        table.update(cx, |t, cx| {
            t.set_selected_cell(3, 1, cx);
            cx.notify();
        });
        window.render_frame(cx);
        let col1_header = window.find(("col-header", 1usize)).bounds();
        let drag_start = point(col1_header.right() - px(2.0), col1_header.center().y);
        let drag_activate = point(drag_start.x + px(10.0), drag_start.y);
        let drag_target = point(drag_start.x + px(80.0), drag_start.y);
        window.dispatch_event(
            MouseDownEvent {
                position: drag_start,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            MouseMoveEvent {
                position: drag_activate,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            MouseMoveEvent {
                position: drag_target,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);

        let dragged_col_1 = table.read(cx).col_width(1).expect("column 1 live width");
        assert!(
            f32::from(dragged_col_1) > 190.0,
            "live header drag must widen column 1 in DataTable before mouse-up (got {dragged_col_1:?})"
        );
        assert_eq!(
            table.read(cx).delegate().width_for_source_col(0),
            124.0,
            "delegate width must still be uncommitted before mouse-up"
        );

        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).expect("active document");
            doc.index = None;
            doc.progress.rows_scanned = 72_000_001; // 1 header + 72,000,000 data rows
            doc.ensure_column_count(3); // simultaneous column discovery during indexing
            cx.notify();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        window.render_frame(cx);

        let expected_8 = px(8.0 * 9.5 + 28.0);
        assert_eq!(
            table.read(cx).col_width(0),
            Some(expected_8),
            "DataTable column 0 width must widen to 104 px for 72M rows (8 digits)"
        );
        assert_eq!(
            table.read(cx).col_width(1),
            Some(dragged_col_1),
            "gutter + column-discovery refresh must preserve an in-progress column resize drag"
        );

        // Release the mouse button without moving further: the dragged width must stay committed.
        window.dispatch_event(
            MouseUpEvent {
                position: drag_target,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            table.read(cx).col_width(1),
            Some(dragged_col_1),
            "releasing the resize drag after a background gutter refresh must keep the dragged width"
        );
        assert!(
            (table.read(cx).delegate().width_for_source_col(0) - f32::from(dragged_col_1)).abs()
                < 0.5,
            "committed delegate width must match the dragged width after mouse-up"
        );
        let header_w = f32::from(window.find(("col-header", 0usize)).bounds().size.width);
        assert!(
            (header_w - f32::from(expected_8)).abs() < 1.0,
            "rendered gutter header width ({header_w}) must match expected {expected_8:?}"
        );

        // 3. Run a real filter matching row 15,000, then simulate structural indexing lagging behind
        //    at 500 rows: the filtered view must keep the gutter wide enough for row 15,000 (5 digits),
        //    and expose the full rendered body row label.
        controller
            .update(cx, |c, cx| {
                c.start_filter_active(
                    win_id,
                    quarry_core::FilterQuery::single(
                        0,
                        quarry_core::FilterOperator::Equals,
                        b"15000".to_vec(),
                    ),
                    cx,
                )
            })
            .expect("start filter");
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.filter_active && s.filter_done && !s.filter_running && s.available_rows == 1
        })
    });

    cx.update_window(handle.into(), |_, window, cx| {
        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).expect("active document");
            doc.index = None;
            doc.progress.rows_scanned = 501;
            cx.notify();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        window.render_frame(cx);
        let table = view.read(cx).table.clone();
        let expected_5 = px(5.0 * 9.5 + 28.0);
        assert_eq!(
            table.read(cx).col_width(0),
            Some(expected_5),
            "filtered view with a deep row match (15,000) must keep the gutter wide enough even when available_data_rows() is smaller"
        );
        assert_eq!(
            table.read(cx).delegate().cell_label(0, 0, cx).as_deref(),
            Some("Row 15000"),
            "rendered body gutter cell must expose the full 5-digit row label"
        );

        // 4. Verify an 8-digit body row label (50,000,001) renders inside a 104 px gutter body cell.
        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).expect("active document");
            if let Some(first) = doc.filtered_rows.first_mut() {
                let mut deep = (**first).clone();
                deep.row = 50_000_001;
                *first = std::sync::Arc::new(deep);
            }
            cx.notify();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        window.render_frame(cx);
        let expected_8 = px(8.0 * 9.5 + 28.0);
        assert_eq!(
            table.read(cx).col_width(0),
            Some(expected_8),
            "8-digit filtered body match must widen column 0 to 104 px"
        );
        assert_eq!(
            table.read(cx).delegate().cell_label(0, 0, cx).as_deref(),
            Some("Row 50000001"),
            "rendered body gutter cell must expose the full 8-digit row label"
        );
        let gutter_body_w = snapshots(window)
            .iter()
            .find(|el| el.label() == Some("Row 50000001"))
            .map(|el| f32::from(el.bounds().size.width));
        assert!(
            gutter_body_w.is_some_and(|w| (w - f32::from(expected_8)).abs() < 1.0),
            "rendered body gutter cell for Row 50000001 must have width ~{expected_8:?}, got {gutter_body_w:?}"
        );

        // 5. Reordering columns with distinct widths via PanelEvent::Columns (which refreshes
        //    the table before sync_from_controller runs) must keep each source column's own width
        //    without swapping, including when revealing a previously hidden column ahead of others.
        let col0_w = px(230.0);
        let col1_w = px(95.0);
        let col2_w = px(175.0);
        table.update(cx, |t, cx| {
            t.delegate_mut()
                .set_widths(&[expected_8, col0_w, col1_w, col2_w], cx);
            super::refresh_grid_table(t, false, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(table.read(cx).col_width(1), Some(col0_w));
        assert_eq!(table.read(cx).col_width(2), Some(col1_w));
        assert_eq!(table.read(cx).col_width(3), Some(col2_w));

        let panels = view.read(cx).panels.clone();
        // Pure reorder [0, 1, 2] -> [1, 0, 2] (same column count): must not swap widths.
        panels.update(cx, |_, cx| {
            cx.emit(super::panels::PanelEvent::Columns {
                order: vec![1, 0, 2],
                shown: vec![true, true, true],
            });
        });
    })
    .unwrap();
    cx.run_until_parked();

    let col0_w = px(230.0);
    let col1_w = px(95.0);
    let col2_w = px(175.0);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        window.render_frame(cx);
        let table = view.read(cx).table.clone();
        assert_eq!(
            table.read(cx).col_width(1),
            Some(col1_w),
            "reordered source col 1 must keep its 95 px width (not swap with col 0)"
        );
        assert_eq!(
            table.read(cx).col_width(2),
            Some(col0_w),
            "reordered source col 0 must keep its 230 px width (not swap with col 1)"
        );
        assert_eq!(
            table.read(cx).col_width(3),
            Some(col2_w),
            "source col 2 must keep its 175 px width"
        );

        // Hide source col 0, then reveal it ahead of [1, 2]: every column must retain its width.
        let panels = view.read(cx).panels.clone();
        panels.update(cx, |_, cx| {
            cx.emit(super::panels::PanelEvent::Columns {
                order: vec![1, 0, 2],
                shown: vec![false, true, true],
            });
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        window.render_frame(cx);
        let table = view.read(cx).table.clone();
        assert_eq!(table.read(cx).col_width(1), Some(col1_w));
        assert_eq!(table.read(cx).col_width(2), Some(col2_w));

        let panels = view.read(cx).panels.clone();
        panels.update(cx, |_, cx| {
            cx.emit(super::panels::PanelEvent::Columns {
                order: vec![0, 1, 2],
                shown: vec![true, true, true],
            });
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        window.render_frame(cx);
        let table = view.read(cx).table.clone();
        assert_eq!(
            table.read(cx).col_width(1),
            Some(col0_w),
            "revealed source col 0 must keep its 230 px width"
        );
        assert_eq!(
            table.read(cx).col_width(2),
            Some(col1_w),
            "source col 1 must still have its 95 px width after revealing col 0 ahead of it"
        );
        assert_eq!(
            table.read(cx).col_width(3),
            Some(col2_w),
            "source col 2 must still have its 175 px width"
        );
    })
    .unwrap();
}

#[test]
fn toolbar_row_input_width_scales_from_ten_digit_baseline_and_clamps() {
    assert_eq!(super::row_input_width_px(0, 1), 109.0);
    assert_eq!(super::row_input_width_px(1, 1), 109.0);
    assert_eq!(super::row_input_width_px(72_000_000, 8), 109.0);
    assert_eq!(super::row_input_width_px(9_999_999_999, 10), 109.0);
    assert_eq!(super::row_input_width_px(10_000_000_000, 1), 118.0);
    assert_eq!(super::row_input_width_px(50, 12), 126.0);
    assert_eq!(super::row_input_width_px(u64::MAX, 20), 168.0);
}

#[gpui_kit::test]
fn toolbar_row_input_fits_large_row_numbers_and_expands_on_overflow(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("rows.csv");
    std::fs::write(&csv, b"id,name\n1,alpha\n2,beta\n3,gamma\n").unwrap();

    let controller = init_test_app(cx);
    let win_id = cx.update(|cx| controller.update(cx, |c, _| c.allocate_window()));
    let mut view = None;
    let controller_clone = controller.clone();
    let handle = cx.open_window(size(px(1280.), px(800.)), |window, cx| {
        let quarry = cx.new(|cx| QuarryWindow::new(win_id, controller_clone.clone(), window, cx));
        view = Some(quarry.clone());
        Root::new(quarry, window, cx)
    });
    let view = view.unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, _| c.register_window_handle(win_id, handle));
    });
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![csv.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();

    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });

    // 1. Baseline width starts at 109 px; type "50000000" via real simulated input.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let input_w = f32::from(window.find("row-input").bounds().size.width);
        assert!(
            (input_w - 109.0).abs() < 1.0,
            "row-input baseline width must be ~109 px, got {input_w}px"
        );

        window.click("row-input", cx);
        window.press(&format!("{PRIMARY_MOD}-a"), cx);
        window.input("50000000", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let row_input = view.read(cx).row_input.clone();
        assert_eq!(row_input.read(cx).value().as_ref(), "50000000");
        let w8 = f32::from(window.find("row-input").bounds().size.width);
        assert!(
            (w8 - 109.0).abs() < 1.0,
            "8-digit input must keep stable 109 px width, got {w8}px"
        );
        assert_eq!(
            row_input.read(cx).scroll_offset().x,
            px(0.),
            "8-digit row number '50000000' must fit without horizontal scroll while typing"
        );

        // 2. Typing 2 more digits (10 total) keeps width stable at 109 px without scrolling.
        window.input("90", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let row_input = view.read(cx).row_input.clone();
        assert_eq!(row_input.read(cx).value().as_ref(), "5000000090");
        let w10 = f32::from(window.find("row-input").bounds().size.width);
        assert!(
            (w10 - 109.0).abs() < 1.0,
            "10-digit input must keep stable 109 px width, got {w10}px"
        );
        assert_eq!(
            row_input.read(cx).scroll_offset().x,
            px(0.),
            "10-digit row number must fit without horizontal scroll while typing"
        );

        // 3. Typing 2 more digits (12 total) triggers InputEvent::Change expansion to 126 px.
        window.input("12", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let row_input = view.read(cx).row_input.clone();
        assert_eq!(row_input.read(cx).value().as_ref(), "500000009012");
        let w12 = f32::from(window.find("row-input").bounds().size.width);
        assert!(
            (w12 - 126.0).abs() < 1.0,
            "12-digit input must expand to ~126 px via InputEvent::Change, got {w12}px"
        );
        assert_eq!(
            row_input.read(cx).scroll_offset().x,
            px(0.),
            "12-digit row number must fit without horizontal scroll after expanding"
        );

        // 4. Backspacing back down to 8 digits shrinks row-input back to the 109 px baseline.
        for _ in 0..4 {
            window.press("backspace", cx);
        }
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let row_input = view.read(cx).row_input.clone();
        assert_eq!(row_input.read(cx).value().as_ref(), "50000000");
        let w_back = f32::from(window.find("row-input").bounds().size.width);
        assert!(
            (w_back - 109.0).abs() < 1.0,
            "backspacing to 8 digits must return to ~109 px, got {w_back}px"
        );

        // 5. Growing available_rows past 10 digits widens row-input even when value is "1".
        window.press(&format!("{PRIMARY_MOD}-a"), cx);
        window.input("1", cx);
        controller.update(cx, |c, cx| {
            let doc = c.active_document_mut(win_id).expect("active document");
            doc.index = None;
            doc.progress.rows_scanned = 10_000_000_001;
            cx.notify();
        });
        view.update(cx, |q, cx| q.sync_from_controller(window, cx));
        window.render_frame(cx);
        let w_11_rows = f32::from(window.find("row-input").bounds().size.width);
        assert!(
            (w_11_rows - 118.0).abs() < 1.0,
            "11-digit document row count must widen row-input to ~118 px, got {w_11_rows}px"
        );
    })
    .unwrap();

    // 6. Narrow window wrapping must not crush row-input below its computed width.
    let mut vcx = gpui_kit::VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_resize(size(px(640.), px(600.)));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let w_narrow = f32::from(window.find("row-input").bounds().size.width);
        assert!(
            (w_narrow - 118.0).abs() < 1.0,
            "narrow wrapped toolbar must not shrink row-input below 118 px, got {w_narrow}px"
        );
    });
}

#[test]
fn duplicate_preview_banner_formats_large_counts_with_thousands_separators() {
    assert_eq!(
        super::format_duplicate_preview_banner(&super::workbench::DuplicatePreviewInfo {
            duplicate_rows: 1_148_159,
            unique_rows: 51_841,
            total_rows: 1_200_000,
        }),
        "Found 1,148,159 extra duplicate rows (51,841 unique of 1,200,000 total)."
    );
    assert_eq!(
        super::format_duplicate_preview_banner(&super::workbench::DuplicatePreviewInfo {
            duplicate_rows: 1,
            unique_rows: 1_000,
            total_rows: 1_001,
        }),
        "Found 1 extra duplicate row (1,000 unique of 1,001 total)."
    );
}

#[gpui_kit::test]
fn duplicates_banner_and_removal_status_format_large_counts_with_separators(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("orders_large_dupes.csv");
    let mut body = String::from("order_id,customer_id,amount\n");
    for i in 0..2_500_u64 {
        let cust = (i % 1_050) + 1;
        body.push_str(&format!("ORD-{i:05},CUST-{cust:04},10.00\n"));
    }
    std::fs::write(&csv, body).unwrap();

    let controller = init_test_app(cx);
    let win_id = cx.update(|cx| controller.update(cx, |c, _| c.allocate_window()));
    let mut view = None;
    let controller_clone = controller.clone();
    let handle = cx.open_window(size(px(1280.), px(800.)), |window, cx| {
        let quarry = cx.new(|cx| QuarryWindow::new(win_id, controller_clone.clone(), window, cx));
        view = Some(quarry.clone());
        Root::new(quarry, window, cx)
    });
    let view = view.unwrap();
    cx.update(|cx| {
        controller.update(cx, |c, _| c.register_window_handle(win_id, handle));
    });
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![csv.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..OpenOptions::default()
                },
                None,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.total_rows == 2_500)
    });

    // Open Duplicates dialog, switch from whole-row to column 2 (`customer_id`), and run scan.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("toolbar-duplicates", cx);
        window.render_frame(cx);
        window.click("dup-all-fields", cx);
        window.render_frame(cx);
        window.click(("dup-col", 1usize), cx);
        window.render_frame(cx);
        window.click("apply-duplicates", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, window, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.duplicate_preview.is_some())
            && window.find("confirm-remove-duplicates").visible()
    });

    // Assert formatted counts in both the rendered alert banner and the preview status notice.
    let expected_banner = "Found 1,450 extra duplicate rows (1,050 unique of 2,500 total).";
    let expected_review = "Review 1,450 extra duplicate rows before removal.";
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("duplicate-preview-banner").label(),
            Some(expected_banner)
        );
        assert_eq!(window.find("status-banner").label(), Some(expected_review));
        window.click("confirm-remove-duplicates", cx);
    })
    .unwrap();
    wait_for_ui(cx, handle, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.duplicate_preview.is_none() && s.total_rows == 1_050 && s.index_done)
    });

    // Assert formatted count in the rendered post-removal status banner.
    let expected_removed =
        "Removed 1,450 extra duplicate rows. Save to keep the change, or discard changes.";
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("status-banner").label(), Some(expected_removed));
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_export_uses_live_options_and_releases_document_on_close(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mapped.csv");
    let csv = "code,customer.name,qty,private\n007,Ada,3,omit\n019,Renée,2,hidden\n";
    std::fs::write(&path, csv).unwrap();
    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.clone()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..Default::default()
                },
                None,
                window,
                cx,
            )
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    cx.update_window(win.into(), |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        window.dispatch_action(Box::new(super::ExportJson), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("json-check").visible());
        for id in [
            "json-lines-format",
            "json-nested",
            "json-auto",
            "json-fields-page",
        ] {
            window.click(id, cx);
            window.render_frame(cx);
        }
        window.click(("json-include", 3usize), cx);
        window.render_frame(cx);
        window.click("json-copy", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
        !controller.read(cx).json().busy()
            && cx.read_from_clipboard().and_then(|c| c.text()).as_deref() != Some("before")
    });
    let expected = concat!(
        "{\"code\":\"007\",\"customer\":{\"name\":\"Ada\"},\"qty\":3}\n",
        "{\"code\":\"019\",\"customer\":{\"name\":\"Renée\"},\"qty\":2}\n"
    );
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(expected)
    );
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("json-close", cx);
        window.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(
            window, cx
        ));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            assert!(!q.editing);
            assert!(q.command_enabled(quarry_workbench::CommandId::ExportJson, cx));
            q.apply_display_range((0, 0), (1, 1), window, cx);
            q.open_json_export(true, window, cx);
        });
        window.render_frame(cx);
        assert!(window.find("json-copy").visible());
        window.click("json-copy", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
        !controller.read(cx).json().busy()
            && cx.read_from_clipboard().and_then(|c| c.text()).as_deref() != Some(expected)
    });
    let selection = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(selection.contains("\"customer.name\": \"Renée\""));
    assert!(!selection.contains("private") && !selection.contains("qty"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), csv);
}

fn json_grid_fixture(
    cx: &mut TestAppContext,
    path: &std::path::Path,
    rows: &str,
) -> (
    WindowHandle<Root>,
    Entity<QuarryWindow>,
    Entity<WorkbenchController>,
) {
    std::fs::write(path, rows).unwrap();
    let controller = init_test_app(cx);
    let (win, view) = open_test_window(cx, &controller);
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(
                vec![path.to_owned()],
                OpenOptions {
                    header_mode: HeaderMode::FirstRow,
                    ..Default::default()
                },
                None,
                window,
                cx,
            )
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    (win, view, controller)
}

fn open_json_fixture(
    cx: &mut TestAppContext,
    path: &std::path::Path,
    rows: &str,
) -> (
    WindowHandle<Root>,
    Entity<QuarryWindow>,
    Entity<WorkbenchController>,
) {
    let (win, view, controller) = json_grid_fixture(cx, path, rows);
    cx.update_window(win.into(), |_, window, cx| {
        window.dispatch_action(Box::new(super::ExportJson), cx);
    })
    .unwrap();
    cx.run_until_parked();
    (win, view, controller)
}

#[gpui_kit::test]
fn json_review_quit_approval_rechecks_a_new_export(cx: &mut TestAppContext) {
    use quarry_workbench::json_export::{Action, Request};
    let dir = tempfile::tempdir().unwrap();
    let (_, view, controller) =
        json_grid_fixture(cx, &dir.path().join("quit.csv"), "id,qty\n007,2\n008,3\n");
    cx.update(|cx| {
        let window = view.read(cx).window_id;
        controller.update(cx, |c, cx| {
            let doc = c.scheduler().active_document(window).unwrap();
            c.apply_cell_edit(window, doc, 1, 1, "9".into(), cx).unwrap();
            let CloseReviewAction::ConfirmTab { review_token, .. } = c.request_quit(cx) else {
                panic!("expected the dirty document prompt");
            };
            assert!(c.claim_workflow_dialog(super::workbench::WorkflowDialogKind::Json, window, cx));
            let input = c.json_input(window, doc).unwrap();
            let request = Request {
                mapping: input.default_mapping(0),
                scope: 0,
                input,
                action: Action::Write(dir.path().join("result.json"), None),
            };
            c.json_start(window, doc, request, cx).unwrap();
            assert!(c.json().busy());
            let result = c.approve_discard_in_review(review_token, cx);
            assert!(
                matches!(&result, CloseReviewAction::Wait { message } if message.contains("active file operations")),
                "{result:?}"
            );
            assert_eq!(c.take_quit_complete(), (false, false));
            assert_eq!(c.scheduler().active_document(window), Some(doc));
            c.json().cancel();
        });
    });
}

#[gpui_kit::test]
fn json_review_copy_and_export_follow_structural_validity_before_preview(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) =
        open_json_fixture(cx, &dir.path().join("fields.csv"), "id,qty\n007,2\n008,3\n");
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
        for (button, invalid) in [("json-none", true), ("json-all", false)] {
            w.click(button, cx);
            w.render_frame(cx);
            for id in ["json-copy", "json-export"] {
                assert_eq!(
                    w.find(id).disabled() == Some(true),
                    invalid,
                    "{button}: {id}"
                );
            }
            assert_ne!(w.find("json-check").disabled(), Some(true));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_review_renamed_key_leaves_filtered_bulk_actions(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, view, controller) = open_json_fixture(
        cx,
        &dir.path().join("keys.csv"),
        "id,legacy_code\n007,2\n008,3\n",
    );
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
    })
    .unwrap();
    for (step, text) in ["legacy", "legacy", "legacy_name", "cur", "current"]
        .into_iter()
        .enumerate()
    {
        cx.update_window(win.into(), |_, w, cx| {
            w.render_frame(cx);
            match step {
                0 | 2 => w.click(("json-field-key", 0usize), cx),
                1 => w.click("json-field-search", cx),
                // Keep typing through both matching and non-matching edits.
                _ => (),
            }
            cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
            w.press(&format!("{PRIMARY_MOD}-a"), cx);
            w.press(&format!("{PRIMARY_MOD}-v"), cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("json-none").label(),
            Some("Exclude all 1 search results")
        );
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(("json-include", 0usize)).is_none());
        assert!(w.try_find(("json-include", 1usize)).is_some());
        w.click("json-none", cx);
        w.render_frame(cx);
        w.click("json-copy", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
        cx.read_from_clipboard()
            .and_then(|i| i.text())
            .is_some_and(|s| s.contains("007"))
    });
    let text = cx.read_from_clipboard().and_then(|i| i.text()).unwrap();
    assert!(
        text.contains("\"current\": \"007\"") && !text.contains("legacy"),
        "{text}"
    );
}

#[gpui_kit::test]
fn json_review_compact_preview_applies_types_to_visible_fields(cx: &mut TestAppContext) {
    apply_from_json_preview(cx, false);
}

#[gpui_kit::test]
fn json_review_compact_preview_applies_example_to_visible_fields(cx: &mut TestAppContext) {
    apply_from_json_preview(cx, true);
}

fn apply_from_json_preview(cx: &mut TestAppContext, example: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (win, view, controller) = open_json_fixture(
        cx,
        &dir.path().join("compact.csv"),
        "id,qty\n007,2\n008,3\n",
    );
    let apply = if example {
        "json-match-apply"
    } else {
        "json-apply-types"
    };
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        if example {
            w.click("json-example-page", cx);
            w.render_frame(cx);
            cx.write_to_clipboard(ClipboardItem::new_string(r#"{"id":"","qty":1}"#.into()));
            w.click("json-example-paste", cx);
        } else {
            w.click("json-suggest", cx);
        }
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, w, _| {
        w.try_find(apply)
            .is_some_and(|b| b.disabled() != Some(true))
    });
    let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
    vcx.simulate_resize(size(px(610.), px(600.)));
    vcx.run_until_parked();
    vcx.update(|w, cx| {
        w.render_frame(cx);
        w.click("json-toggle-preview", cx);
        w.render_frame(cx);
        assert!(w.find("json-pane-sample").visible());
        w.click(apply, cx);
        w.render_frame(cx);
        assert!(w.try_find("json-field-search").is_some());
        assert!(w.try_find("json-pane-sample").is_none());
    });
}

#[gpui_kit::test]
fn json_missing_selection_keeps_the_window_usable_and_never_widens_scope(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, view, _) = json_grid_fixture(
        cx,
        &dir.path().join("selection.csv"),
        "seq,note\n1,one\n2,two\n",
    );
    cx.update_window(win.into(), |_, w, cx| {
        view.update(cx, |q, cx| {
            q.toggle_focus_mode_action(&super::ToggleFocusMode, w, cx);
            assert!(q.is_focus_mode());
            q.controller
                .update(cx, |c, cx| c.select_cell_active(q.window_id, None, cx));
            assert!(q.command_enabled(super::CommandId::ExportJson, cx));
            q.open_json_export(true, w, cx);
            assert!(!q.editing);
        });
        w.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(w, cx));
        assert_eq!(
            w.find("status-banner").label(),
            Some("Select the cells to export again.")
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        view.update(cx, |q, cx| {
            q.apply_display_range((0, 0), (1, 0), w, cx);
            q.open_json_export(true, w, cx);
        });
        w.render_frame(cx);
        assert!(w.find("json-source").label().unwrap().contains("1 field"));
        assert!(w.find("json-copy").visible());
    })
    .unwrap();
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn json_file_menu_gives_the_dialog_immediate_keyboard_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = json_grid_fixture(cx, &dir.path().join("menu.csv"), "id,name\n007,Ada\n");
    assert_menu_dialog_escape(cx, win, 1, "Export to JSON…", "json-close");
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn file_workflow_menu_gives_the_dialog_immediate_keyboard_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = json_grid_fixture(cx, &dir.path().join("menu.csv"), "id,name\n007,Ada\n");
    for (label, button) in [
        ("Inspect File & Recovery…", "inspect-close"),
        ("Combine Files…", "combine-close"),
        ("Join Files…", "join-close"),
        ("Split File…", "split-close"),
        ("Temporary Storage…", "storage-close"),
        ("Open Section…", "section-cancel"),
    ] {
        assert_menu_dialog_escape(cx, win, 1, label, button);
    }
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn settings_menu_gives_the_dialog_immediate_keyboard_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = json_grid_fixture(cx, &dir.path().join("menu.csv"), "id,name\n007,Ada\n");
    assert_menu_dialog_escape(cx, win, 0, "About Quarry", "about-close");
    assert_menu_dialog_escape(cx, win, 0, "Update Settings…", "update-settings-close");
    assert_menu_dialog_escape(cx, win, 4, "Keybindings…", "keybindings-close");
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn edit_menu_gives_the_dialog_immediate_keyboard_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, view, _) = json_grid_fixture(cx, &dir.path().join("menu.csv"), "id,name\n007,Ada\n");
    cx.update_window(win.into(), |_, w, cx| {
        view.update(cx, |q, cx| q.apply_display_range((0, 0), (0, 0), w, cx));
    })
    .unwrap();
    assert_menu_dialog_escape(cx, win, 2, "Edit Selected Cell…", "cancel-cell-edit");
    assert_menu_dialog_escape(
        cx,
        win,
        2,
        "Rename Selected Column Header…",
        "cancel-header-rename",
    );
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn data_menu_gives_the_dialog_immediate_keyboard_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = json_grid_fixture(cx, &dir.path().join("menu.csv"), "id,name\n007,Ada\n");
    for (label, button) in [
        ("Sort Rows…", "cancel-sort"),
        ("Find & Remove Duplicates…", "cancel-duplicates"),
        ("Clean Selected Columns…", "cancel-cleanup"),
        ("Insert Rows…", "cancel-insert"),
        ("Insert Columns…", "cancel-insert"),
        ("Move Selected Columns…", "cancel-move"),
        ("Split Selected Column…", "cancel-split"),
        ("Combine Selected Columns…", "cancel-combine"),
    ] {
        assert_menu_dialog_escape(cx, win, 3, label, button);
    }
}

#[cfg(target_os = "linux")]
fn assert_menu_dialog_escape(
    cx: &mut TestAppContext,
    win: WindowHandle<Root>,
    menu: usize,
    label: &str,
    button: &'static str,
) {
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("app-menu-bar").within(menu).click("menu", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        let item = snapshots(w)
            .into_iter()
            .find(|e| e.label() == Some(label))
            .unwrap_or_else(|| panic!("missing menu item {label}"));
        if !item.visible() {
            w.scroll("popup-menu", ScrollDelta::Lines(point(0., -18.)), cx);
            w.render_frame(cx);
        }
        w.within("popup-menu")
            .click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find(button).visible(), "{label} did not open");
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(
            !gpui_kit::component::WindowExt::has_active_dialog(w, cx),
            "Escape did not close {label}"
        );
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn json_cell_menu_gives_the_dialog_immediate_keyboard_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, view, _) = json_grid_fixture(cx, &dir.path().join("menu.csv"), "id,name\n007,Ada\n");
    cx.update_window(win.into(), |_, w, cx| {
        view.update(cx, |q, cx| {
            q.handle_grid_action(
                crate::GridAction::CellContextMenu {
                    table_row: 0,
                    table_col: 1,
                    source_row: 1,
                    source_col: 0,
                    position: point(px(200.), px(100.)),
                },
                w,
                cx,
            );
        });
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        let item = snapshots(w)
            .into_iter()
            .find(|e| e.label() == Some("Export Selection to JSON…"))
            .unwrap();
        w.within("popup-menu")
            .click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("json-close").visible());
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(w, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_arrays_never_require_a_hidden_nesting_separator(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, view, controller) = open_json_fixture(
        cx,
        &dir.path().join("rows.csv"),
        "id,name\n007,Ada\n008,Kim\n",
    );
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-nested", cx);
        w.render_frame(cx);
        let separator = snapshots(w)
            .into_iter()
            .find(|e| e.label() == Some("Nesting separator"))
            .unwrap();
        w.within("dialog")
            .click(separator.path().last().unwrap().clone(), cx);
        w.press(&format!("{PRIMARY_MOD}-a"), cx);
        w.press("backspace", cx);
        w.render_frame(cx);
        w.click("json-shape", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.press("down", cx);
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("json-nested").is_none());
        w.click("json-check", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, w, cx| {
        !controller.read(cx).json().busy() && w.try_find("json-status").is_some()
    });
    cx.update_window(win.into(), |_, w, _| {
        let message = w.find("json-status").label().unwrap().to_string();
        assert!(message.contains("2 rows validated"), "{message}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_type_controls_only_consider_included_fields(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = open_json_fixture(
        cx,
        &dir.path().join("types.csv"),
        "count,note\n7,one\n8,two\n",
    );
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
        w.click(("json-include", 1usize), cx);
        w.render_frame(cx);
        w.click(("json-field-type", 0usize), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.press("down", cx);
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-output-page", cx);
        w.render_frame(cx);
        assert_eq!(w.find("json-suggest").disabled(), Some(true));
        assert!(
            w.find("json-suggest")
                .label()
                .is_some_and(|name| name.contains("included field to String"))
        );
        #[cfg(target_os = "linux")]
        assert_eq!(w.find("json-suggest").role(), Some(gpui_kit::Role::Status));
        w.click("json-auto", cx);
        w.render_frame(cx);
        assert_ne!(w.find("json-suggest").disabled(), Some(true));
        assert_eq!(w.find("json-suggest").role(), Some(gpui_kit::Role::Button));
        // The previously focused field dropdown no longer exists on Output.
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(w, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_accessibility_names_scope_and_announces_check_result(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shipments.csv");
    let (win, view, controller) = open_json_fixture(cx, &path, "order,city\n007,Lima\n008,Seoul\n");
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        let source = w.find("json-source");
        let name = source.label().expect("name the source and scope");
        assert!(
            name.contains("shipments.csv") && name.contains("2 rows") && name.contains("2 fields"),
            "{name}"
        );
        w.click("json-check", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, w, cx| {
        !controller.read(cx).json().busy()
            && w.try_find("json-status").is_some_and(|s| {
                s.label()
                    .is_some_and(|t| t.contains("2 rows validated") && t.contains("bytes"))
            })
    });
    cx.update_window(win.into(), |_, w, _| {
        assert_eq!(w.find("json-status").role(), Some(gpui_kit::Role::Status))
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_review_suggestions_apply_only_accepted_types_and_match_clipboard(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typed.csv");
    let (win, view, controller) =
        open_json_fixture(cx, &path, "id,qty,paid\n250,2,true\n251,4,false\n");
    for apply in [false, true] {
        cx.update_window(win.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("json-suggest", cx);
        })
        .unwrap();
        wait_for_ui(cx, win, &controller, &view, |_, w, _| {
            w.try_find("json-apply-types").is_some()
        });
        cx.update_window(win.into(), |_, window, cx| {
            assert!(window.try_find(("json-suggestion", 0usize)).is_none());
            assert!(window.try_find("json-export").is_none());
            assert!(window.try_find(("json-suggestion", 1usize)).is_some());
            window.click(("json-suggestion", 2usize), cx);
            window.render_frame(cx);
            window.click(
                if apply {
                    "json-apply-types"
                } else {
                    "json-suggest-back"
                },
                cx,
            );
            window.render_frame(cx);
            if apply {
                window.click(("json-down", 0usize), cx);
                window.render_frame(cx);
            }
            cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
            window.click("json-copy", cx);
        })
        .unwrap();
        wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
            !controller.read(cx).json().busy()
                && cx.read_from_clipboard().and_then(|i| i.text()).as_deref() != Some("before")
        });
        let output = cx.read_from_clipboard().and_then(|i| i.text()).unwrap();
        assert!(output.contains(r#""id": "250""#));
        assert!(output.contains(r#""paid": "true""#));
        assert_eq!(output.contains(r#""qty": 2"#), apply, "{output}");
        assert_eq!(output.find("\"qty\"") < output.find("\"id\""), apply);
    }
    for (tab, copy, expected) in [
        ("json-pane-types", "json-copy-types", "\"qty\": number"),
        (
            "json-pane-schema",
            "json-copy-schema",
            "\"type\": [\"integer\", \"null\"]",
        ),
        ("json-pane-command", "json-cli", "--type '#2=integer'"),
    ] {
        cx.update_window(win.into(), |_, window, cx| {
            window.click(tab, cx);
        })
        .unwrap();
        wait_for_ui(cx, win, &controller, &view, |_, w, _| {
            w.try_find(copy).is_some_and(|f| f.disabled() != Some(true))
        });
        cx.update_window(win.into(), |_, w, cx| w.click(copy, cx))
            .unwrap();
        let value = cx.read_from_clipboard().and_then(|i| i.text()).unwrap();
        assert!(value.contains(expected), "{value}");
    }
}

#[gpui_kit::test]
fn json_review_issues_outside_preview_and_fix_with_enter(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("check.csv");
    let (win, view, controller) =
        open_json_fixture(cx, &path, "id,qty\n007,2\n008,3\n009,4\n010,N/A\n");
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
        w.click(("json-field-type", 1usize), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        for key in ["down", "down", "enter"] {
            w.render_frame(cx);
            w.press(key, cx);
        }
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-check", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, w, _| {
        w.try_find(("json-fix", 1usize)).is_some()
    });
    cx.update_window(win.into(), |_, w, cx| {
        let status = w.find("json-status");
        assert_eq!(status.role(), Some(gpui_kit::Role::Alert));
        assert!(
            status
                .label()
                .is_some_and(|s| s.contains("1 invalid cell across 1 column"))
        );
        assert!(
            w.find(("json-issue", 1usize))
                .value()
                .is_some_and(|s| s.contains("Data row 4, column 2") && !s.contains("N/A"))
        );
        w.click("json-copy-issues", cx);
        let value = cx.read_from_clipboard().and_then(|i| i.text()).unwrap();
        assert!(
            value.contains("Data row 4, column 2") && !value.contains("N/A"),
            "{value}"
        );
        w.click(("json-fix", 1usize), cx);
        w.render_frame(cx);
        assert!(w.try_find(("json-field-type", 0usize)).is_none());
        w.click("json-values-page", cx);
        w.render_frame(cx);
        let marker = snapshots(w)
            .into_iter()
            .find(|e| e.label() == Some("New null marker"))
            .unwrap();
        w.within("dialog")
            .click(marker.path().last().unwrap().clone(), cx);
        cx.write_to_clipboard(ClipboardItem::new_string("N/A".into()));
        w.press(&format!("{PRIMARY_MOD}-v"), cx);
        w.render_frame(cx);
        w.press("enter", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(("json-remove-marker", 0usize)).is_some());
        assert!(w.try_find("json-pane-errors").is_none());
        w.click("json-copy", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
        !controller.read(cx).json().busy()
            && cx
                .read_from_clipboard()
                .and_then(|i| i.text())
                .is_some_and(|t| t.contains("\"qty\": null"))
    });
}

#[gpui_kit::test]
fn json_example_distinguishes_selected_children_from_whole_cells(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, view, controller) = open_json_fixture(
        cx,
        &dir.path().join("customers.csv"),
        "customer,customer.name\n\"{\"\"extra\"\":true}\",Ada\n",
    );
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-example-page", cx);
    })
    .unwrap();
    for (example, whole) in [
        (r#"{"customer":{"name":""}}"#, false),
        (r#"{"customer":{}}"#, true),
    ] {
        cx.update_window(win.into(), |_, w, cx| {
            w.render_frame(cx);
            cx.write_to_clipboard(ClipboardItem::new_string(example.into()));
            w.click("json-example-paste", cx);
        })
        .unwrap();
        wait_for_ui(cx, win, &controller, &view, |_, w, _| {
            w.try_find("json-match-apply")
                .is_some_and(|e| e.disabled() != Some(true))
        });
        cx.update_window(win.into(), |_, w, cx| {
            assert_eq!(
                w.try_find("json-whole-cell").is_some_and(|el| el.visible()),
                whole
            );
            w.click("json-match-back", cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn json_match_example_reviews_columns_and_preserves_original_mapping_until_apply(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("api.csv");
    let csv = "user_id,name,paid,private\n007,Mira,true,redacted\n008,Ada,false,secret\n";
    let (win, view, controller) = open_json_fixture(cx, &path, csv);
    let example = r#"{"user":{"id":"00000","name":"Value from example"},"paid":false}"#;
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-example-page", cx);
        w.render_frame(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(
            r#"{"unknown":42,"name":""}"#.into(),
        ));
        w.click("json-example-paste", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, w, _| {
        w.try_find("json-match-apply").is_some() && w.try_find("json-show-unmatched").is_some()
    });
    cx.update_window(win.into(), |_, w, cx| {
        assert_eq!(
            w.try_find("json-match-apply").unwrap().disabled(),
            Some(true)
        );
        assert!(w.try_find("json-export").is_none());
        // AT-SPI uses the native value for static labels.
        assert_eq!(w.find("json-match-count").value(), Some("1 of 2 matched"));
        let partial = w.find("json-partial-preview");
        assert_eq!(partial.role(), Some(gpui_kit::Role::Status));
        assert!(
            partial
                .label()
                .is_some_and(|s| s.contains("1 field to match"))
        );
        w.click("json-show-unmatched", cx);
        w.render_frame(cx);
        assert!(w.find(("json-match-source", 0usize)).visible());
        assert_eq!(w.find("json-copy-sample").disabled(), Some(true));
        w.click("json-match-back", cx);
        w.render_frame(cx);
        assert!(w.try_find("json-copy").is_some());
    })
    .unwrap();
    for apply in [false, true] {
        cx.update_window(win.into(), |_, w, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(example.into()));
            w.click("json-example-paste", cx);
        })
        .unwrap();
        wait_for_ui(cx, win, &controller, &view, |_, w, _| {
            w.try_find("json-match-apply")
                .is_some_and(|e| e.disabled() != Some(true))
        });
        cx.update_window(win.into(), |_, w, cx| {
            assert!(w.try_find(("json-match-source", 1usize)).is_some());
            assert!(w.try_find(("json-match-type", 0usize)).is_some());
            assert_eq!(
                cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
                Some(example)
            );
            w.click(
                if apply {
                    "json-match-apply"
                } else {
                    "json-match-back"
                },
                cx,
            );
            w.render_frame(cx);
            w.click("json-copy", cx);
        })
        .unwrap();
        wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
            !controller.read(cx).json().busy()
                && cx
                    .read_from_clipboard()
                    .and_then(|i| i.text())
                    .is_some_and(|s| s.contains("Mira"))
        });
        let output = cx.read_from_clipboard().and_then(|i| i.text()).unwrap();
        assert!(!output.contains("Value from example"));
        assert_eq!(output.contains("\"user\": {"), apply, "{output}");
        assert_eq!(output.contains("redacted"), !apply, "{output}");
        assert_eq!(output.contains("\"paid\": true"), apply, "{output}");
        assert!(output.contains("\"007\""));
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), csv);
}

#[gpui_kit::test]
fn json_picker_restores_modal_keyboard_navigation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.csv");
    let (win, view, _) = open_json_fixture(cx, &path, "id,name\n007,Ada\n");
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-export", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    cx.update_window(win.into(), |_, w, cx| {
        // The OS may reactivate the application window with focus at the
        // document root rather than on the (now disabled) triggering button.
        view.read(cx).focus_handle.clone().focus(w, cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("json-close").visible());
        w.press("tab", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(w, cx));
    })
    .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "id,name\n007,Ada\n");
}

#[gpui_kit::test]
fn json_tiled_window_keeps_export_actions_inside_the_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) =
        open_json_fixture(cx, &dir.path().join("tiled.csv"), "id,qty\n007,2\n008,4\n");
    let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
    // Tiling compositors can give a window less than its requested minimum.
    for (width, height) in [
        (493., 288.),
        (860., 310.),
        (610., 410.),
        (493., 450.),
        (860., 398.),
    ] {
        vcx.simulate_resize(size(px(width), px(height)));
        vcx.run_until_parked();
        vcx.update(|w, cx| {
            w.render_frame(cx);
            let status = w.find("json-status").bounds();
            for id in [
                "json-load",
                "json-save",
                "json-close",
                "json-check",
                "json-copy",
                "json-export",
            ] {
                let control = w.find(id);
                let bounds = control.bounds();
                assert!(
                    control.visible()
                        && bounds.origin.x >= px(0.)
                        && bounds.origin.y >= status.bottom()
                        && bounds.size.width > px(0.)
                        && bounds.right() <= px(width)
                        && bounds.bottom() <= px(height - 16.),
                    "{id} outside {width} x {height}: {bounds:?}"
                );
            }
            if height == 288. {
                let editor = w.find("json-short-editor").bounds();
                assert!(editor.size.height >= px(64.));
                assert!(editor.bottom() <= status.top());
                let export = w.find("json-export").bounds();
                let before = w.find("json-lines-format").bounds();
                w.scroll(
                    "json-short-editor",
                    ScrollDelta::Pixels(point(px(0.), px(-68.))),
                    cx,
                );
                w.render_frame(cx);
                let after = w.find("json-lines-format").bounds();
                assert!(
                    after.origin.y < before.origin.y && after.bottom() <= editor.bottom(),
                    "{editor:?} {before:?} {after:?}"
                );
                assert_eq!(w.find("json-export").bounds(), export);
            }
        });
    }
}

#[gpui_kit::test]
fn json_narrow_mapping_and_preview_have_room_and_keep_settings_across_resize(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact.csv");
    let (win, _, _) = open_json_fixture(cx, &path, "id,qty\n007,2\n008,4\n");
    let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
    vcx.simulate_resize(size(px(610.), px(600.)));
    vcx.run_until_parked();
    vcx.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("json-output-page").visible());
        assert!(w.try_find("json-pane-sample").is_none());
        w.click("json-lines-format", cx);
        w.render_frame(cx);
        assert!(w.try_find("json-indent").is_none());
        let export = w.find("json-export").bounds();
        assert!(
            export.origin.x > px(420.) && export.bottom() <= px(600.),
            "{export:?}"
        );
        w.click("json-toggle-preview", cx);
        w.render_frame(cx);
        assert!(w.find("json-pane-sample").visible());
        assert!(w.try_find("json-output-page").is_none());
        w.click("json-pane-schema", cx);
        w.render_frame(cx);
        assert!(w.find("json-copy-schema").visible());
        w.click("json-toggle-preview", cx);
        w.render_frame(cx);
        assert!(w.find("json-output-page").visible());
        assert!(w.try_find("json-indent").is_none());
    });
    vcx.simulate_resize(size(px(1100.), px(700.)));
    vcx.run_until_parked();
    vcx.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("json-output-page").visible());
        assert!(w.find("json-copy-schema").visible());
        assert!(w.try_find("json-toggle-preview").is_none());
        assert!(w.try_find("json-indent").is_none());
    });
}

#[gpui_kit::test]
fn json_preset_header_review_requires_a_decision_and_replays_that_decision(
    cx: &mut TestAppContext,
) {
    use quarry_core::json_export::{Kind, Mapping};
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("new.csv");
    let profile = dir.path().join("old.json");
    let headers = ["qty", "user", "unused"].map(|s| Some(s.to_owned()));
    let mut mapping = Mapping::new(&headers, 0..3);
    mapping.fields[0].kind = Kind::Integer;
    mapping.fields[1].key = "who".into();
    mapping.fields[2].included = false;
    mapping.save_profile(&profile, &headers).unwrap();
    let (win, view, controller) = open_json_fixture(cx, &csv, "secret,user,qty\ninternal,Mira,4\n");
    for accept in [false, true] {
        cx.update_window(win.into(), |_, w, cx| {
            w.render_frame(cx);
            cx.write_to_clipboard(ClipboardItem::new_string("old clipboard".into()));
            w.click("json-load", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let pick = profile.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![pick]));
        wait_for_ui(cx, win, &controller, &view, |_, w, _| {
            w.try_find("json-preset-apply").is_some()
        });
        cx.update_window(win.into(), |_, w, cx| {
            assert!(w.try_find("json-export").is_none());
            assert_eq!(w.find("json-copy-sample").disabled(), Some(true));
            assert!(snapshots(w).iter().any(|node| {
                node.role() == Some(gpui_kit::Role::Label)
                    && node
                        .value()
                        .is_some_and(|s| s.contains("secret") && s.contains("Excluded"))
            }));
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).unwrap(),
                "old clipboard"
            );
            w.click(
                if accept {
                    "json-preset-apply"
                } else {
                    "json-preset-back"
                },
                cx,
            );
            w.render_frame(cx);
            w.click("json-copy", cx);
        })
        .unwrap();
        wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
            cx.read_from_clipboard()
                .and_then(|c| c.text())
                .is_some_and(|v| v.contains("Mira"))
        });
        cx.update_window(win.into(), |_, w, cx| {
            let data = cx.read_from_clipboard().unwrap().text().unwrap();
            if accept {
                assert_eq!(data, "[{\"qty\":4,\"who\":\"Mira\"}]\n");
                w.click("json-pane-command", cx);
            } else {
                assert!(data.contains("internal") && data.contains("\"user\""));
            }
        })
        .unwrap();
    }
    wait_for_ui(cx, win, &controller, &view, |_, w, _| {
        w.try_find("json-cli")
            .is_some_and(|e| e.disabled() != Some(true))
    });
    cx.update_window(win.into(), |_, w, cx| {
        w.click("json-cli", cx);
        let command = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(
            command.contains("old.json' --match-headers --output -"),
            "{command}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_skip_unnamed_keeps_keyboard_focus_when_its_button_disappears(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = open_json_fixture(cx, &dir.path().join("blank.csv"), "id,,city\n1,x,Lima\n");
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        for _ in 0..40 {
            if w.find("json-skip-unnamed").focused() == Some(true) {
                break;
            }
            w.press("tab", cx);
            w.render_frame(cx);
        }
        assert_eq!(w.find("json-skip-unnamed").focused(), Some(true));
        w.press("space", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("json-skip-unnamed").is_none());
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(w, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_skip_unnamed_keeps_prior_exclusions_and_data_intact(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("supplier.csv");
    let csv = "ID,,city,private\n007,hidden,Lima,note\n009,,Oslo,secret,extra\n";
    let (win, view, controller) = open_json_fixture(cx, &path, csv);
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
        w.click(("json-include", 3usize), cx);
        w.render_frame(cx);
        w.click("json-output-page", cx);
        w.render_frame(cx);
        w.click("json-skip-unnamed", cx);
        w.render_frame(cx);
        w.click("json-copy", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
        cx.read_from_clipboard()
            .and_then(|i| i.text())
            .is_some_and(|s| s.contains("Oslo"))
    });
    let text = cx.read_from_clipboard().and_then(|i| i.text()).unwrap();
    assert_eq!(
        text,
        "[\n  {\n    \"ID\": \"007\",\n    \"city\": \"Lima\"\n  },\n  {\n    \"ID\": \"009\",\n    \"city\": \"Oslo\"\n  }\n]\n"
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), csv);
}

#[gpui_kit::test]
fn json_changing_field_pages_preserves_keyboard_navigation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = open_json_fixture(
        cx,
        &dir.path().join("pages.csv"),
        "a,b,c,d,e,f,g,h,i,j,k\n1,2,3,4,5,6,7,8,9,10,11\n",
    );
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
        w.click(("json-field-key", 0usize), cx);
        w.render_frame(cx);
        w.click("json-page-next", cx);
        w.render_frame(cx);
        assert!(w.try_find(("json-field-type", 10usize)).is_some());
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!gpui_kit::component::WindowExt::has_active_dialog(w, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_keyboard_pagination_keeps_escape_in_the_dialog(cx: &mut TestAppContext) {
    keyboard_change_json_page(cx, false);
}

#[gpui_kit::test]
fn json_keyboard_reorder_across_pages_keeps_escape_in_the_dialog(cx: &mut TestAppContext) {
    keyboard_change_json_page(cx, true);
}

fn keyboard_change_json_page(cx: &mut TestAppContext, reorder: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _) = open_json_fixture(
        cx,
        &dir.path().join("pages.csv"),
        "a,b,c,d,e,f,g,h,i,j,k\n1,2,3,4,5,6,7,8,9,10,11\n",
    );
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
        if reorder {
            w.click(("json-field-key", 9usize), cx);
        }
        for tabs in 0..=80 {
            w.render_frame(cx);
            let focused = if reorder {
                w.find(("json-down", 9usize)).focused()
            } else {
                w.find("json-page-next").focused()
            };
            if focused == Some(true) {
                break;
            }
            assert!(tabs < 80, "Tab did not reach the expected Fields button");
            w.press("tab", cx);
        }
        w.press("space", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.try_find(("json-field-type", 10usize)).is_some(),
            "did not reach page two"
        );
        assert_eq!(
            w.find(("json-down", 10usize)).label(),
            Some(if reorder {
                "Move j down"
            } else {
                "Move k down"
            })
        );
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(
            !gpui_kit::component::WindowExt::has_active_dialog(w, cx),
            "keyboard focus left the dialog"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn json_field_search_changes_only_matches_across_multiple_pages(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("many.csv");
    let names = (1..=21)
        .map(|i| format!("private_{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let csv = format!(
        "ID,{names},city\n007,{}Lima\n009,{}Oslo\n",
        "secret,".repeat(21),
        "hidden,".repeat(21)
    );
    let (win, view, controller) = open_json_fixture(cx, &path, &csv);
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("json-fields-page", cx);
        w.render_frame(cx);
        w.click("json-field-search", cx);
        cx.write_to_clipboard(ClipboardItem::new_string("PRIVATE_".into()));
        w.press(&format!("{PRIMARY_MOD}-v"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("json-page-next").is_some());
        assert!(w.try_find(("json-include", 0usize)).is_none());
        w.click("json-none", cx);
        w.render_frame(cx);
        w.click("json-copy", cx);
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |_, _, cx| {
        cx.read_from_clipboard()
            .and_then(|i| i.text())
            .is_some_and(|s| s.contains("Oslo"))
    });
    let text = cx.read_from_clipboard().and_then(|i| i.text()).unwrap();
    assert_eq!(
        text,
        "[\n  {\n    \"ID\": \"007\",\n    \"city\": \"Lima\"\n  },\n  {\n    \"ID\": \"009\",\n    \"city\": \"Oslo\"\n  }\n]\n"
    );
}

/// Opens a semicolon file with a two-row preamble next to a private profile folder.
fn open_bank_export(
    cx: &mut TestAppContext,
    dir: &std::path::Path,
    profiles: &[(&str, &str)],
) -> (
    WindowHandle<Root>,
    Entity<WorkbenchController>,
    Entity<QuarryWindow>,
    quarry_core::format_profile::FormatProfileStore,
) {
    use quarry_core::config_paths::{ConfigOs, ConfigRoots};
    use quarry_core::format_profile::FormatProfileStore;

    let roots = ConfigRoots {
        home: Some(dir.to_path_buf()),
        ..ConfigRoots::default()
    };
    let store = FormatProfileStore::in_config(&roots, ConfigOs::Unix).unwrap();
    std::fs::create_dir_all(store.directory()).unwrap();
    for (name, content) in profiles {
        std::fs::write(store.directory().join(format!("{name}.toml")), content).unwrap();
    }
    let path = dir.join("bank.csv");
    std::fs::write(
        &path,
        b"Bank^export\nTotal, all^\nName^City\nM\xfcller^K\xf6ln\nAda^Bonn\n",
    )
    .unwrap();
    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        bind_shortcuts(cx);
        install_menus(cx);
        let config = WorkbenchSchedulerConfig {
            index_cache_enabled: false,
            ..Default::default()
        };
        WorkbenchController::reset_for_test_with_format_profiles(cx, config, store.clone())
    });
    let (win, view) = open_test_window(cx, &controller);
    cx.update_window(win.into(), |_, window, cx| {
        view.update(cx, |q, cx| {
            q.open_paths_direct(vec![path], OpenOptions::default(), None, window, cx);
        });
    })
    .unwrap();
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    (win, controller, view, store)
}

const BANK_PROFILE: &str = "version = 1\ndelimiter = \"^\"\nheader = \"first-row\"\nheader_offset = 2\nencoding = \"windows1252\"\n";

/// Runs one interaction, then lets deferred work finish and draws the result.
fn step<T>(
    cx: &mut TestAppContext,
    win: WindowHandle<Root>,
    act: impl FnOnce(&mut Window, &mut App) -> T,
) -> T {
    let result = cx
        .update_window(win.into(), |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    result
}

fn click(cx: &mut TestAppContext, win: WindowHandle<Root>, id: &'static str) {
    step(cx, win, |window, cx| window.click(id, cx));
}

/// Opens a select and picks the entry `steps` below the current one.
fn pick_below(
    cx: &mut TestAppContext,
    win: WindowHandle<Root>,
    select: &'static str,
    steps: usize,
) {
    click(cx, win, select);
    for _ in 0..steps {
        step(cx, win, |window, cx| window.press("down", cx));
    }
    step(cx, win, |window, cx| window.press("enter", cx));
}

fn shown(cx: &mut TestAppContext, win: WindowHandle<Root>, id: &'static str) -> bool {
    step(cx, win, |window, _| {
        window.try_find(id).is_some_and(|e| e.visible())
    })
}

fn disabled(cx: &mut TestAppContext, win: WindowHandle<Root>, id: &'static str) -> bool {
    step(cx, win, |window, _| {
        window.find(id).disabled() == Some(true)
    })
}

fn open_format_popover(cx: &mut TestAppContext, win: WindowHandle<Root>) {
    step(cx, win, |window, cx| {
        window.click(("format-popover", 0usize), cx);
    });
}

fn applied_delimiter(cx: &mut TestAppContext, view: &Entity<QuarryWindow>) -> Option<u8> {
    cx.update(|cx| view.read(cx).snapshot(cx).unwrap().applied_delimiter)
}

#[gpui_kit::test]
fn a_format_profile_applies_on_reopen_and_survives_a_reload(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    // A profile named like the file must not be used without being chosen.
    let (win, controller, view, _) = open_bank_export(cx, dir.path(), &[("bank", BANK_PROFILE)]);
    assert_eq!(applied_delimiter(cx, &view), None);

    open_format_popover(cx, win);
    assert!(disabled(cx, win, "format-reopen"));
    pick_below(cx, win, "format-profile", 1);
    // Choosing only fills in the controls.
    assert!(shown(cx, win, "format-other-delimiter"));
    assert_eq!(applied_delimiter(cx, &view), None);
    click(cx, win, "format-reopen");

    let applied = |q: &QuarryWindow, cx: &App| {
        q.snapshot(cx).is_some_and(|s| {
            s.index_done
                && s.applied_delimiter == Some(b'^')
                && s.header_offset_rows == 2
                && s.encoding == quarry_core::Encoding::Windows1252
                && s.headers == ["Name", "City"]
                && s.available_rows == 2
        })
    };
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| applied(q, cx));

    cx.update(|cx| {
        let id = view.read(cx).window_id;
        controller.update(cx, |c, cx| c.reload_active_tab(id, cx).unwrap());
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| applied(q, cx));

    // The popover names the profile again, and the same settings need no second reopen.
    open_format_popover(cx, win);
    assert!(shown(cx, win, "format-profile-delete"));
    assert!(disabled(cx, win, "format-reopen"));
}

#[gpui_kit::test]
fn format_profiles_are_saved_replaced_and_deleted_from_the_popover(cx: &mut TestAppContext) {
    use quarry_core::format_profile::FormatProfileError;

    let dir = tempfile::tempdir().unwrap();
    let (win, _, view, store) = open_bank_export(cx, dir.path(), &[]);
    open_format_popover(cx, win);
    assert!(disabled(cx, win, "format-profile-save-as"));

    // Other… is the last delimiter. It needs a character before anything can be used.
    pick_below(cx, win, "format-delimiter", 5);
    assert!(disabled(cx, win, "format-profile-save-as"));
    assert!(disabled(cx, win, "format-reopen"));
    // The field already has the keyboard. More than one character is refused.
    step(cx, win, |window, cx| window.input("^^", cx));
    assert!(disabled(cx, win, "format-reopen"));
    step(cx, win, |window, cx| window.press("backspace", cx));
    assert!(!disabled(cx, win, "format-reopen"));

    click(cx, win, "format-profile-save-as");
    step(cx, win, |window, cx| window.input("Bank", cx));
    step(cx, win, |window, cx| window.press("enter", cx));
    assert_eq!(store.load("Bank").unwrap().delimiter, Some(b'^'));
    // Saving a profile does not touch the open file.
    assert_eq!(applied_delimiter(cx, &view), None);
    assert!(shown(cx, win, "format-profile-delete"));

    // The last chosen name is suggested. Enter alone never replaces a saved profile.
    pick_below(cx, win, "format-header", 2);
    assert!(!shown(cx, win, "format-profile-delete"));
    click(cx, win, "format-profile-save-as");
    step(cx, win, |window, cx| window.press("enter", cx));
    assert_eq!(store.load("Bank").unwrap().header_mode, HeaderMode::Auto);
    click(cx, win, "format-profile-save");
    assert_eq!(
        store.load("Bank").unwrap().header_mode,
        HeaderMode::NoHeader
    );

    click(cx, win, "format-profile-delete");
    click(cx, win, "format-profile-back");
    assert!(store.load("Bank").is_ok());
    click(cx, win, "format-profile-delete");
    click(cx, win, "format-profile-delete-confirm");
    assert_eq!(
        store.load("Bank"),
        Err(FormatProfileError::NotFound("Bank".into()))
    );
    // The controls keep the settings as custom ones.
    assert!(!shown(cx, win, "format-profile-delete"));
    assert!(!disabled(cx, win, "format-reopen"));
}

#[gpui_kit::test]
fn replacing_a_profile_from_the_popover_uses_the_typed_spelling(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, _, _, store) = open_bank_export(cx, dir.path(), &[("Bank", BANK_PROFILE)]);
    let lower = store.directory().join("bank.toml");
    let case_sensitive = !lower.exists();
    if case_sensitive {
        std::fs::write(&lower, "version = 1\nheader = \"none\"\n").unwrap();
    }
    let before = store.load("Bank").unwrap();

    open_format_popover(cx, win);
    pick_below(cx, win, "format-delimiter", 3);
    click(cx, win, "format-profile-save-as");
    step(cx, win, |window, cx| window.input("bank", cx));
    click(cx, win, "format-profile-save");
    assert_eq!(store.load("bank").unwrap().delimiter, Some(b'|'));
    if case_sensitive {
        assert_eq!(store.load("Bank").unwrap(), before);
    }
}

#[gpui_kit::test]
fn a_partial_profile_keeps_its_automatic_settings_after_a_reload(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let encoding = "version = 1\nencoding = \"windows1252\"\n";
    let (win, controller, view, _) = open_bank_export(cx, dir.path(), &[("Legacy", encoding)]);
    open_format_popover(cx, win);
    pick_below(cx, win, "format-profile", 1);
    click(cx, win, "format-reopen");
    let ready = |q: &QuarryWindow, cx: &App| {
        q.snapshot(cx).is_some_and(|s| {
            s.index_done && s.applied_encoding == Some(quarry_core::Encoding::Windows1252)
        })
    };
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| ready(q, cx));

    for _ in 0..2 {
        cx.update(|cx| {
            let id = view.read(cx).window_id;
            controller.update(cx, |c, cx| c.reload_active_tab(id, cx).unwrap());
        });
        wait_for_ui(cx, win, &controller, &view, |q, _, cx| ready(q, cx));
        cx.update(|cx| {
            let snap = view.read(cx).snapshot(cx).unwrap();
            assert_eq!(snap.applied_delimiter, None);
            assert_eq!(snap.applied_header_mode, HeaderMode::Auto);
        });
    }
    open_format_popover(cx, win);
    assert!(shown(cx, win, "format-profile-delete"));
}

#[gpui_kit::test]
fn a_section_keeps_the_preamble_of_the_open_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, controller, view, _) = open_bank_export(cx, dir.path(), &[("Bank", BANK_PROFILE)]);
    open_format_popover(cx, win);
    pick_below(cx, win, "format-profile", 1);
    click(cx, win, "format-reopen");
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.header_offset_rows == 2)
    });

    step(cx, win, |window, cx| {
        view.update(cx, |q, cx| q.open_section_dialog_now(window, cx));
    });
    click(cx, win, "section-open-confirm");
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.section.is_some() && s.index_done)
    });
    cx.update(|cx| {
        let snap = view.read(cx).snapshot(cx).unwrap();
        assert_eq!(snap.delimiter, b'^');
        assert_eq!(snap.header_offset_rows, 2);
        assert_eq!(snap.headers, ["Name", "City"]);
        assert_eq!(snap.available_rows, 2);
    });
}

#[gpui_kit::test]
fn a_broken_format_profile_is_explained_and_cannot_be_chosen(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let typo = "version = 1\ndelimeter = \"^\"\n";
    let (win, _, view, _) = open_bank_export(cx, dir.path(), &[("Bank", typo)]);
    open_format_popover(cx, win);
    assert!(shown(cx, win, "format-profile-problem"));
    pick_below(cx, win, "format-profile", 1);
    assert!(!shown(cx, win, "format-other-delimiter"));
    assert!(disabled(cx, win, "format-reopen"));
    assert_eq!(applied_delimiter(cx, &view), None);
}

/// Opens one file with every setting on Auto and waits for its index.
fn open_encoded_file(
    cx: &mut TestAppContext,
    path: &std::path::Path,
    bytes: &[u8],
) -> (
    WindowHandle<Root>,
    Entity<WorkbenchController>,
    Entity<QuarryWindow>,
) {
    std::fs::write(path, bytes).unwrap();
    let (controller, win, view) = setup_window(cx, vec![path.to_path_buf()]);
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    (win, controller, view)
}

#[gpui_kit::test]
fn a_suggested_encoding_applies_only_after_reopen(cx: &mut TestAppContext) {
    use quarry_core::Encoding;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cities.csv");
    let (win, controller, view) = open_encoded_file(cx, &path, b"id,city\n1,Boston\n2,M\xe1laga\n");
    assert!(shown(cx, win, "encoding-suggestion-banner"));
    let encoding =
        |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).snapshot(cx).unwrap().encoding);
    assert_eq!(encoding(cx), Encoding::Utf8);

    // Both encodings read the sample the same way, so none of them is chosen in advance.
    click(cx, win, "encoding-suggestion-preview");
    assert!(shown(cx, win, "encoding-preview"));
    assert!(disabled(cx, win, "format-reopen"));
    click(cx, win, "ISO-8859-1");
    assert_eq!(encoding(cx), Encoding::Utf8);
    click(cx, win, "format-reopen");
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.encoding == Encoding::Latin1)
    });
    assert!(!shown(cx, win, "encoding-suggestion-banner"));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"id,city\n1,Boston\n2,M\xe1laga\n"
    );
}

#[gpui_kit::test]
fn a_dismissed_encoding_suggestion_stays_in_format(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prices.csv");
    let (win, controller, view) = open_encoded_file(cx, &path, b"id,price\n1,\x80 5\n");
    click(cx, win, "encoding-suggestion-dismiss");
    assert!(!shown(cx, win, "encoding-suggestion-banner"));

    cx.update(|cx| {
        let id = view.read(cx).window_id;
        controller.update(cx, |c, cx| c.reload_active_tab(id, cx).unwrap());
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.index_done)
    });
    assert!(!shown(cx, win, "encoding-suggestion-banner"));

    // Format opened by hand shows the applied settings, with the suggestion beside them.
    open_format_popover(cx, win);
    assert!(shown(cx, win, "encoding-preview"));
    assert!(disabled(cx, win, "format-reopen"));
    click(cx, win, "Windows-1252");
    assert!(!disabled(cx, win, "format-reopen"));
}

#[gpui_kit::test]
fn a_byte_that_does_not_fit_the_new_encoding_offers_the_previous_one(cx: &mut TestAppContext) {
    use quarry_core::Encoding;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("late.csv");
    let mut bytes = b"id,city\n".to_vec();
    // Far behind the part that is read for the first rows.
    for row in 1..=200_000 {
        bytes.extend_from_slice(format!("{row},").as_bytes());
        bytes.extend_from_slice(if row == 190_000 {
            b"\x81\n"
        } else {
            b"\x80uro\n"
        });
    }
    let (win, controller, view) = open_encoded_file(cx, &path, &bytes);
    // Only Windows-1252 fits the sample, so the preview selects it.
    click(cx, win, "encoding-suggestion-preview");
    click(cx, win, "format-reopen");
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.encoding == Encoding::Windows1252)
    });
    assert!(!shown(cx, win, "banner-previous-encoding"));

    step(cx, win, |window, cx| {
        view.update(cx, |q, cx| {
            q.row_input
                .update(cx, |state, cx| state.set_value("190000", window, cx));
            q.go_to_row(cx);
        });
    });
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| s.pending_encoding_problem)
    });
    let message = cx.update(|cx| {
        let snapshot = view.read(cx).snapshot(cx).unwrap();
        snapshot.pending_diagnostic_message.unwrap()
    });
    // The header is record 1.
    assert!(message.starts_with("Record 190001:"), "{message}");
    assert!(message.contains("0x81"), "{message}");

    click(cx, win, "banner-previous-encoding");
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.index_done && s.encoding == Encoding::Utf8 && s.applied_encoding.is_none()
        })
    });
    assert!(!shown(cx, win, "banner-previous-encoding"));
}

#[gpui_kit::test]
fn a_compressed_file_that_does_not_fit_also_offers_the_previous_encoding(cx: &mut TestAppContext) {
    use quarry_core::Encoding;

    let mut text: Vec<u8> = "id,city\n"
        .chars()
        .map(String::from)
        .chain((1..=200_000).map(|row| format!("{row},Bonn\n")))
        .flat_map(|part| {
            part.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        })
        .collect();
    // Half of a character, far behind the part that is read for the first rows.
    text.extend_from_slice(&[0x00, 0xd8, b'\n', 0]);
    let mut compressed = Vec::with_capacity(zstd_safe::compress_bound(text.len()));
    zstd_safe::compress(&mut compressed, &text, 1).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wide.csv.zst");
    let (win, controller, view) = open_encoded_file(cx, &path, &compressed);
    click(cx, win, "encoding-suggestion-preview");
    click(cx, win, "format-reopen");
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx).is_some_and(|s| {
            s.encoding == Encoding::Utf16Le && s.compressed_preview && s.pending_encoding_problem
        })
    });
    click(cx, win, "banner-previous-encoding");
    wait_for_ui(cx, win, &controller, &view, |q, _, cx| {
        q.snapshot(cx)
            .is_some_and(|s| s.index_done && s.encoding == Encoding::Utf8)
    });
}
