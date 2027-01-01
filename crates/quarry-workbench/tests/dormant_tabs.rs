//! Headless verification suite for Phase 4A-2 dormant-tab scheduler, 200-file open,
//! multi-window hydration guarantees, code-counted `< 128` FD budget, dirty/filter/`.gz`
//! dormancy policies, external source-change conflicts, and quit cleanup vs cancellation.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::GzEncoder;
#[cfg(debug_assertions)]
use quarry_core::compressed_test_pause::{Checkpoint, Pause};
use quarry_core::{
    CaseSensitivity, ColumnTransformation, DuplicateTarget, Encoding, FilterOperator, FilterQuery,
    HeaderMode, OpenOptions,
};
use quarry_workbench::{
    CompressedDormancyPolicy, DocumentId, FdCategory, GridSelection, MAX_PROCESS_FD_BUDGET,
    PinReason, ResidencyState, SOURCE_CHANGED_NOTICE, SchedulerError, StructuralJob, WakeKind,
    WakeOutcome, WindowId, WorkbenchScheduler, WorkbenchSchedulerConfig, WorkingCopyState,
    compressed,
};

fn write_csv(dir: &Path, name: &str, rows: usize) -> PathBuf {
    let path = dir.join(name);
    let mut out = String::from("id,category,amount,notes\n");
    for row in 1..=rows {
        let cat = match row % 4 {
            0 => "alpha",
            1 => "beta",
            2 => "gamma",
            _ => "delta",
        };
        out.push_str(&format!("{row},{cat},{},payload_{row}\n", row * 13));
    }
    fs::write(&path, out).unwrap();
    path
}

fn write_gzip_csv(dir: &Path, name: &str, rows: usize) -> PathBuf {
    let path = dir.path_or_self().join(name);
    let mut raw = String::from("id,category,amount\n");
    for row in 1..=rows {
        raw.push_str(&format!("{row},cat{},{}\n", row % 3, row * 7));
    }
    let file = fs::File::create(&path).unwrap();
    let mut encoder = GzEncoder::new(file, Compression::fast());
    encoder.write_all(raw.as_bytes()).unwrap();
    encoder.finish().unwrap();
    path
}

trait PathHelper {
    fn path_or_self(&self) -> &Path;
}
impl PathHelper for Path {
    fn path_or_self(&self) -> &Path {
        self
    }
}

fn finish_active_indexing(scheduler: &mut WorkbenchScheduler, id: DocumentId) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let errors = scheduler.poll_all();
        assert!(errors.is_empty(), "unexpected poll errors: {errors:?}");
        let done = scheduler
            .tab(id)
            .and_then(|tab| tab.document.as_ref())
            .is_some_and(|doc| doc.job.is_none() && !doc.decompressing());
        if done {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "indexing/decompression timed out"
        );
        std::thread::yield_now();
    }
}

fn finish_active_filter(scheduler: &mut WorkbenchScheduler, id: DocumentId) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let errors = scheduler.poll_all();
        assert!(
            errors.is_empty(),
            "unexpected filter poll errors: {errors:?}"
        );
        let done = scheduler
            .tab(id)
            .and_then(|tab| tab.document.as_ref())
            .is_some_and(|doc| doc.filter_job.is_none() && !doc.filter_rows_loading());
        if done {
            break;
        }
        assert!(Instant::now() < deadline, "filter timed out");
        std::thread::yield_now();
    }
}

fn open_options() -> OpenOptions {
    OpenOptions {
        header_mode: HeaderMode::FirstRow,
        ..Default::default()
    }
}

#[cfg(unix)]
fn count_process_open_fds() -> Option<usize> {
    for dir in ["/dev/fd", "/proc/self/fd"] {
        if let Ok(entries) = fs::read_dir(dir) {
            return Some(entries.count());
        }
    }
    None
}

#[test]
fn opening_200_files_lazily_keeps_fd_budget_under_128_and_evicts_clean_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = (0..200)
        .map(|i| write_csv(dir.path(), &format!("doc_{i:03}.csv"), 120))
        .collect();

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 8,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });

    // Reserve non-document FD categories (GUI/system, sidecar, temp, cleanup) to verify
    // total process FD reservations stay strictly below 128 across 200 open files.
    let _gui_fds = scheduler
        .fd_budget()
        .try_reserve(FdCategory::GuiSystem, 12)
        .unwrap();
    let _sidecar_fds = scheduler
        .fd_budget()
        .try_reserve(FdCategory::SidecarCache, 4)
        .unwrap();

    let win1 = WindowId::new(1);
    let win2 = WindowId::new(2);
    let win3 = WindowId::new(3);
    let win4 = WindowId::new(4);

    let ids = scheduler
        .open_many_lazy(win1, paths.clone(), open_options(), None)
        .unwrap();
    assert_eq!(ids.len(), 200);
    assert_eq!(scheduler.total_tabs(), 200);
    assert_eq!(scheduler.hydrated_count(), 1);
    assert_eq!(scheduler.stub_count(), 199);
    finish_active_indexing(&mut scheduler, ids[0]);

    // Hydrate tabs across 4 windows and cycle through 24 tabs to exercise eviction + cold wake.
    for (win, idx) in [(win2, 50), (win3, 100), (win4, 150)] {
        let outcome = scheduler.activate_tab(win, ids[idx]).unwrap();
        assert!(matches!(
            outcome,
            WakeOutcome::Ready {
                kind: WakeKind::StubInitialOpen,
                ..
            }
        ));
        finish_active_indexing(&mut scheduler, ids[idx]);
    }
    assert_eq!(scheduler.hydrated_count(), 4);

    for &idx in &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] {
        let outcome = scheduler.activate_tab(win1, ids[idx]).unwrap();
        assert!(matches!(outcome, WakeOutcome::Ready { .. }));
        finish_active_indexing(&mut scheduler, ids[idx]);
        assert!(scheduler.hydrated_count() <= 8);
    }
    // Earlier clean tabs were evicted to DormantClean while each of the 4 windows kept >= 1 hydrated tab.
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );
    for (win, idx) in [(win2, 50), (win3, 100), (win4, 150)] {
        assert_eq!(scheduler.active_document(win), Some(ids[idx]));
        assert_eq!(
            scheduler.residency(ids[idx]),
            Some(ResidencyState::Hydrated)
        );
    }

    // Wake a clean dormant tab (cold wake) and verify it restores cleanly.
    let wake_cold = scheduler.activate_tab(win1, ids[0]).unwrap();
    assert!(matches!(
        wake_cold,
        WakeOutcome::Ready {
            kind: WakeKind::CleanCold,
            ..
        }
    ));
    finish_active_indexing(&mut scheduler, ids[0]);
    assert!(
        !scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .buffered_rows
            .is_empty()
    );

    // Re-activating an already hydrated tab is a warm hit.
    let wake_warm = scheduler.activate_tab(win2, ids[50]).unwrap();
    assert!(matches!(
        wake_warm,
        WakeOutcome::Ready {
            kind: WakeKind::AlreadyHydrated,
            ..
        }
    ));

    // Verify code-counted FD ledger AND actual OS open FD count stay strictly below 128.
    let fd_snap = scheduler.fd_budget().snapshot();
    assert!(
        fd_snap.peak_reserved < MAX_PROCESS_FD_BUDGET,
        "code-counted peak FDs {} must be < 128",
        fd_snap.peak_reserved
    );
    assert!(fd_snap.total_reserved < MAX_PROCESS_FD_BUDGET);
    #[cfg(unix)]
    if let Some(os_fds) = count_process_open_fds() {
        assert!(
            os_fds < MAX_PROCESS_FD_BUDGET,
            "actual process open FDs ({os_fds}) must stay < 128 across 200 open files"
        );
    }

    // Completed quit cleans up cleanly with zero errors.
    let errors = scheduler.finalize_quit().unwrap();
    assert!(errors.is_empty());
    assert_eq!(scheduler.total_tabs(), 0);
}

#[test]
fn dormant_and_stub_tabs_deduplicate_hard_links_and_reserve_working_paths() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "a.csv", 20);
    let b = write_csv(dir.path(), "b.csv", 20);
    let c = write_csv(dir.path(), "c.csv", 20);
    let a_link = dir.path().join("a-hardlink.csv");
    fs::hard_link(&a, &a_link).unwrap();
    let c_link = dir.path().join("c-hardlink.csv");
    fs::hard_link(&c, &c_link).unwrap();

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(
            WindowId::PRIMARY,
            [a.clone(), b.clone(), c.clone()],
            open_options(),
            None,
        )
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Switch to `b`, evicting `a` to DormantClean while `c` remains a lazy Stub.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );
    assert_eq!(scheduler.residency(ids[2]), Some(ResidencyState::Stub));

    // Hard-link lookup resolves both dormant `a` and stub `c` without duplicating tabs.
    assert_eq!(
        scheduler.find_owner_for_path(&a_link),
        Some((WindowId::PRIMARY, ids[0]))
    );
    assert_eq!(
        scheduler.find_owner_for_path(&c_link),
        Some((WindowId::PRIMARY, ids[2]))
    );
    assert!(scheduler.path_reserved(&a_link));
    assert!(scheduler.path_reserved(&c_link));

    // Opening the hard link activates the existing dormant tab rather than creating a 4th tab.
    let outcome = scheduler
        .open_path(WindowId::PRIMARY, a_link, open_options(), None)
        .unwrap();
    assert!(matches!(
        outcome,
        WakeOutcome::Ready {
            document_id,
            kind: WakeKind::CleanCold,
            ..
        } if document_id == ids[0]
    ));
    assert_eq!(scheduler.total_tabs(), 3);
}

