//! A dry run keeps one example per affected field, in source order, so a
//! repeated bad value cannot crowd out problems in other columns.
use super::Report;
use std::fmt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_EXAMPLES: usize = 20;

#[derive(Debug)]
pub enum Review {
    Ready(Report),
    Invalid(Problems),
}

#[derive(Debug)]
pub struct Problems {
    pub cells: u64,
    pub columns: usize,
    pub examples: Vec<Problem>,
}

#[derive(Debug)]
pub struct Problem {
    /// One-based data row, excluding the header and preamble.
    pub row: u64,
    /// Physical source column, zero based, even after reordering.
    pub column: usize,
    pub cells: u64,
    pub message: String,
}

impl fmt::Display for Problems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} invalid {} across {} {}.",
            self.cells,
            if self.cells == 1 { "cell" } else { "cells" },
            self.columns,
            if self.columns == 1 {
                "column"
            } else {
                "columns"
            }
        )?;
        for example in &self.examples {
            write!(f, "\n  {}", example.message)?;
            if example.cells > 1 {
                write!(f, " ({} in this column)", example.cells)?;
            }
        }
        if self.examples.len() < self.columns {
            write!(
                f,
                "\n  Showing the first {} affected columns.",
                self.examples.len()
            )?;
        }
        Ok(())
    }
}

struct Count {
    total: AtomicU64,
    earliest: AtomicU64,
}

pub(super) struct Collector {
    counts: Vec<Count>,
    examples: Mutex<Vec<Problem>>,
}

impl Collector {
    pub fn new(width: usize) -> Self {
        Self {
            counts: (0..width)
                .map(|_| Count {
                    total: AtomicU64::new(0),
                    earliest: AtomicU64::new(u64::MAX),
                })
                .collect(),
            examples: Mutex::default(),
        }
    }

    pub fn record(&self, column: usize, row: u64, message: String) {
        let count = &self.counts[column];
        count.total.fetch_add(1, Ordering::Relaxed);
        if count.earliest.fetch_min(row, Ordering::Relaxed) <= row {
            return;
        }
        let mut examples = self.examples.lock().expect("JSON diagnostics");
        // A slower, earlier batch may overtake us while we wait for the lock.
        if count.earliest.load(Ordering::Relaxed) != row {
            return;
        }
        examples.retain(|issue| issue.column != column);
        let pos = examples.partition_point(|issue| (issue.row, issue.column) < (row, column));
        if pos < MAX_EXAMPLES {
            examples.insert(
                pos,
                Problem {
                    row,
                    column,
                    message,
                    cells: 0,
                },
            );
            examples.truncate(MAX_EXAMPLES);
        }
    }

    pub fn finish(&self, report: Report) -> Review {
        let mut examples = std::mem::take(&mut *self.examples.lock().expect("JSON diagnostics"));
        if examples.is_empty() {
            return Review::Ready(report);
        }
        for issue in &mut examples {
            issue.cells = self.counts[issue.column].total.load(Ordering::Relaxed);
        }
        let mut cells = 0u64;
        let mut columns = 0;
        for count in &self.counts {
            let n = count.total.load(Ordering::Relaxed);
            if n > 0 {
                cells = cells.saturating_add(n);
                columns += 1;
            }
        }
        Review::Invalid(Problems {
            cells,
            columns,
            examples,
        })
    }
}
