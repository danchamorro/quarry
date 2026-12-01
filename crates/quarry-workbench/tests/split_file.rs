#![cfg(any(target_os = "macos", target_os = "linux"))]

use quarry_core::{FilterOperator, FilterQuery, HeaderMode, OpenOptions, SplitFileHeaders};
use quarry_workbench::split_file::{SplitBy, SplitWorkflow};
use quarry_workbench::{Document, DocumentId, EditTarget, FdBudgetLedger};
use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const ORIGINAL: &[u8] = b"id,value\n1,red\n2,\"two\nlines\"\n3,red\n";

fn open_doc(path: &Path) -> Document {
    fs::write(path, ORIGINAL).unwrap();
    let mut doc = Document::prepare_with_encoding(
        path,
        OpenOptions {
            header_mode: HeaderMode::FirstRow,
            ..Default::default()
        },
        None,
    )
    .unwrap();
    doc.start_indexing().unwrap();
    until(|| {
        doc.poll().unwrap();
        doc.index.is_some() && doc.job.is_none()
    });
    doc
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for document operation"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn settle(split: &mut SplitWorkflow, doc: Option<&Document>) {
    until(|| {
        split.poll(doc);
        !split.busy()
    });
}

#[test]
fn split_suggestion_avoids_the_reserved_namespace_and_preserves_filename_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let root = tempfile::tempdir().unwrap();
    let mut doc = open_doc(&root.path().join(".QuArRy-SpLiT-X.csv"));
    assert_eq!(doc.suggested_split_folder(), root.path().join("file_parts"));
    for (input, expected) in [
        (b"ordinary.csv".as_slice(), b"ordinary_parts".as_slice()),
        (b"raw-\xff.csv", b"raw-\xff_parts"),
    ] {
        // A name displayed by the document need not be representable on the test volume.
        doc.logical_path = root.path().join(OsStr::from_bytes(input));
        assert_eq!(
            doc.suggested_split_folder(),
            root.path().join(OsStr::from_bytes(expected))
        );
    }
}

#[test]
fn bookmarked_split_preserves_sparse_edits_and_includes_filtered_out_records() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("three.csv");
    let mut doc = open_doc(&source);
    doc.rename_header(1, "note".into()).unwrap();
    doc.record_value_edit(EditTarget::Cell(1, 1), Some(b"edited".to_vec()));
    doc.toggle_bookmark_row(3).unwrap();
    doc.start_filter(FilterQuery::single(
        0,
        FilterOperator::Equals,
        b"1".to_vec(),
    ))
    .unwrap();
    until(|| {
        doc.poll_filter().unwrap();
        doc.filter_job.is_none() && !doc.filter_rows_loading()
    });

    let budget = FdBudgetLedger::default();
    let mut split = SplitWorkflow::default();
    split
        .check(
            &mut doc,
            DocumentId::new(1),
            SplitBy::Bookmarks,
            SplitFileHeaders::FirstFileOnly,
            None,
            &budget,
        )
        .unwrap();
    settle(&mut split, Some(&doc));
    let plan = split.plan().expect("split preview");
    assert_eq!((plan.part_count, plan.data_rows), (2, 3));
    let output = doc.suggested_split_folder();
    assert_eq!(output, root.path().join("three_parts"));
    assert!(!output.exists());
    let names = [plan.part_name(1), plan.part_name(2)];
    let expected = [
        b"id,note\n1,edited\n2,\"two\nlines\"\n".as_slice(),
        b"3,red\n",
    ];
    assert_eq!(
        plan.output_bytes,
        expected.iter().map(|part| part.len() as u64).sum::<u64>()
    );
    assert!(doc.join_reserved());
    assert!(doc.rename_header(1, "too late".into()).is_err());
    split.write(Some(&doc), output.clone(), &budget).unwrap();
    settle(&mut split, Some(&doc));
    assert!(split.finished, "{:?}", split.message);
    for (name, bytes) in names.iter().zip(expected) {
        assert_eq!(fs::read(output.join(name)).unwrap(), bytes);
    }
    assert_eq!(fs::read(source).unwrap(), ORIGINAL);
    assert!(doc.is_dirty());
    assert!(!doc.join_reserved());
}

#[test]
fn cancelling_or_losing_the_input_discards_unpublished_files_and_releases_the_document() {
    for cancel in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("three.csv");
        let mut doc = open_doc(&source);
        let destination = doc.suggested_split_folder();
        let mut split = SplitWorkflow::default();
        let budget = FdBudgetLedger::default();
        split
            .check(
                &mut doc,
                DocumentId::new(1),
                SplitBy::Rows(1),
                SplitFileHeaders::EveryFile,
                None,
                &budget,
            )
            .unwrap();
        settle(&mut split, Some(&doc));
        split
            .write(Some(&doc), destination.clone(), &budget)
            .unwrap();
        if cancel {
            split.cancel();
        }
        settle(&mut split, cancel.then_some(&doc));
        assert!(!split.finished);
        assert_eq!(split.error, !cancel);
        assert!(!doc.join_reserved());
        assert!(!destination.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