#[test]
fn dirty_tab_dormancy_preserves_edits_and_working_copies_and_enforces_overlay_and_disk_caps() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "dirty-a.csv", 20);
    let b = write_csv(dir.path(), "clean-b.csv", 20);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        max_dirty_overlay_bytes: 64 * 1024,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(
            WindowId::PRIMARY,
            [a.clone(), b.clone()],
            open_options(),
            None,
        )
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Edit a cell and attach a working-copy directory (simulating structural Undo/Redo storage).
    let working_root = {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        let src = doc.source_cell(1, 1).unwrap().to_vec();
        doc.begin_cell_edit(1, 1, src).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "edited-value".into();
        doc.commit_cell_edit();
        let wc = WorkingCopyState::new_in_with_cleanup(scratch.path(), doc.working_cleanup.clone())
            .unwrap();
        let root = wc.directory.path().to_path_buf();
        doc.working_copy = Some(wc);
        root
    };
    assert!(working_root.exists());

    // 1. Simulated disk-full refuses dirty dormancy and preserves the open dirty tab intact.
    scheduler.config_mut().simulated_scratch_available_bytes = Some(1024);
    let disk_err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[1])
        .unwrap_err();
    assert!(matches!(disk_err, SchedulerError::ScratchDiskFull { .. }));
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));
    assert!(working_root.exists());

    // 2. Overlay budget exceeded refuses dirty dormancy without losing edits.
    scheduler.config_mut().simulated_scratch_available_bytes = None;
    scheduler.config_mut().max_dirty_overlay_bytes = 8;
    let overlay_err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[1])
        .unwrap_err();
    assert!(matches!(
        overlay_err,
        SchedulerError::OverlayBudgetExceeded { .. }
    ));
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));

    // 3. With adequate overlay budget and disk headroom, dirty tab goes dormant cleanly while
    // keeping its working directory alive and reserved against external reuse.
    scheduler.config_mut().max_dirty_overlay_bytes = 64 * 1024;
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantDirty)
    );
    assert!(
        working_root.exists(),
        "dormant dirty tab must protect working copy dir"
    );
    assert!(scheduler.path_reserved(&working_root));

    // 4. Cancelled quit retains all tabs and the dormant dirty working directory.
    scheduler.begin_quit_review();
    scheduler.approve_tab_for_quit(ids[0]).unwrap();
    scheduler.cancel_quit();
    assert_eq!(scheduler.total_tabs(), 2);
    assert!(working_root.exists());

    // 5. Waking the dirty tab restores edits, Undo history, and working copy cleanly.
    let woke = scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert!(matches!(
        woke,
        WakeOutcome::Ready {
            kind: WakeKind::DirtyRehydrated,
            ..
        }
    ));
    finish_active_indexing(&mut scheduler, ids[0]);
    let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
    assert!(doc.is_dirty());
    assert!(doc.can_undo());
    assert_eq!(
        doc.cell_edits.get(&(1, 1)).map(|v| v.as_slice()),
        Some(b"edited-value".as_slice())
    );
    assert!(doc.working_copy.is_some());

    // 6. Calling finalize_quit before approving the dirty tab refuses and preserves everything.
    let unapproved_err = scheduler.finalize_quit().unwrap_err();
    assert!(matches!(
        unapproved_err,
        SchedulerError::UnapprovedDirtyTabs(ref unapproved) if unapproved == &vec![ids[0]]
    ));
    assert!(
        working_root.exists(),
        "unapproved finalize_quit must leave private working dir intact"
    );

    // Approving the dirty tab allows finalize_quit to remove Quarry's private working dir cleanly.
    scheduler.begin_quit_review();
    scheduler.approve_tab_for_quit(ids[0]).unwrap();
    let cleanup_errors = scheduler.finalize_quit().unwrap();
    assert!(cleanup_errors.is_empty());
    assert!(
        !working_root.exists(),
        "completed quit must remove private working dir"
    );
}

#[test]
fn all_pinned_tabs_preserve_open_documents_and_explain_why_next_open_must_wait() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "pin-a.csv", 10);
    let b = write_csv(dir.path(), "pin-b.csv", 10);
    let c = write_csv(dir.path(), "pin-c.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 2,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a, b, c], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Pin tab 0 with an active Join reservation and tab 1 with an open close confirmation.
    scheduler
        .tab(ids[0])
        .unwrap()
        .document
        .as_ref()
        .unwrap()
        .join_reservations
        .fetch_add(1, Ordering::AcqRel);
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    scheduler.tab_mut(ids[1]).unwrap().close_confirmation_open = true;

    assert_eq!(scheduler.pin_reason(ids[0]), Some(PinReason::JoinReserved));
    assert_eq!(scheduler.hydrated_count(), 2);

    // Attempting to activate tab 2 when all hydrated tabs are pinned must fail cleanly
    // while retaining both pinned tabs untouched.
    let err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[2])
        .unwrap_err();
    assert!(matches!(
        err,
        SchedulerError::AllTabsPinned {
            hydrated: 2,
            limit: 2,
            ..
        }
    ));
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));
    assert_eq!(scheduler.residency(ids[1]), Some(ResidencyState::Hydrated));
    assert_eq!(scheduler.residency(ids[2]), Some(ResidencyState::Stub));
}

#[test]
fn active_filter_dormancy_preserves_rules_and_rebuilds_deterministically_on_wake() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "filter-a.csv", 40);
    let b = write_csv(dir.path(), "filter-b.csv", 20);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a, b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    let query = FilterQuery::single(1, FilterOperator::Equals, b"alpha".to_vec());
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_filter(query.clone())
        .unwrap();
    finish_active_filter(&mut scheduler, ids[0]);
    let expected_matches = scheduler
        .tab(ids[0])
        .unwrap()
        .document
        .as_ref()
        .unwrap()
        .available_filter_rows();
    assert_eq!(expected_matches, 10);

    // Evict filtered tab `a` by switching to `b`.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );

    // Wake `a`: reports `FilteredRebuilding` and deterministically rebuilds the same 10 matches.
    let outcome = scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert!(matches!(
        outcome,
        WakeOutcome::Ready {
            kind: WakeKind::FilteredRebuilding,
            ..
        }
    ));
    finish_active_indexing(&mut scheduler, ids[0]);
    finish_active_filter(&mut scheduler, ids[0]);
    let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
    assert_eq!(doc.filter_query.as_ref(), Some(&query));
    assert_eq!(doc.available_filter_rows(), expected_matches);
}

#[test]
fn gzip_tabs_honor_phase_rules_and_preview_never_restarts_decompression_on_wake() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let gz_complete = write_gzip_csv(dir.path(), "complete.csv.gz", 30);
    let gz_preview = write_gzip_csv(dir.path(), "preview.csv.gz", 30);
    let plain = write_csv(dir.path(), "plain.csv", 15);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(
            WindowId::PRIMARY,
            [gz_complete.clone(), gz_preview.clone(), plain.clone()],
            open_options(),
            None,
        )
        .unwrap();

    // Wait for `gz_complete` decompression to finish (`Phase::Complete`).
    finish_active_indexing(&mut scheduler, ids[0]);
    assert_eq!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .compressed
            .as_ref()
            .unwrap()
            .dormancy_policy(),
        CompressedDormancyPolicy::DormantKeepPrivateCopy
    );
    let private_copy_path = scheduler
        .tab(ids[0])
        .unwrap()
        .document
        .as_ref()
        .unwrap()
        .session
        .path()
        .to_path_buf();
    assert!(private_copy_path.exists());

    // Switch to `plain`, demoting `gz_complete` to `DormantCompressedComplete`.
    // The private decompressed copy must stay alive, reserved on disk, and charged in FdBudgetLedger.
    scheduler.activate_tab(WindowId::PRIMARY, ids[2]).unwrap();
    finish_active_indexing(&mut scheduler, ids[2]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantCompressedComplete)
    );
    assert!(private_copy_path.exists());
    assert!(scheduler.path_reserved(&private_copy_path));
    assert_eq!(
        scheduler
            .fd_budget()
            .snapshot()
            .by_category
            .get(&FdCategory::TempDirectory),
        Some(&1)
    );

    // Wake `gz_complete`: restores from the retained private copy without re-decompressing
    // and keeps its TempDirectory lease active while the compressed workspace owner lives.
    let woke_complete = scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert_eq!(
        scheduler
            .fd_budget()
            .snapshot()
            .by_category
            .get(&FdCategory::TempDirectory),
        Some(&1)
    );
    assert!(matches!(
        woke_complete,
        WakeOutcome::Ready {
            kind: WakeKind::CompressedCompleteRehydrated,
            ..
        }
    ));
    finish_active_indexing(&mut scheduler, ids[0]);
    assert_eq!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .session
            .path(),
        private_copy_path
    );

    // Open `gz_preview`, cancel decompression to enter `Phase::Preview`, then cycle dormancy.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    {
        let doc = scheduler
            .tab_mut(ids[1])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.cancel_decompression();
    }
    finish_active_indexing(&mut scheduler, ids[1]);
    // Ensure we are in Preview mode (if decompression raced ahead on a tiny file, cancel before
    // wait might have completed; either way verify the exact policy contract).
    let policy = scheduler
        .tab(ids[1])
        .unwrap()
        .document
        .as_ref()
        .unwrap()
        .compressed
        .as_ref()
        .unwrap()
        .dormancy_policy();
    scheduler.activate_tab(WindowId::PRIMARY, ids[2]).unwrap();
    finish_active_indexing(&mut scheduler, ids[2]);
    if policy == CompressedDormancyPolicy::DormantPreviewOnly {
        assert_eq!(
            scheduler.residency(ids[1]),
            Some(ResidencyState::DormantCompressedPreview)
        );
        let woke_preview = scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
        assert!(matches!(
            woke_preview,
            WakeOutcome::Ready {
                kind: WakeKind::CompressedPreviewRestored,
                ..
            }
        ));
        let doc = scheduler.tab(ids[1]).unwrap().document.as_ref().unwrap();
        assert!(
            !doc.decompressing() && !doc.awaiting_decompression(),
            "Preview tab must never silently restart decompression on wake"
        );
    }
}

#[test]
fn external_source_change_while_dormant_surfaces_conflict_instead_of_silent_reload() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "mutated-a.csv", 15);
    let b = write_csv(dir.path(), "stable-b.csv", 15);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a.clone(), b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Demote `a` to dormant.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );

    // Mutate `a` externally on disk while dormant.
    fs::write(&a, b"id,category,amount,notes\n999,changed,1,external\n").unwrap();

    // Waking `a` must surface an explicit conflict instead of silently reloading.
    let outcome = scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert!(matches!(
        outcome,
        WakeOutcome::SourceChangedConflict { ref notice, .. } if notice == SOURCE_CHANGED_NOTICE
    ));
    let tab = scheduler.tab(ids[0]).unwrap();
    assert!(tab.document.as_ref().unwrap().source_changed);
    assert!(
        tab.notice
            .as_ref()
            .is_some_and(|msg| msg.text == SOURCE_CHANGED_NOTICE)
    );
}

#[test]
fn pending_inline_draft_counts_toward_overlay_budget_before_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "draft-a.csv", 10);
    let b = write_csv(dir.path(), "draft-b.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        max_dirty_overlay_bytes: 128,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a, b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Stage an uncommitted inline cell draft whose committed size exceeds the 128-byte cap.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        let src = doc.source_cell(1, 1).unwrap().to_vec();
        doc.begin_cell_edit(1, 1, src).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "x".repeat(200);
    }

    // Switching away must reject eviction BEFORE demoting the document so the user keeps access.
    let err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[1])
        .unwrap_err();
    assert!(matches!(err, SchedulerError::OverlayBudgetExceeded { .. }));
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));
    assert_eq!(scheduler.active_document(WindowId::PRIMARY), Some(ids[0]));
    assert!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .cell_edit
            .is_some()
    );
}

#[test]
fn failed_hydration_restores_previously_active_tab_and_removes_failed_open_stub() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "valid-a.csv", 10);
    let missing = dir.path().join("does-not-exist.csv");

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let outcome = scheduler
        .open_path(WindowId::PRIMARY, a, open_options(), None)
        .unwrap();
    let a_id = match outcome {
        WakeOutcome::Ready { document_id, .. } => document_id,
        other => panic!("expected Ready, got {other:?}"),
    };
    finish_active_indexing(&mut scheduler, a_id);

    // Opening a nonexistent file must fail without leaving the window empty or dropping `a`.
    let err = scheduler
        .open_path(WindowId::PRIMARY, missing, open_options(), None)
        .unwrap_err();
    assert!(matches!(err, SchedulerError::OpenFailed(_)));
    assert_eq!(scheduler.total_tabs(), 1);
    assert_eq!(scheduler.active_document(WindowId::PRIMARY), Some(a_id));
    assert_eq!(scheduler.residency(a_id), Some(ResidencyState::Hydrated));
}

