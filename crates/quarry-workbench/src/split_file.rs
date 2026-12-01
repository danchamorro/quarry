//! Document-bound planning, preview, and publication of a split output folder.

use crate::{Document, DocumentId, DocumentLease, FdBudgetLedger, FdCategory, FdLease};
use quarry_core::{
    BoundaryTrust, SplitFileHeaders, SplitFileJob, SplitFileMode, SplitFileOptions, SplitFilePlan,
    SplitFileStaged, SplitFileSummary,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

impl Document {
    pub fn split_file_disabled_reason(&self) -> Option<&'static str> {
        if self.is_live_watching() {
            return Some("Stop Live Watch before splitting this file.");
        }
        if self.source_changed || self.pending_verified_reopen.is_some() {
            return Some("Reopen the changed document before splitting.");
        }
        if self.is_section() && self.section_trust() != Some(BoundaryTrust::Verified) {
            return Some("Run Data → Verify Section Boundary before splitting this section.");
        }
        if self.join_reserved() {
            return Some(crate::JOIN_INPUT_RESERVED);
        }
        if self.pending_materialization.is_some()
            || self.structural_job.is_some()
            || self.save_job.is_some()
            || self.export_job.is_some()
            || self.section_verify_job.is_some()
        {
            return Some("Wait for the active file operation before splitting.");
        }
        if self.header_edit.is_some() || self.cell_edit.is_some() {
            return Some("Finish editing the current cell before splitting.");
        }
        self.compressed_unavailable_reason()
    }

    pub fn suggested_split_folder(&self) -> PathBuf {
        let logical = &self.logical_path;
        let mut name = logical
            .file_stem()
            .unwrap_or_else(|| std::ffi::OsStr::new("file"))
            .to_owned();
        name.push("_parts");
        if quarry_core::validate_split_folder_name(&name).is_err() {
            return logical.with_file_name("file_parts");
        }
        logical.with_file_name(name)
    }
}

#[derive(Clone, Copy)]
pub enum SplitBy {
    Rows(u64),
    Bookmarks,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    instance: u64,
    source: u64,
    edits: u64,
    header: u64,
}

impl Revision {
    fn of(doc: &Document) -> Self {
        Self {
            instance: doc.instance_id,
            source: doc.source_generation,
            edits: doc.edit_revision,
            header: doc.header_revision,
        }
    }
}

enum Work {
    Planning(SplitFileJob<SplitFilePlan>),
    Ready(Box<SplitFilePlan>),
    Writing(SplitFileJob<SplitFileStaged>),
    Finishing(JoinHandle<Result<Option<SplitFileSummary>, String>>),
}

struct Input {
    document: DocumentId,
    revision: Revision,
    lease: Arc<DocumentLease>,
}

#[derive(Default)]
pub struct SplitWorkflow {
    work: Option<Work>,
    input: Option<Input>,
    fds: Option<FdLease>,
    destination: Option<PathBuf>,
    pub message: Option<String>,
    pub error: bool,
    pub finished: bool,
    cancelled: bool,
}

impl SplitWorkflow {
    pub fn document(&self) -> Option<DocumentId> {
        self.input.as_ref().map(|i| i.document)
    }

    pub fn plan(&self) -> Option<&SplitFilePlan> {
        match &self.work {
            Some(Work::Ready(plan)) => Some(plan),
            _ => None,
        }
    }

    pub fn busy(&self) -> bool {
        matches!(
            self.work,
            Some(Work::Planning(_) | Work::Writing(_) | Work::Finishing(_))
        )
    }

    pub fn cancellable(&self) -> bool {
        !self.cancelled && matches!(self.work, Some(Work::Planning(_) | Work::Writing(_)))
    }

    pub fn progress_text(&self) -> Option<String> {
        let (label, progress) = match self.work.as_ref()? {
            Work::Planning(job) => ("Checking records", job.progress()),
            Work::Writing(job) => ("Writing parts", job.progress()),
            Work::Finishing(_) => return Some("Finishing split…".into()),
            Work::Ready(_) => return None,
        };
        if self.cancelled {
            return Some("Cancelling split…".into());
        }
        Some(format!(
            "{label} · {} of {}",
            crate::format_bytes(progress.bytes_scanned),
            crate::format_bytes(progress.total_bytes)
        ))
    }

    pub fn reserved_output(&self) -> Option<&Path> {
        matches!(self.work, Some(Work::Writing(_) | Work::Finishing(_)))
            .then_some(self.destination.as_deref())
            .flatten()
    }

    pub fn reset(&mut self) {
        if self.busy() {
            self.cancel();
        } else {
            *self = Self::default();
        }
    }