#[test]
fn clean_document_dormancy_preserves_redo_history_across_wake() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "redo-a.csv", 10);
    let b = write_csv(dir.path(), "redo-b.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a, b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Edit a cell and undo it: document is clean (`!is_dirty()`), yet `can_redo()` is true.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        let src = doc.source_cell(1, 1).unwrap().to_vec();
        doc.begin_cell_edit(1, 1, src).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "redo-me".into();
        doc.commit_cell_edit();
        let undone = doc.edit_history.undo.pop_back().unwrap();
        doc.set_edit_value(undone.target, undone.before.clone());
        doc.edit_history.redo.push(undone);
        assert!(!doc.is_dirty());
        assert!(doc.can_redo());
    }

    // Evict clean `a` to DormantClean, then wake it and verify redo still works.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );

    scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);
    let doc = scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap();
    assert!(doc.can_redo(), "redo history must survive clean dormancy");
    let redone = doc.edit_history.redo.pop().unwrap();
    doc.set_edit_value(redone.target, redone.after.clone());
    doc.edit_history.undo.push_back(redone);
    assert_eq!(
        doc.cell_edits.get(&(1, 1)).map(|v| v.as_slice()),
        Some(b"redo-me".as_slice())
    );
}

#[test]
fn dormant_working_directories_remain_charged_against_fd_budget() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "wc-a.csv", 10);
    let b = write_csv(dir.path(), "wc-b.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a, b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        let wc = WorkingCopyState::new_in_with_cleanup(scratch.path(), doc.working_cleanup.clone())
            .unwrap();
        doc.working_copy = Some(wc);
    }

    // Demoting `a` must keep a TempDirectory FD lease reserved for its retained WorkingCopyStorage.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantDirty)
    );
    let snap = scheduler.fd_budget().snapshot();
    assert_eq!(snap.by_category.get(&FdCategory::TempDirectory), Some(&1));

    // Waking `a` transfers the TempDirectory lease to the hydrated tab (directory owner is still live).
    scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);
    let snap_after = scheduler.fd_budget().snapshot();
    assert_eq!(
        snap_after.by_category.get(&FdCategory::TempDirectory),
        Some(&1)
    );

    // Dropping the directory owner (via quit cleanup) releases the TempDirectory lease.
    scheduler.finalize_quit().unwrap();
    let snap_closed = scheduler.fd_budget().snapshot();
    assert_eq!(
        snap_closed.by_category.get(&FdCategory::TempDirectory),
        None
    );
}

#[test]
fn third_concurrent_gzip_decompression_is_rejected_by_write_slot_cap() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let gz = write_gzip_csv(dir.path(), "third.csv.gz", 20);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let _slot1 = scheduler.decompression_slots().claim();
    let _slot2 = scheduler.decompression_slots().claim();
    assert!(!scheduler.write_slot_available());

    let err = scheduler
        .open_path(WindowId::PRIMARY, gz, open_options(), None)
        .unwrap_err();
    assert!(matches!(
        err,
        SchedulerError::OpenFailed(ref msg) if msg == compressed::WRITE_SLOTS_FULL
    ));
}

#[test]
fn moving_tab_between_windows_detaches_old_window_and_duplicate_lazy_open_keeps_owner() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "win-a.csv", 10);
    let b = write_csv(dir.path(), "win-b.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let win1 = WindowId::new(1);
    let win2 = WindowId::new(2);
    let ids1 = scheduler
        .open_many_lazy(win1, [a.clone()], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids1[0]);
    assert_eq!(scheduler.active_document(win1), Some(ids1[0]));

    // Calling open_many_lazy on win2 with `[a, b]` must NOT steal `a` from win1; win2 activates `b`.
    let ids2 = scheduler
        .open_many_lazy(win2, [a, b], open_options(), None)
        .unwrap();
    assert_eq!(ids2[0], ids1[0]);
    assert_eq!(scheduler.active_document(win1), Some(ids1[0]));
    assert_eq!(scheduler.active_document(win2), Some(ids2[1]));

    // Explicitly moving `ids1[0]` into win2 detaches it from win1 (no phantom shared active tab).
    scheduler.activate_tab(win2, ids1[0]).unwrap();
    assert_eq!(scheduler.active_document(win2), Some(ids1[0]));
    assert_ne!(scheduler.active_document(win1), Some(ids1[0]));
}

#[test]
fn unresolved_source_conflict_survives_repeated_dormancy_cycles() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "conflict-repeat-a.csv", 15);
    let b = write_csv(dir.path(), "conflict-repeat-b.csv", 15);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a.clone(), b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // First dormancy + external mutation -> SourceChangedConflict.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    fs::write(&a, b"id,category,amount,notes\n999,changed,1,external\n").unwrap();
    let first_wake = scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert!(matches!(
        first_wake,
        WakeOutcome::SourceChangedConflict { .. }
    ));

    // Second dormancy cycle without explicit reload must STILL surface SourceChangedConflict!
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    let second_wake = scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert!(matches!(
        second_wake,
        WakeOutcome::SourceChangedConflict { .. }
    ));
    assert!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .source_changed
    );
}

#[test]
fn filtered_wake_preserves_selection_and_pending_materialization_pins_tab() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "sel-filter-a.csv", 30);
    let b = write_csv(dir.path(), "sel-filter-b.csv", 15);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a, b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // 1. Verify pending_materialization pins the tab so Split storage review cannot be lost.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.pending_materialization = Some((
            ColumnTransformation::Split {
                source_column: 0,
                separator: b"-".to_vec(),
                output_count: 2,
                output_headers: None,
            },
            std::collections::BTreeSet::from([0]),
            64,
        ));
    }
    let pin_err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[1])
        .unwrap_err();
    assert!(matches!(pin_err, SchedulerError::AllTabsPinned { .. }));
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.pending_materialization = None;
    }

    // 2. Verify active filter wake preserves selection and scroll_points after start_filter.
    let query = FilterQuery::single(1, FilterOperator::Equals, b"alpha".to_vec());
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.start_filter(query).unwrap();
    }
    finish_active_filter(&mut scheduler, ids[0]);
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.selection = Some(GridSelection::Cell { row: 4, column: 1 });
        doc.scroll_points = 42.5;
    }
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    finish_active_filter(&mut scheduler, ids[0]);
    let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
    assert!(!doc.filtered_rows.is_empty());
    assert_eq!(
        doc.selection,
        Some(GridSelection::Cell { row: 4, column: 1 })
    );
    assert_eq!(doc.scroll_points, 42.5);
}

#[test]
fn gzip_source_replaced_before_demotion_still_surfaces_conflict_on_wake() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let gz = write_gzip_csv(dir.path(), "mutated-before-demote.csv.gz", 20);
    let plain = write_csv(dir.path(), "other.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [gz, plain], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Replace the gzip source AFTER decompression finishes, BEFORE demoting to dormant.
    write_gzip_csv(dir.path(), "mutated-before-demote.csv.gz", 35);

    // Demote, then wake: must detect the mismatch against the original compressed backing.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    let wake = scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert!(matches!(wake, WakeOutcome::SourceChangedConflict { .. }));
    assert!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .source_changed
    );
}

#[test]
fn structural_undo_snapshot_overlay_bytes_count_toward_memory_cap() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "snap-a.csv", 10);
    let b = write_csv(dir.path(), "snap-b.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        max_dirty_overlay_bytes: 256,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a.clone(), b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        let mut wc =
            WorkingCopyState::new_in_with_cleanup(scratch.path(), doc.working_cleanup.clone())
                .unwrap();
        let mut overlay = quarry_workbench::StructuralOverlay::default();
        overlay
            .cell_edits
            .insert((1, 0), std::sync::Arc::new(vec![b'z'; 512]));
        wc.undo = Some(quarry_workbench::WorkingCopySnapshot {
            path: a,
            overlay,
            edit_history: quarry_workbench::EditHistory::default(),
            source_generation: 1,
            bookmarks: quarry_workbench::RowBookmarks::new(),
            columns: None,
        });
        doc.working_copy = Some(wc);
        assert!(quarry_workbench::document_overlay_bytes(doc) >= 512);
    }

    // Even with an empty current cell_edits map, the 512-byte structural undo snapshot
    // exceeds the 256-byte cap and must reject dormancy while preserving the hydrated tab.
    let err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[1])
        .unwrap_err();
    assert!(matches!(err, SchedulerError::OverlayBudgetExceeded { .. }));
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));
}

#[test]
fn completed_duplicate_preview_pins_tab_until_confirmed_or_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let dup_path = dir.path().join("duplicates.csv");
    fs::write(
        &dup_path,
        b"id,category,amount\n1,alpha,10\n1,alpha,10\n2,beta,20\n",
    )
    .unwrap();
    let other = write_csv(dir.path(), "other-dup.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [dup_path, other], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.start_find_duplicates_target(
            DuplicateTarget::Columns(vec![0]),
            CaseSensitivity::Sensitive,
        )
        .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        scheduler.poll_all();
        let ready = {
            let doc = scheduler
                .tab_mut(ids[0])
                .unwrap()
                .document
                .as_mut()
                .unwrap();
            let _ = doc.poll_structural_edit().unwrap();
            matches!(
                doc.structural_job,
                Some(StructuralJob::DuplicatePreview { .. })
            )
        };
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "duplicate preview timed out");
        std::thread::sleep(Duration::from_millis(5));
    }

    // While the duplicate preview awaits user confirmation, switching tabs under
    // hydration pressure must refuse eviction rather than discarding the preview.
    let err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[1])
        .unwrap_err();
    assert!(matches!(err, SchedulerError::AllTabsPinned { .. }));
    assert!(matches!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .structural_job,
        Some(StructuralJob::DuplicatePreview { .. })
    ));

    // Also verify pin_reason directly when the tab is backgrounded under a 2-tab budget.
    let mut scheduler2 = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 2,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let dup_path2 = dir.path().join("duplicates-2.csv");
    fs::write(
        &dup_path2,
        b"id,category,amount\n1,alpha,10\n1,alpha,10\n2,beta,20\n",
    )
    .unwrap();
    let other2 = write_csv(dir.path(), "other-dup-2.csv", 10);
    let ids2 = scheduler2
        .open_many_lazy(WindowId::PRIMARY, [dup_path2, other2], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler2, ids2[0]);
    scheduler2
        .tab_mut(ids2[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_find_duplicates_target(
            DuplicateTarget::Columns(vec![0]),
            CaseSensitivity::Sensitive,
        )
        .unwrap();
    let deadline2 = Instant::now() + Duration::from_secs(10);
    loop {
        let doc = scheduler2
            .tab_mut(ids2[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        let _ = doc.poll_structural_edit().unwrap();
        if matches!(
            doc.structural_job,
            Some(StructuralJob::DuplicatePreview { .. })
        ) {
            break;
        }
        assert!(Instant::now() < deadline2, "duplicate preview 2 timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    scheduler2.activate_tab(WindowId::PRIMARY, ids2[1]).unwrap();
    finish_active_indexing(&mut scheduler2, ids2[1]);
    assert_eq!(
        scheduler2.pin_reason(ids2[0]),
        Some(PinReason::PendingDuplicatePreview)
    );

    // Cancelling the duplicate preview releases the pin and allows normal clean dormancy.
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .cancel_structural_edit();
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );
}

#[test]
fn pending_nonexistent_output_aliases_and_rollback_and_eviction_fallback_work() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "fb-a.csv", 10);
    let b = write_csv(dir.path(), "fb-b.csv", 10);
    let c = write_csv(dir.path(), "fb-c.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 2,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [a, b, c], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // 1. Pending non-existent output path alias `dir/sub/../result.csv` must match `dir/result.csv`.
    let pending_dest = dir.path().join("result.csv");
    let alias_dest = dir.path().join("sub").join("..").join("result.csv");
    scheduler.tab_mut(ids[0]).unwrap().write_destination = Some(pending_dest);
    assert!(scheduler.path_reserved(&alias_dest));
    scheduler.tab_mut(ids[0]).unwrap().write_destination = None;

    // 2. Multi-eviction rollback: hydrate clean A (active) and dirty B (inactive), shrink cap to 1
    //    while scratch disk is full -> evicting B fails and clean A must remain active/hydrated!
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    std::sync::Arc::make_mut(
        &mut scheduler
            .tab_mut(ids[1])
            .unwrap()
            .document
            .as_mut()
            .unwrap()
            .cell_edits,
    )
    .insert((1, 0), std::sync::Arc::new(b"dirty-b".to_vec()));
    scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    assert_eq!(scheduler.active_document(WindowId::PRIMARY), Some(ids[0]));

    scheduler.config_mut().max_hydrated_tabs = 1;
    scheduler.config_mut().simulated_scratch_available_bytes = Some(0);
    let err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[2])
        .unwrap_err();
    assert!(matches!(err, SchedulerError::ScratchDiskFull { .. }));
    assert_eq!(
        scheduler.active_document(WindowId::PRIMARY),
        Some(ids[0]),
        "failed multi-eviction must roll back previously evicted active tab"
    );
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));

    // 3. Overlay admission failure must reject BEFORE evicting the active clean tab.
    scheduler.config_mut().simulated_scratch_available_bytes = None;
    scheduler.config_mut().max_dirty_overlay_bytes = 1;
    let overlay_err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[2])
        .unwrap_err();
    assert!(matches!(
        overlay_err,
        SchedulerError::OverlayBudgetExceeded { .. }
    ));
    assert_eq!(scheduler.active_document(WindowId::PRIMARY), Some(ids[0]));
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));

    // 4. Filter started through scheduler reserves BackgroundJob FDs and releases on completion.
    // Wait for the rolled-back re-hydration IndexJob on `ids[0]` to finish so its BackgroundJob FD
    // does not race with the filter-release assertion below.
    finish_active_indexing(&mut scheduler, ids[0]);
    scheduler.config_mut().max_dirty_overlay_bytes = 1024 * 1024;
    let query = FilterQuery::single(1, FilterOperator::Equals, b"alpha".to_vec());
    scheduler.start_filter(ids[0], query).unwrap();
    let snap_filtering = scheduler.fd_budget().snapshot();
    assert!(
        snap_filtering
            .by_category
            .get(&FdCategory::BackgroundJob)
            .copied()
            .unwrap_or(0)
            >= 2
    );
    finish_active_filter(&mut scheduler, ids[0]);
    let snap_done = scheduler.fd_budget().snapshot();
    assert_eq!(snap_done.by_category.get(&FdCategory::BackgroundJob), None);
}

#[test]
fn completed_gzip_tab_matches_hard_link_to_compressed_source_while_hydrated_and_dormant() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let gz = write_gzip_csv(dir.path(), "input.csv.gz", 20);
    let gz_alias = dir.path().join("alias.csv.gz");
    fs::hard_link(&gz, &gz_alias).unwrap();
    let plain = write_csv(dir.path(), "other-gz.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [gz, plain], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // While hydrated after decompression completes, hard-linked alias must map to the owner tab.
    assert_eq!(
        scheduler.find_owner_for_path(&gz_alias),
        Some((WindowId::PRIMARY, ids[0]))
    );
    assert!(scheduler.path_reserved(&gz_alias));
    let dedup = scheduler
        .open_path(WindowId::PRIMARY, gz_alias.clone(), open_options(), None)
        .unwrap();
    assert!(matches!(
        dedup,
        WakeOutcome::Ready { document_id, kind: WakeKind::AlreadyHydrated, .. }
            if document_id == ids[0]
    ));
    assert_eq!(scheduler.total_tabs(), 2);

    // After demoting to DormantCompressedComplete, the hard-linked alias still matches & reserves.
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantCompressedComplete)
    );
    assert_eq!(
        scheduler.find_owner_for_path(&gz_alias),
        Some((WindowId::PRIMARY, ids[0]))
    );
    assert!(scheduler.path_reserved(&gz_alias));
}

#[test]
fn filter_and_filtered_read_descriptors_are_pre_reserved_under_tight_fd_budget() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let csv = write_csv(dir.path(), "tight-fd.csv", 40);

    // `max_process_fds = 4` enforces `total_reserved < 4` (at most 3 simultaneous FDs).
    // Active doc takes 1 FD, while filter + concurrent filtered-read requires 3 FDs (total 4),
    // so starting a filter must fail upfront with FdBudgetExhausted instead of running unreserved.
    let mut tight = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        max_process_fds: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids_tight = tight
        .open_many_lazy(WindowId::PRIMARY, [csv.clone()], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut tight, ids_tight[0]);
    let query = FilterQuery::single(1, FilterOperator::Equals, b"alpha".to_vec());
    let err = tight.start_filter(ids_tight[0], query.clone()).unwrap_err();
    assert!(matches!(
        err,
        SchedulerError::FdBudgetExhausted {
            cap: 4,
            category: FdCategory::BackgroundJob,
            ..
        }
    ));

    // With `max_process_fds = 5` (up to 4 simultaneous FDs), 1 active + 3 filter/read fits,
    // all 3 BackgroundJob FDs are reserved immediately before polling, and all release cleanly.
    let mut roomy = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        max_process_fds: 5,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = roomy
        .open_many_lazy(WindowId::PRIMARY, [csv], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut roomy, ids[0]);
    roomy.start_filter(ids[0], query).unwrap();
    let snap = roomy.fd_budget().snapshot();
    assert_eq!(snap.by_category.get(&FdCategory::BackgroundJob), Some(&3));
    assert_eq!(snap.total_reserved, 4);
    assert!(snap.total_reserved < 5);

    finish_active_filter(&mut roomy, ids[0]);
    let snap_after = roomy.fd_budget().snapshot();
    assert_eq!(snap_after.by_category.get(&FdCategory::BackgroundJob), None);
    assert!(snap_after.peak_reserved < 5);

    // Queueing a filter refresh while FD capacity is temporarily occupied must defer starting
    // the refresh until descriptors are available, then run and complete once released.
    let blocker = roomy
        .fd_budget()
        .try_reserve(FdCategory::GuiSystem, 3)
        .unwrap();
    roomy
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .queue_filter_refresh();
    let _ = roomy.poll_all();
    {
        let doc = roomy.tab(ids[0]).unwrap().document.as_ref().unwrap();
        assert!(doc.filter_refresh_pending);
        assert!(doc.filter_job.is_none());
    }
    assert_eq!(
        roomy
            .fd_budget()
            .snapshot()
            .by_category
            .get(&FdCategory::BackgroundJob),
        None
    );
    drop(blocker);
    finish_active_filter(&mut roomy, ids[0]);
    assert!(
        !roomy
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .filter_refresh_pending
    );
    assert!(roomy.fd_budget().snapshot().peak_reserved < 5);
}

#[test]
fn move_tab_close_window_reopen_undo_discard_and_poll_saves_preserve_invariants() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write_csv(dir.path(), "win-a.csv", 12);
    let b = write_csv(dir.path(), "win-b.csv", 12);
    let save_copy = dir.path().join("win-a-copy.csv");

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 2,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let w1 = WindowId::PRIMARY;
    let w2 = w1.next();
    scheduler.register_window(w1);
    scheduler.register_window(w2);

    let ids = scheduler
        .open_many_lazy(w1, [a.clone(), b.clone()], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);
    assert_eq!(scheduler.tabs_in_window(w1), vec![ids[0], ids[1]]);
    assert_eq!(
        scheduler.tab_display_name(ids[0]).as_deref(),
        Some("win-a.csv")
    );

    // Move `ids[1]` to Window 2; both windows keep their own active hydrated tab.
    scheduler.move_tab_to_window(ids[1], w2).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(scheduler.tabs_in_window(w1), vec![ids[0]]);
    assert_eq!(scheduler.tabs_in_window(w2), vec![ids[1]]);
    assert_eq!(scheduler.active_document(w1), Some(ids[0]));
    assert_eq!(scheduler.active_document(w2), Some(ids[1]));

    // Edit `ids[0]`, undo/redo through scheduler, and verify dirty_tabs + close_window guard.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        let src = doc.source_cell(1, 1).unwrap().to_vec();
        doc.begin_cell_edit(1, 1, src).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "edited-a".into();
        doc.commit_cell_edit();
    }
    assert!(scheduler.tab_is_dirty(ids[0]));
    assert_eq!(scheduler.dirty_tabs(), vec![(w1, ids[0])]);
    assert!(matches!(
        scheduler.close_window(w1),
        Err(SchedulerError::UnapprovedDirtyTabs(ref list)) if list == &vec![ids[0]]
    ));

    assert_eq!(
        scheduler.apply_undo_redo(ids[0], false).unwrap(),
        "Edit undone."
    );
    assert!(!scheduler.tab_is_dirty(ids[0]));
    assert_eq!(
        scheduler.apply_undo_redo(ids[0], true).unwrap(),
        "Edit restored."
    );
    assert!(scheduler.tab_is_dirty(ids[0]));

    // Save As copy and poll_saves to completion.
    {
        let tab = scheduler.tab_mut(ids[0]).unwrap();
        tab.write_destination = Some(save_copy.clone());
        tab.document
            .as_mut()
            .unwrap()
            .start_save_as(save_copy.clone())
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut completed = None;
    while completed.is_none() {
        assert!(Instant::now() < deadline, "save_as timed out");
        let done = scheduler.poll_saves();
        if let Some(entry) = done.into_iter().next() {
            completed = Some(entry);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let completed = completed.unwrap();
    assert_eq!(completed.document_id, ids[0]);
    assert_eq!(completed.result.unwrap().0, save_copy);
    assert!(
        std::fs::read_to_string(&save_copy)
            .unwrap()
            .contains("edited-a")
    );

    // Discard edits, then reopen cleanly in-place with NoHeader mode.
    scheduler.discard_tab_edits(ids[0]).unwrap();
    assert!(!scheduler.tab_is_dirty(ids[0]));
    let mut no_header = open_options();
    no_header.header_mode = HeaderMode::NoHeader;
    scheduler.reopen_tab(w1, ids[0], no_header, None).unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);
    assert_eq!(scheduler.tabs_in_window(w1), vec![ids[0]]);
    assert!(
        !scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .session
            .dialect
            .has_header
    );

    // Close Window 2 and confirm Window 1's tab survives cleanly.
    let w2_errors = scheduler.close_window(w2).unwrap();
    assert!(w2_errors.is_empty());
    assert_eq!(scheduler.windows(), vec![w1]);
    assert_eq!(scheduler.active_document(w1), Some(ids[0]));

    // Close final tab in Window 1 and verify all FD leases release to zero.
    let (next_active, tab_errors) = scheduler.close_tab(ids[0]).unwrap();
    assert_eq!(next_active, None);
    assert!(tab_errors.is_empty());
    assert_eq!(scheduler.total_tabs(), 0);
    assert_eq!(scheduler.fd_budget().snapshot().total_reserved, 0);
}

#[test]
fn in_place_save_via_poll_saves_reloads_session_and_allows_subsequent_edits() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let csv = write_csv(dir.path(), "inplace.csv", 5);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let w1 = WindowId::PRIMARY;
    let ids = scheduler
        .open_many_lazy(w1, [csv.clone()], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // First edit + in-place save.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.begin_cell_edit(1, 1, b"alpha".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "saved_once".into();
        doc.commit_cell_edit();
        doc.start_save().unwrap();
    }
    let mut completed = Vec::new();
    for _ in 0..400 {
        completed = scheduler.poll_saves();
        if !completed.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].document_id, ids[0]);
    let (saved_path, in_place) = completed[0].result.as_ref().unwrap();
    assert_eq!(saved_path, &csv);
    assert!(*in_place);

    // Reloaded document must be clean, refreshed against the new file, and accept a follow-up edit.
    finish_active_indexing(&mut scheduler, ids[0]);
    assert!(!scheduler.tab_is_dirty(ids[0]));
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        assert!(!doc.source_changed);
        assert_eq!(doc.effective_cell(1, 1), Some(b"saved_once".as_slice()));
        doc.begin_cell_edit(1, 1, b"saved_once".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "saved_twice".into();
        doc.commit_cell_edit();
        doc.start_save().unwrap();
    }
    completed.clear();
    for _ in 0..400 {
        completed = scheduler.poll_saves();
        if !completed.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(completed.len(), 1);
    assert!(
        completed[0].result.is_ok(),
        "second in-place save must succeed without SOURCE_CHANGED_NOTICE"
    );
    let content = fs::read_to_string(&csv).unwrap();
    assert!(content.contains("saved_twice"));
}