    pub fn check(
        &mut self,
        doc: &mut Document,
        id: DocumentId,
        by: SplitBy,
        headers: SplitFileHeaders,
        footer: Option<String>,
        budget: &FdBudgetLedger,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("A split is already running.".into());
        }
        *self = Self::default();
        if let Some(reason) = doc.split_file_disabled_reason() {
            return Err(reason.into());
        }
        let mode = match by {
            SplitBy::Rows(n) => SplitFileMode::Rows(n),
            SplitBy::Bookmarks => {
                if let Some(reason) = doc.split_at_bookmarks_disabled_reason() {
                    return Err(reason);
                }
                if doc.bookmarks.iter().any(|b| {
                    b.local_row > doc.data_start && b.key.source_generation != doc.source_generation
                }) {
                    return Err("Bookmarks belong to an earlier version of this document. Recreate them before splitting.".into());
                }
                // The scheduler resolves missing offsets off-thread. The split planner will
                // validate the captured row/offset pairs against the guarded source.
                let targets = doc
                    .bookmarks
                    .split_targets(doc.data_start)
                    .inspect_err(|_| {
                        doc.bookmark_offset_refresh_pending = true;
                    })?;
                SplitFileMode::Bookmarks(
                    targets
                        .into_iter()
                        .map(|t| (t.local_row, t.record_start_offset))
                        .collect(),
                )
            }
        };
        let lease = doc.reserve_file_input()?;
        let fds = budget
            .try_reserve(FdCategory::BackgroundJob, 8)
            .map_err(|e| e.to_string())?;
        let original = doc
            .original_session
            .as_ref()
            .map(|s| (s.path().to_owned(), s.source_guard()));
        let job = doc
            .session
            .plan_split_file(
                SplitFileOptions {
                    mode,
                    headers,
                    footer,
                },
                doc.frozen_header_edits(),
                Arc::clone(&doc.cell_edits),
                original,
            )
            .map_err(|e| e.to_string())?;
        self.input = Some(Input {
            document: id,
            revision: Revision::of(doc),
            lease,
        });
        self.fds = Some(fds);
        self.work = Some(Work::Planning(job));
        Ok(())
    }

    pub fn write(
        &mut self,
        doc: Option<&Document>,
        destination: PathBuf,
        budget: &FdBudgetLedger,
    ) -> Result<(), String> {
        if !self.current(doc) {
            self.reset();
            return Err("The document changed. Check the split again.".into());
        }
        let fds = budget
            .try_reserve(FdCategory::BackgroundJob, 8)
            .map_err(|e| e.to_string())?;
        if self.plan().is_none() {
            return Err("Check the split first.".into());
        }
        let Some(Work::Ready(plan)) = self.work.take() else {
            unreachable!()
        };
        match plan.start_write(destination.clone()) {
            Ok(job) => {
                self.destination = Some(destination);
                self.fds = Some(fds);
                self.work = Some(Work::Writing(job));
                self.message = None;
                self.error = false;
                Ok(())
            }
            Err(error) => {
                self.input = None;
                Err(error.to_string())
            }
        }
    }

    fn current(&self, doc: Option<&Document>) -> bool {
        self.input
            .as_ref()
            .zip(doc)
            .is_some_and(|(input, doc)| !doc.source_changed && input.revision == Revision::of(doc))
    }

    pub fn cancel(&mut self) {
        match &self.work {
            Some(Work::Planning(job)) => job.cancel(),
            Some(Work::Writing(job)) => job.cancel(),
            _ => return,
        }
        self.cancelled = true;
    }

    pub fn poll(&mut self, doc: Option<&Document>) {
        let done = match self.work.as_ref() {
            Some(Work::Planning(job)) => job.progress().done,
            Some(Work::Writing(job)) => job.progress().done,
            Some(Work::Finishing(worker)) => worker.is_finished(),
            _ => false,
        };
        if !done {
            return;
        }
        let current = self.current(doc);
        let outcome = match self.work.take().unwrap() {
            Work::Planning(job) => match job.wait() {
                Ok(Some(plan)) if current && !self.cancelled => {
                    self.work = Some(Work::Ready(Box::new(plan)));
                    self.fds = None;
                    return;
                }
                Ok(_) => Ok(None),
                Err(error) => Err(error.to_string()),
            },
            Work::Writing(job) => match job.wait() {
                Ok(Some(staged)) => {
                    let publish = current && !self.cancelled;
                    let input_lease = self.input.as_ref().map(|input| Arc::clone(&input.lease));
                    let fds = self.fds.take();
                    // Removal of up to 10,000 staged files and the final directory sync both belong off the UI thread.
                    self.work = Some(Work::Finishing(thread::spawn(move || {
                        let _resources = (input_lease, fds);
                        if publish {
                            staged.publish().map(Some).map_err(|e| e.to_string())
                        } else {
                            drop(staged);
                            Ok(None)
                        }
                    })));
                    return;
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error.to_string()),
            },
            Work::Finishing(worker) => worker
                .join()
                .unwrap_or_else(|_| Err("The split worker stopped unexpectedly.".into())),
            Work::Ready(_) => unreachable!(),
        };
        self.input = None;
        self.fds = None;
        self.error = outcome.is_err() || (matches!(outcome, Ok(None)) && !current);
        self.finished = matches!(outcome, Ok(Some(_)));
        self.message = Some(match outcome {
            Err(error) => error,
            Ok(None) if !current => "The document changed. Check the split again.".into(),
            Ok(None) => "Split cancelled.".into(),
            Ok(Some(summary)) => match summary.destination {
                Some(path) => format!("Split complete. Parts are in {}.", path.display()),
                None => {
                    "Split complete. The output folder’s location could not be confirmed.".into()
                }
            },
        });
        self.cancelled = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_split_reports_confirmed_location_or_success_with_unknown_location() {
        for (destination, expected) in [
            (
                Some(PathBuf::from("confirmed/parts")),
                "Split complete. Parts are in confirmed/parts.",
            ),
            (
                None,
                "Split complete. The output folder’s location could not be confirmed.",
            ),
        ] {
            let worker = thread::spawn(move || {
                Ok(Some(SplitFileSummary {
                    destination,
                    part_count: 3,
                    data_rows: 8,
                    bytes_written: 362,
                }))
            });
            while !worker.is_finished() {
                thread::yield_now();
            }
            let mut split = SplitWorkflow {
                work: Some(Work::Finishing(worker)),
                destination: Some(PathBuf::from("stale/parts")),
                ..Default::default()
            };
            split.poll(None);
            assert!(split.finished);
            assert!(!split.error);
            assert_eq!(split.message.as_deref(), Some(expected));
        }
    }
}