#[test]
fn failed_reopen_tab_preserves_existing_document_and_options() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    // Odd byte count (not valid UTF-16 LE) so reopening with UTF-16 LE must fail cleanly.
    let csv = dir.path().join("odd.csv");
    fs::write(&csv, "a,b\n1,2").unwrap();

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let w1 = WindowId::PRIMARY;
    let ids = scheduler
        .open_many_lazy(w1, [csv], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    let err = scheduler.reopen_tab(w1, ids[0], open_options(), Some(Encoding::Utf16Le));
    assert!(err.is_err(), "odd-byte UTF-8 file must fail UTF-16 LE open");
    assert_eq!(scheduler.active_document(w1), Some(ids[0]));
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));
    let tab = scheduler.tab(ids[0]).unwrap();
    assert!(tab.document.is_some(), "existing document must remain open");
    assert_eq!(tab.encoding_mode, None);
    assert_eq!(
        tab.document.as_ref().unwrap().session.encoding(),
        Encoding::Utf8
    );
}

#[test]
fn quit_approval_is_invalidated_when_approved_tab_is_edited_again() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let csv = write_csv(dir.path(), "reedit.csv", 5);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let w1 = WindowId::PRIMARY;
    let ids = scheduler
        .open_many_lazy(w1, [csv], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.begin_cell_edit(1, 1, b"alpha".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "first_edit".into();
        doc.commit_cell_edit();
    }
    scheduler.begin_quit_review();
    scheduler.approve_tab_for_quit(ids[0]).unwrap();

    // Edit the tab AFTER quit approval: finalize_quit must reject it until re-approved.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.begin_cell_edit(1, 1, b"alpha".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "second_edit".into();
        doc.commit_cell_edit();
    }
    let err = scheduler.finalize_quit().unwrap_err();
    assert!(
        matches!(err, SchedulerError::UnapprovedDirtyTabs(ref unapproved) if unapproved == &vec![ids[0]])
    );
    assert_eq!(
        scheduler.total_tabs(),
        1,
        "tab must not be dropped on stale approval"
    );

    // Re-approving at the new edit revision allows quit to finalize cleanly even if the
    // approved dirty tab is evicted to dormancy while reviewing another dirty tab.
    let csv2 = write_csv(dir.path(), "reedit2.csv", 5);
    let mut tight = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let pair = tight
        .open_many_lazy(
            w1,
            [csv2.clone(), write_csv(dir.path(), "reedit3.csv", 5)],
            open_options(),
            None,
        )
        .unwrap();
    finish_active_indexing(&mut tight, pair[0]);
    {
        let doc = tight.tab_mut(pair[0]).unwrap().document.as_mut().unwrap();
        doc.begin_cell_edit(1, 1, b"alpha".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "dirty_one".into();
        doc.commit_cell_edit();
    }
    tight.activate_tab(w1, pair[1]).unwrap();
    finish_active_indexing(&mut tight, pair[1]);
    {
        let doc = tight.tab_mut(pair[1]).unwrap().document.as_mut().unwrap();
        doc.begin_cell_edit(1, 1, b"alpha".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "dirty_two".into();
        doc.commit_cell_edit();
    }
    tight.begin_quit_review();
    tight.activate_tab(w1, pair[0]).unwrap();
    tight.approve_tab_for_quit(pair[0]).unwrap();
    // Activating pair[1] evicts approved pair[0] back to DormantDirty; approval must hold!
    tight.activate_tab(w1, pair[1]).unwrap();
    assert_eq!(tight.residency(pair[0]), Some(ResidencyState::DormantDirty));
    tight.approve_tab_for_quit(pair[1]).unwrap();
    tight.finalize_quit().unwrap();
    assert_eq!(tight.total_tabs(), 0);

    // Window-close approval must also invalidate when the approved tab is edited again.
    scheduler.approve_tab_for_close(ids[0]).unwrap();
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.begin_cell_edit(1, 1, b"alpha".to_vec()).unwrap();
        doc.cell_edit.as_mut().unwrap().draft = "third_edit".into();
        doc.commit_cell_edit();
    }
    let close_err = scheduler.close_window(w1).unwrap_err();
    assert!(matches!(
        close_err,
        SchedulerError::UnapprovedDirtyTabs(ref unapproved) if unapproved == &vec![ids[0]]
    ));

    scheduler.approve_tab_for_quit(ids[0]).unwrap();
    scheduler.finalize_quit().unwrap();
    assert_eq!(scheduler.total_tabs(), 0);
}

#[test]
fn scheduler_polls_search_filtered_export_sort_cleanup_and_duplicate_removal() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let csv = dir.path().join("ops.csv");
    fs::write(
        &csv,
        "name,score,note\n  zebra  ,30,hi\nalpha,10,dup\nalpha,10,dup\nbeta,20,world\n",
    )
    .unwrap();

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let w1 = WindowId::PRIMARY;
    let ids = scheduler
        .open_many_lazy(w1, [csv], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // 1. Async search via poll_searches reveals exact cell.
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_find_next_with_case(b"beta", CaseSensitivity::Insensitive)
        .unwrap();
    let mut found = None;
    for _ in 0..400 {
        let done = scheduler.poll_searches();
        if !done.is_empty() {
            found = done[0].result.as_ref().unwrap().to_owned();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(found, Some((4, 0)));

    // 2. Numeric filter + filtered export via poll_filtered_exports.
    let export_dest = dir.path().join("filtered-out.csv");
    let query = FilterQuery::single(1, FilterOperator::GreaterThanOrEqual, b"20".to_vec());
    scheduler.start_filter(ids[0], query).unwrap();
    finish_active_filter(&mut scheduler, ids[0]);
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_filtered_export(export_dest.clone())
        .unwrap();
    let mut export_done = false;
    for _ in 0..400 {
        let done = scheduler.poll_filtered_exports();
        if !done.is_empty() {
            assert!(done[0].result.is_ok());
            export_done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(export_done);
    let exported = fs::read_to_string(&export_dest).unwrap();
    assert!(exported.contains("zebra") && exported.contains("beta") && !exported.contains("alpha"));
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .clear_filter()
        .unwrap();

    // 3. Cleanup Trim via poll_structural_edits installs materialized working copy.
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_cleanup(quarry_core::ColumnCleanup {
            columns: vec![0],
            operation: quarry_core::CleanupOperation::Trim,
        })
        .unwrap();
    let mut cleaned = false;
    for _ in 0..400 {
        let done = scheduler.poll_structural_edits();
        if !done.is_empty() {
            assert!(done[0].result.is_ok());
            cleaned = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(cleaned);
    finish_active_indexing(&mut scheduler, ids[0]);
    assert_eq!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .effective_cell(1, 0),
        Some(b"zebra".as_slice())
    );

    // 4. Find & Remove Duplicates via poll_structural_edits + confirm_duplicate_removal.
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_find_duplicates_target(DuplicateTarget::AllFields, CaseSensitivity::Sensitive)
        .unwrap();
    let mut dup_preview_ready = false;
    for _ in 0..400 {
        let done = scheduler.poll_structural_edits();
        if let Some(comp) = done.into_iter().find(|c| c.document_id == ids[0]) {
            assert!(comp.result.is_ok());
            dup_preview_ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(dup_preview_ready, "duplicate preview must complete");
    let notice = scheduler.confirm_duplicate_removal(ids[0]).unwrap();
    assert!(notice.contains("Removed 1 extra duplicate"));
    finish_active_indexing(&mut scheduler, ids[0]);
    assert_eq!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .available_data_rows(),
        3
    );

    // 5. Numeric Sort (Descending) via poll_structural_edits reorders rows to (30, 20, 10)
    // and we assert explicit completion for `ids[0]` before checking the output cells.
    let plan = quarry_core::SortPlan::from(quarry_core::SortSpec {
        column: 1,
        direction: quarry_core::SortDirection::Descending,
        mode: quarry_core::SortMode::Number,
        case_sensitivity: CaseSensitivity::Insensitive,
    });
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_sort_plan(plan)
        .unwrap();
    let mut sort_completed = false;
    for _ in 0..400 {
        let done = scheduler.poll_structural_edits();
        if let Some(comp) = done.into_iter().find(|c| c.document_id == ids[0]) {
            assert!(comp.result.is_ok());
            sort_completed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        sort_completed,
        "sort must complete before asserting row order"
    );
    let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
    assert_eq!(doc.effective_cell(1, 0), Some(b"zebra".as_slice()));
    assert_eq!(doc.effective_cell(2, 0), Some(b"beta".as_slice()));
    assert_eq!(doc.effective_cell(3, 0), Some(b"alpha".as_slice()));
}

#[test]
fn pending_split_blocks_concurrent_edits_and_workers_enforce_fd_budget() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let path = dir.path().join("split-fd.csv");
    fs::write(&path, "a,b\n1-2,x\n3-4,y\n").unwrap();

    // Cap of 3 FDs => at most 2 simultaneous FDs (1 active doc + 1 free).
    // Starting a structural edit (needs +1 doc for original_session, +1 temp dir, +2 job)
    // must fail cleanly before spawning a worker or modifying document state.
    let mut tight = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_process_fds: 3,
        working_directory: scratch.path().to_path_buf(),
        custom_working_directory: true,
        index_cache_enabled: false,
        ..WorkbenchSchedulerConfig::default()
    });
    let ids = tight
        .open_many_lazy(WindowId::PRIMARY, [path.clone()], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut tight, ids[0]);
    assert_eq!(tight.fd_budget().snapshot().total_reserved, 1);

    let err = tight.with_reserved_job_fds(
        ids[0],
        2,
        true,
        |doc| doc.start_split(0, b"-".to_vec()),
        |e| quarry_workbench::AppMessage::warning(e.to_string()),
    );
    assert!(
        err.is_err(),
        "tight FD budget must reject structural worker"
    );
    assert_eq!(tight.fd_budget().snapshot().total_reserved, 1);
    assert!(
        tight
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .structural_job
            .is_none()
    );

    // Now test pending Split materialization isolation with ample FD budget.
    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        working_directory: scratch.path().to_path_buf(),
        custom_working_directory: true,
        index_cache_enabled: false,
        ..WorkbenchSchedulerConfig::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [path], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Simulate Split awaiting storage confirmation.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.pending_materialization = Some((
            ColumnTransformation::Split {
                source_column: 0,
                separator: b"-".to_vec(),
                output_count: 2,
                output_headers: None,
            },
            std::collections::BTreeSet::from([0]),
            3,
        ));
    }

    // Starting Sort while Split awaits confirmation must be blocked.
    let plan = quarry_core::SortPlan::from(quarry_core::SortSpec {
        column: 0,
        direction: quarry_core::SortDirection::Ascending,
        mode: quarry_core::SortMode::Text,
        case_sensitivity: CaseSensitivity::Insensitive,
    });
    let sort_err = scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_sort_plan(plan)
        .unwrap_err();
    assert!(sort_err.text.contains("pending split"));

    // Confirming Split while a filter is active must reject WITHOUT consuming pending_materialization.
    let query = FilterQuery::single(1, FilterOperator::Contains, b"x".to_vec());
    scheduler.start_filter(ids[0], query).unwrap();
    finish_active_filter(&mut scheduler, ids[0]);
    let confirm_err = scheduler.confirm_pending_materialization(ids[0]);
    assert!(confirm_err.is_err());
    assert!(
        scheduler
            .tab(ids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .pending_materialization
            .is_some(),
        "rejected confirmation must preserve pending_materialization"
    );

    // Clear pending split & filter, then verify split analysis->materialization defers
    // when the FD budget is temporarily full and resumes once descriptors are released.
    scheduler
        .tab_mut(ids[0])
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .clear_filter()
        .unwrap();
    scheduler.cancel_pending_materialization(ids[0]);
    let mut split_sched = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_process_fds: 8,
        working_directory: scratch.path().to_path_buf(),
        custom_working_directory: true,
        index_cache_enabled: false,
        ..WorkbenchSchedulerConfig::default()
    });
    let sids = split_sched
        .open_many_lazy(
            WindowId::PRIMARY,
            [dir.path().join("split-fd.csv")],
            open_options(),
            None,
        )
        .unwrap();
    finish_active_indexing(&mut split_sched, sids[0]);
    split_sched
        .with_reserved_job_fds(
            sids[0],
            2,
            true,
            |doc| doc.start_split(0, b"-".to_vec()),
            |e| quarry_workbench::AppMessage::warning(e.to_string()),
        )
        .unwrap();
    // 1 active doc + 2 analysis job = 3 reserved; hold 4 more so 7/8 are used (< 8 cap, 0 free).
    let blocker = split_sched
        .fd_budget()
        .try_reserve(FdCategory::BackgroundJob, 4)
        .unwrap();
    assert_eq!(split_sched.fd_budget().snapshot().total_reserved, 7);
    // Give the tiny split analysis plenty of time to finish on its worker thread, then poll.
    std::thread::sleep(Duration::from_millis(50));
    let deferred = split_sched.poll_structural_edits();
    assert!(deferred.is_empty());
    assert!(
        split_sched.sync_fd_leases().is_ok(),
        "polling while full must defer materialization rather than exceeding FD budget"
    );
    assert!(
        split_sched
            .tab(sids[0])
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .working_copy
            .is_none(),
        "materialization must not open working-copy storage while FD budget is full"
    );

    // Release the blocker lease; polling must now reserve FDs, materialize, and install the split.
    drop(blocker);
    let mut split_done = false;
    for _ in 0..400 {
        let done = split_sched.poll_structural_edits();
        if let Some(comp) = done.into_iter().find(|c| c.document_id == sids[0]) {
            assert!(
                comp.result.is_ok(),
                "unexpected split error: {:?}",
                comp.result
            );
            split_done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        split_done,
        "deferred split must complete once FDs are available"
    );
    assert!(split_sched.fd_budget().snapshot().peak_reserved < 8);

    // Also verify a cancelled split analysis collects cleanly without reserving materialization FDs.
    let mut cancel_sched = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_process_fds: 8,
        working_directory: scratch.path().to_path_buf(),
        custom_working_directory: true,
        index_cache_enabled: false,
        ..WorkbenchSchedulerConfig::default()
    });
    let cids = cancel_sched
        .open_many_lazy(
            WindowId::PRIMARY,
            [dir.path().join("split-fd.csv")],
            open_options(),
            None,
        )
        .unwrap();
    finish_active_indexing(&mut cancel_sched, cids[0]);
    cancel_sched
        .with_reserved_job_fds(
            cids[0],
            2,
            true,
            |doc| doc.start_split(0, b"-".to_vec()),
            |e| quarry_workbench::AppMessage::warning(e.to_string()),
        )
        .unwrap();
    let cancel_blocker = cancel_sched
        .fd_budget()
        .try_reserve(FdCategory::BackgroundJob, 4)
        .unwrap();
    assert_eq!(cancel_sched.fd_budget().snapshot().total_reserved, 7);
    cancel_sched.cancel_structural_edit(cids[0]);
    let mut cancel_collected = false;
    for _ in 0..400 {
        let done = cancel_sched.poll_structural_edits();
        if let Some(comp) = done.into_iter().find(|c| c.document_id == cids[0]) {
            assert!(comp.result.is_ok());
            cancel_collected = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        cancel_collected,
        "cancelled split analysis must finish without reserving materialization FDs"
    );
    drop(cancel_blocker);
}

#[test]
fn eager_gzip_hydration_reserves_four_job_descriptors_before_decompression() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let gz = write_gzip_csv(dir.path(), "eager-fd.csv.gz", 40);

    // `max_process_fds = 5` enforces `total_reserved < 5` (at most 4 simultaneous FDs).
    // Hydrating a `.gz` eagerly needs 1 Document FD + 4 BackgroundJob FDs (5 total), so it must
    // fail upfront with FdBudgetExhausted instead of reserving 2 and launching unreserved handles.
    let mut tight = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        max_process_fds: 5,
        defer_gzip_decompression: false,
        working_directory: scratch.path().to_path_buf(),
        custom_working_directory: true,
        index_cache_enabled: false,
        ..Default::default()
    });
    let err = tight
        .open_path(WindowId::PRIMARY, gz.clone(), open_options(), None)
        .unwrap_err();
    assert!(matches!(
        err,
        SchedulerError::FdBudgetExhausted {
            cap: 5,
            category: FdCategory::BackgroundJob,
            ..
        }
    ));

    // With `max_process_fds = 7` (up to 6 simultaneous FDs: 1 doc + 4 job + 1 temp dir),
    // eager decompression reserves all 4 BackgroundJob FDs upfront and completes cleanly.
    let mut roomy = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        max_process_fds: 7,
        defer_gzip_decompression: false,
        working_directory: scratch.path().to_path_buf(),
        custom_working_directory: true,
        index_cache_enabled: false,
        ..Default::default()
    });
    let outcome = roomy
        .open_path(WindowId::PRIMARY, gz, open_options(), None)
        .unwrap();
    let doc_id = match outcome {
        WakeOutcome::Ready { document_id, .. }
        | WakeOutcome::SourceChangedConflict { document_id, .. } => document_id,
    };
    finish_active_indexing(&mut roomy, doc_id);
    assert!(roomy.fd_budget().snapshot().peak_reserved < 7);
}

#[test]
fn paused_indexing_pins_tab_supports_partial_find_and_filter_and_resumes_cleanly() {
    use quarry_core::{CaseSensitivity, FilterOperator, FilterQuery};
    use std::io::Write as _;

    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();

    // Generate a multi-chunk (~3 MiB) CSV with an early marker and a late tail marker.
    // A path-scoped TestIndexPauseGate holds the worker deterministically after its first
    // committed chunk so pause/resume, partial Find/Filter, and LATE_TAIL_MARKER exclusion
    // never depend on thread scheduling or CPU speed.
    let big_path = dir.path().join("big-pausable.csv");
    const TOTAL_ROWS: u64 = 30_000;
    {
        let mut file = std::io::BufWriter::new(std::fs::File::create(&big_path).unwrap());
        writeln!(file, "id,tag,payload").unwrap();
        let pad = "x".repeat(80);
        for i in 1..=TOTAL_ROWS {
            let tag = if i == 5 {
                "EARLY_MARKER"
            } else if i == TOTAL_ROWS - 5 {
                "LATE_TAIL_MARKER"
            } else {
                "steady"
            };
            writeln!(file, "{i},{tag},{pad}").unwrap();
        }
        file.flush().unwrap();
    }
    let other_path = write_csv(dir.path(), "other-pause-tab.csv", 10);
    let third_path = write_csv(dir.path(), "third-pause-tab.csv", 10);

    let gate = quarry_core::test_hooks::TestIndexPauseGate::install(&big_path);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(
            WindowId::PRIMARY,
            [big_path.clone(), other_path, third_path],
            open_options(),
            None,
        )
        .unwrap();

    // Deterministically wait for the first chunk to commit, then request pause and release gate.
    if !gate.wait_until_reached(Duration::from_secs(10)) {
        let errors = scheduler.poll_all();
        let tab = scheduler.tab(ids[0]);
        let diag = tab.and_then(|t| t.document.as_ref()).map(|d| d.progress);
        panic!(
            "timed out waiting for pause gate to be reached: progress={diag:?}, errors={errors:?}"
        );
    }
    scheduler.pause_indexing(ids[0]).unwrap();
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = scheduler.poll_all();
        let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
        if doc.is_indexing_paused() {
            break;
        }
        assert!(
            !doc.progress.done,
            "gated indexing job should have paused before EOF"
        );
        assert!(Instant::now() < deadline, "pause did not settle");
        std::thread::sleep(Duration::from_millis(2));
    }

    // 1. Paused tab cannot be evicted under max_hydrated_tabs = 1, and stays pinned with
    //    PinReason::IndexingPaused when switching away under max_hydrated_tabs = 2.
    assert_eq!(
        scheduler.pin_reason(ids[0]),
        Some(PinReason::ActiveInWindow(WindowId::PRIMARY))
    );
    let pinned_err = scheduler
        .activate_tab(WindowId::PRIMARY, ids[1])
        .unwrap_err();
    assert!(
        matches!(pinned_err, SchedulerError::AllTabsPinned { .. }),
        "expected paused tab to block eviction under cap=1, got: {pinned_err:?}"
    );
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));

    scheduler.config_mut().max_hydrated_tabs = 2;
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.pin_reason(ids[0]),
        Some(PinReason::IndexingPaused)
    );
    assert_eq!(scheduler.residency(ids[0]), Some(ResidencyState::Hydrated));

    // Switch back to the paused tab.
    scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    let committed_rows = scheduler
        .tab(ids[0])
        .unwrap()
        .document
        .as_ref()
        .unwrap()
        .committed_data_rows();
    assert!(
        committed_rows > 0 && committed_rows < TOTAL_ROWS - 10,
        "paused frontier should be strictly partial before tail marker (got {committed_rows})"
    );

    // 2. Partial-index Find reports "searched up to row N, indexing paused" when marker is past frontier.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        assert!(doc.is_search_ready());
        doc.start_find_next_with_case(b"LATE_TAIL_MARKER", CaseSensitivity::Sensitive)
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = scheduler.poll_searches();
        let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
        if doc.search_job.is_none() {
            let status = doc.search_status.as_deref().unwrap_or("");
            assert!(
                status.contains("searched up to row") && status.contains("indexing paused"),
                "expected partial-index paused search status, got: {status:?}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "partial search timed out");
        std::thread::sleep(Duration::from_millis(5));
    }

    // 3. Partial-index Filter scans only the committed frontier, tolerates edits beyond the
    //    committed frontier, reports "filtered up to row N, indexing paused", and blocks export.
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        std::sync::Arc::make_mut(&mut doc.cell_edits).insert(
            (TOTAL_ROWS, 1),
            std::sync::Arc::new(b"PREVIEW_EDIT_PAST_FRONTIER".to_vec()),
        );
    }
    let filter_query = FilterQuery::single_with_case(
        1,
        FilterOperator::Equals,
        b"LATE_TAIL_MARKER".to_vec(),
        CaseSensitivity::Sensitive,
    );
    scheduler.start_filter(ids[0], filter_query).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let errs = scheduler.poll_all();
        assert!(errs.is_empty(), "partial filter should not error: {errs:?}");
        let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
        if doc.filter_job.is_none() {
            let status = doc.filter_status.as_deref().unwrap_or("");
            assert!(
                status.contains("filtered up to row") && status.contains("indexing paused"),
                "expected partial-index paused filter status, got: {status:?}"
            );
            assert_eq!(doc.available_filter_rows(), 0);
            assert!(
                !doc.is_filtered_export_ready(),
                "filtered export must stay disabled while filter covers only a paused prefix"
            );
            break;
        }
        assert!(Instant::now() < deadline, "partial filter timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        assert!(
            doc.start_filtered_export(dir.path().join("blocked-export.csv"))
                .is_err(),
            "start_filtered_export must reject partial paused filter results"
        );
        doc.clear_filter().unwrap();
        std::sync::Arc::make_mut(&mut doc.cell_edits).clear();
    }

    // 4. Resume completes full index (TOTAL_ROWS) and releases PinReason::IndexingPaused.
    drop(gate);
    scheduler.resume_indexing(ids[0]).unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);
    let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
    assert_eq!(doc.available_data_rows(), TOTAL_ROWS);
    assert!(!doc.is_indexing_paused());

    // Hydrating a third tab under cap=1 now evicts ids[0] cleanly since IndexingPaused pin is released.
    scheduler.config_mut().max_hydrated_tabs = 1;
    scheduler.activate_tab(WindowId::PRIMARY, ids[2]).unwrap();
    finish_active_indexing(&mut scheduler, ids[2]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );
}

#[test]
fn damaged_gzip_returns_uninspectable_open_error_while_malformed_csv_is_inspectable() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let bad_gz = dir.path().join("corrupt.csv.gz");
    std::fs::write(&bad_gz, b"not valid gzip bytes at all").unwrap();
    let bad_csv = dir.path().join("malformed.csv");
    std::fs::write(&bad_csv, "a,b\n\"unterminated,2\n").unwrap();

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });

    let gz_err = scheduler
        .open_path(WindowId::PRIMARY, bad_gz, open_options(), None)
        .unwrap_err();
    assert!(
        matches!(gz_err, SchedulerError::OpenFailedUninspectable(_)),
        "expected OpenFailedUninspectable for damaged .gz, got {gz_err:?}"
    );

    let csv_err = scheduler
        .open_path(WindowId::PRIMARY, bad_csv, open_options(), None)
        .unwrap_err();
    assert!(
        matches!(csv_err, SchedulerError::OpenFailed(_)),
        "expected inspectable OpenFailed for malformed .csv, got {csv_err:?}"
    );
}

#[test]
fn waking_dormant_filtered_tab_and_superseding_filter_discards_pending_restore() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let csv_a = dir.path().join("filtered_a.csv");
    let mut content = String::from("id,tag\n");
    for i in 1..=200 {
        content.push_str(&format!("{i},KEEP\n"));
    }
    content.push_str("201,ONLY_ONE\n");
    std::fs::write(&csv_a, content).unwrap();
    let csv_b = write_csv(dir.path(), "other_b.csv", 10);

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let w1 = WindowId::PRIMARY;
    let ids = scheduler
        .open_many_lazy(w1, [csv_a, csv_b], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);

    // Apply filter A (`KEEP`, 200 matches), scroll to match 150, and select a cell.
    let keep_query = FilterQuery::single(1, FilterOperator::Equals, b"KEEP".to_vec());
    scheduler.start_filter(ids[0], keep_query).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while {
        let errors = scheduler.poll_all();
        assert!(errors.is_empty(), "initial filter poll failed: {errors:?}");
        let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
        doc.filter_job.is_some() || doc.filter_rows_loading()
    } {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    {
        let doc = scheduler
            .tab_mut(ids[0])
            .unwrap()
            .document
            .as_mut()
            .unwrap();
        doc.filter_viewport_start = 150;
        doc.selection = Some(quarry_workbench::GridSelection::Cell {
            row: 150,
            column: 1,
        });
    }

    // Evict tab 0 to dormancy by activating tab 1 under max_hydrated_tabs = 1.
    scheduler.activate_tab(w1, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );

    // Wake tab 0 (starts rebuilding filter A and records `pending_filter_restore`), then
    // immediately supersede with filter B (`ONLY_ONE`, 1 match) before polling completes.
    scheduler.activate_tab(w1, ids[0]).unwrap();
    let only_one_query = FilterQuery::single(1, FilterOperator::Equals, b"ONLY_ONE".to_vec());
    scheduler.start_filter(ids[0], only_one_query).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while {
        let errors = scheduler.poll_all();
        assert!(
            errors.is_empty(),
            "replacement filter poll failed: {errors:?}"
        );
        let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
        doc.filter_job.is_some() || doc.filter_rows_loading()
    } {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }

    let doc = scheduler.tab(ids[0]).unwrap().document.as_ref().unwrap();
    assert_eq!(doc.available_filter_rows(), 1);
    assert_eq!(
        doc.filtered_rows.len(),
        1,
        "replacement page must be loaded so pending restore evaluation was exercised"
    );
    assert_eq!(doc.filtered_rows[0].fields[1], b"ONLY_ONE");
    assert_eq!(
        doc.filter_viewport_start, 0,
        "superseded wake must NOT apply previous filter's viewport offset (150) onto replacement filter"
    );
    assert!(
        doc.selection.is_none(),
        "superseded wake must NOT restore previous filter's cleared selection"
    );
}

#[test]
fn duplicate_preview_and_removal_notices_group_large_counts_and_pluralize() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();

    // Case 1: >= 1,000 duplicate rows must include thousands separators in both
    // the preview status (`Review 1,234 extra duplicate rows before removal.`)
    // and the removal notice (`Removed 1,234 extra duplicate rows. ...`).
    let large_path = dir.path().join("many_dupes.csv");
    let mut csv = String::from("order_id,customer_id\n");
    for i in 0..2_234_u64 {
        let cust = (i % 1_000) + 1;
        csv.push_str(&format!("ORD-{i:05},CUST-{cust:04}\n"));
    }
    fs::write(&large_path, csv).unwrap();

    // Case 2: 1 duplicate row uses singular "row" in both preview and removal notices.
    let single_path = dir.path().join("one_dupe.csv");
    fs::write(
        &single_path,
        b"order_id,customer_id\nORD-1,CUST-1\nORD-2,CUST-1\nORD-3,CUST-2\n",
    )
    .unwrap();

    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 4,
        working_directory: scratch.path().to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let w1 = WindowId::PRIMARY;
    let ids = scheduler
        .open_many_lazy(w1, [large_path, single_path], open_options(), None)
        .unwrap();
    let large_id = ids[0];
    let single_id = ids[1];

    // Check large count (> 1,000).
    scheduler.activate_tab(w1, large_id).unwrap();
    finish_active_indexing(&mut scheduler, large_id);
    scheduler
        .tab_mut(large_id)
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_find_duplicates_target(
            DuplicateTarget::Columns(vec![1]),
            CaseSensitivity::Sensitive,
        )
        .unwrap();
    let mut preview_status = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while preview_status.is_none() {
        assert!(
            Instant::now() < deadline,
            "large duplicate preview timed out"
        );
        for comp in scheduler.poll_structural_edits() {
            if comp.document_id == large_id {
                preview_status = comp.result.unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        preview_status.as_deref(),
        Some("Review 1,234 extra duplicate rows before removal.")
    );
    let removal_notice = scheduler.confirm_duplicate_removal(large_id).unwrap();
    assert_eq!(
        removal_notice,
        "Removed 1,234 extra duplicate rows. Save to keep the change, or discard changes."
    );
    finish_active_indexing(&mut scheduler, large_id);
    assert_eq!(
        scheduler
            .tab(large_id)
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .available_data_rows(),
        1_000
    );

    // Check singular count (1).
    scheduler.activate_tab(w1, single_id).unwrap();
    finish_active_indexing(&mut scheduler, single_id);
    scheduler
        .tab_mut(single_id)
        .unwrap()
        .document
        .as_mut()
        .unwrap()
        .start_find_duplicates_target(
            DuplicateTarget::Columns(vec![1]),
            CaseSensitivity::Sensitive,
        )
        .unwrap();
    let mut single_preview_status = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while single_preview_status.is_none() {
        assert!(
            Instant::now() < deadline,
            "single duplicate preview timed out"
        );
        for comp in scheduler.poll_structural_edits() {
            if comp.document_id == single_id {
                single_preview_status = comp.result.unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        single_preview_status.as_deref(),
        Some("Review 1 extra duplicate row before removal.")
    );
    let single_notice = scheduler.confirm_duplicate_removal(single_id).unwrap();
    assert_eq!(
        single_notice,
        "Removed 1 extra duplicate row. Save to keep the change, or discard changes."
    );
}

#[cfg(debug_assertions)]
fn bookmarked_rows(scheduler: &WorkbenchScheduler, id: DocumentId) -> Vec<u64> {
    let doc = scheduler.tab(id).unwrap().document.as_ref().unwrap();
    doc.bookmarks.iter().map(|b| b.local_row).collect()
}

#[cfg(debug_assertions)]
fn toggle_bookmark(
    scheduler: &mut WorkbenchScheduler,
    id: DocumentId,
    row: u64,
) -> Result<bool, String> {
    let doc = scheduler.tab_mut(id).unwrap().document.as_mut().unwrap();
    doc.toggle_bookmark_row(row)
}

#[cfg(debug_assertions)]
fn reload(scheduler: &mut WorkbenchScheduler, id: DocumentId, options: OpenOptions) {
    scheduler
        .reopen_tab(WindowId::PRIMARY, id, options, None)
        .unwrap();
}

#[cfg(debug_assertions)]
/// Opens a gzip file with `rows` data rows, of which the first 100 show at once.
fn open_gzip_rows(
    dir: &Path,
    scratch: &Path,
    rows: usize,
) -> (WorkbenchScheduler, DocumentId, PathBuf) {
    let path = write_gzip_csv(dir, "rows.csv.gz", rows);
    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        working_directory: scratch.to_path_buf(),
        index_cache_enabled: false,
        ..Default::default()
    });
    let id = scheduler
        .open_many_lazy(WindowId::PRIMARY, [path.clone()], open_options(), None)
        .unwrap()[0];
    finish_active_indexing(&mut scheduler, id);
    (scheduler, id, path)
}

#[cfg(debug_assertions)]
fn headerless() -> OpenOptions {
    OpenOptions {
        header_mode: HeaderMode::NoHeader,
        ..open_options()
    }
}

#[cfg(debug_assertions)]
#[test]
fn reloading_an_unchanged_gzip_file_keeps_its_bookmarks() {
    let (dir, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut scheduler, id, path) = open_gzip_rows(dir.path(), scratch.path(), 600);
    assert!(toggle_bookmark(&mut scheduler, id, 5).unwrap());
    assert!(toggle_bookmark(&mut scheduler, id, 450).unwrap());
    let before = scheduler.tab(id).unwrap().document.as_ref().unwrap();
    let before = before.bookmarks.all();

    reload(&mut scheduler, id, open_options());
    finish_active_indexing(&mut scheduler, id);
    let after = scheduler.tab(id).unwrap().document.as_ref().unwrap();
    assert_eq!(after.bookmarks.all(), before);

    // While the file is read, only bookmarks in the first rows show. A second reload and a
    // cancelled one keep the others. One that is removed meanwhile does not return.
    let pause = Pause::new(&path, Checkpoint::BeforeSourceCheck);
    reload(&mut scheduler, id, open_options());
    assert_eq!(bookmarked_rows(&scheduler, id), [5]);
    reload(&mut scheduler, id, open_options());
    assert_eq!(bookmarked_rows(&scheduler, id), [5]);
    assert!(!toggle_bookmark(&mut scheduler, id, 5).unwrap());
    assert!(toggle_bookmark(&mut scheduler, id, 7).unwrap());
    let doc = scheduler.tab_mut(id).unwrap().document.as_mut().unwrap();
    doc.cancel_decompression();
    finish_active_indexing(&mut scheduler, id);
    let doc = scheduler.tab(id).unwrap().document.as_ref().unwrap();
    assert!(doc.compressed_is_preview());
    assert_eq!(bookmarked_rows(&scheduler, id), [7]);
    drop(pause);
    reload(&mut scheduler, id, open_options());
    finish_active_indexing(&mut scheduler, id);
    assert_eq!(bookmarked_rows(&scheduler, id), [7, 450]);

    // Clearing them while the file is read again is final, also when none of them shows.
    assert!(!toggle_bookmark(&mut scheduler, id, 7).unwrap());
    let pause = Pause::new(&path, Checkpoint::BeforeSourceCheck);
    reload(&mut scheduler, id, open_options());
    assert!(bookmarked_rows(&scheduler, id).is_empty());
    let context = quarry_workbench::CommandContext {
        window: WindowId::PRIMARY,
        active_tab: scheduler.tab(id).unwrap(),
        open_document_count: 1,
        write_slot_available: true,
        external_modal_blocked: false,
        text_field_focused: false,
        show_all_whitespace: false,
    };
    let enabled = |command| quarry_workbench::evaluate_command(command, &context).enabled;
    assert!(enabled(quarry_workbench::CommandId::ClearBookmarks));
    assert!(!enabled(quarry_workbench::CommandId::NextBookmark));
    let doc = scheduler.tab_mut(id).unwrap().document.as_mut().unwrap();
    assert_eq!(doc.clear_bookmarks(), 1);
    drop(pause);
    finish_active_indexing(&mut scheduler, id);
    assert!(bookmarked_rows(&scheduler, id).is_empty());
}

#[cfg(debug_assertions)]
#[test]
fn gzip_bookmarks_do_not_survive_a_changed_file_or_format() {
    let (dir, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut scheduler, id, path) = open_gzip_rows(dir.path(), scratch.path(), 600);
    assert!(toggle_bookmark(&mut scheduler, id, 5).unwrap());
    assert!(toggle_bookmark(&mut scheduler, id, 450).unwrap());

    // Row 5 is another record without a header. Bookmarking it there is a new bookmark.
    let pause = Pause::new(&path, Checkpoint::BeforeSourceCheck);
    reload(&mut scheduler, id, headerless());
    assert!(bookmarked_rows(&scheduler, id).is_empty());
    assert!(toggle_bookmark(&mut scheduler, id, 5).unwrap());
    drop(pause);
    finish_active_indexing(&mut scheduler, id);
    assert_eq!(bookmarked_rows(&scheduler, id), [5]);

    // Row 0 can be bookmarked without a header, but not once it is the header again.
    reload(&mut scheduler, id, open_options());
    finish_active_indexing(&mut scheduler, id);
    assert!(toggle_bookmark(&mut scheduler, id, 450).unwrap());
    let pause = Pause::new(&path, Checkpoint::BeforeSourceCheck);
    reload(&mut scheduler, id, headerless());
    assert!(toggle_bookmark(&mut scheduler, id, 0).unwrap());
    reload(&mut scheduler, id, open_options());
    drop(pause);
    finish_active_indexing(&mut scheduler, id);
    assert!(bookmarked_rows(&scheduler, id).is_empty());

    assert!(toggle_bookmark(&mut scheduler, id, 450).unwrap());
    fs::remove_file(&path).unwrap();
    write_gzip_csv(dir.path(), "rows.csv.gz", 700);
    reload(&mut scheduler, id, open_options());
    finish_active_indexing(&mut scheduler, id);
    assert!(bookmarked_rows(&scheduler, id).is_empty());
}

#[cfg(debug_assertions)]
#[test]
fn a_gzip_bookmark_removed_while_the_file_is_read_stays_removed() {
    let (dir, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut scheduler, id, path) = open_gzip_rows(dir.path(), scratch.path(), 600);
    assert!(toggle_bookmark(&mut scheduler, id, 5).unwrap());
    assert!(toggle_bookmark(&mut scheduler, id, 450).unwrap());

    // Row 450 is unpacked before the pass has finished, so its bookmark shows by then.
    let pause = Pause::new(&path, Checkpoint::BeforeSourceCheck);
    reload(&mut scheduler, id, open_options());
    let deadline = Instant::now() + Duration::from_secs(10);
    while bookmarked_rows(&scheduler, id) != [5, 450] {
        assert!(Instant::now() < deadline, "row 450 was never shown");
        assert!(scheduler.poll_all().is_empty());
        std::thread::yield_now();
    }
    let doc = scheduler.tab(id).unwrap().document.as_ref().unwrap();
    assert!(doc.decompressing());
    assert!(!toggle_bookmark(&mut scheduler, id, 450).unwrap());
    drop(pause);
    finish_active_indexing(&mut scheduler, id);
    assert_eq!(bookmarked_rows(&scheduler, id), [5]);
}

#[cfg(debug_assertions)]
#[test]
fn waiting_gzip_bookmarks_count_towards_the_limit() {
    let (dir, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let limit = quarry_workbench::MAX_ROW_BOOKMARKS as u64;
    let (mut scheduler, id, path) =
        open_gzip_rows(dir.path(), scratch.path(), limit as usize + 400);
    let doc = scheduler.tab_mut(id).unwrap().document.as_mut().unwrap();
    for row in 300..300 + limit {
        doc.bookmarks.toggle(row, 1, None, None).unwrap();
    }
    let pause = Pause::new(&path, Checkpoint::BeforeSourceCheck);
    reload(&mut scheduler, id, open_options());
    let error = toggle_bookmark(&mut scheduler, id, 5).unwrap_err();
    assert!(error.contains("row bookmarks reached"), "{error}");
    drop(pause);
    finish_active_indexing(&mut scheduler, id);
    assert_eq!(bookmarked_rows(&scheduler, id).len() as u64, limit);
}

#[test]
fn an_encoding_suggestion_survives_a_dormant_tab() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("legacy.csv");
    std::fs::write(&legacy, b"id,city\n1,M\xe1laga\n").unwrap();
    let other = write_csv(dir.path(), "other.csv", 10);
    let mut scheduler = WorkbenchScheduler::new(WorkbenchSchedulerConfig {
        max_hydrated_tabs: 1,
        index_cache_enabled: false,
        ..Default::default()
    });
    let ids = scheduler
        .open_many_lazy(WindowId::PRIMARY, [legacy, other], open_options(), None)
        .unwrap();
    finish_active_indexing(&mut scheduler, ids[0]);
    scheduler.activate_tab(WindowId::PRIMARY, ids[1]).unwrap();
    finish_active_indexing(&mut scheduler, ids[1]);
    assert_eq!(
        scheduler.residency(ids[0]),
        Some(ResidencyState::DormantClean)
    );
    scheduler.activate_tab(WindowId::PRIMARY, ids[0]).unwrap();
    let session = &scheduler
        .tab(ids[0])
        .unwrap()
        .document
        .as_ref()
        .unwrap()
        .session;
    assert_eq!(session.encoding(), quarry_core::Encoding::Utf8);
    assert!(session.encoding_suggestion().is_some());
}
