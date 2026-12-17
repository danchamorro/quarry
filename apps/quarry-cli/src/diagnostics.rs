//! Keep stderr backpressure out of conversion, cancellation and scratch cleanup.

use std::io::{self, Write};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub(crate) struct Diagnostics(Option<Senders>);

#[derive(Clone, Debug)]
struct Senders {
    lines: mpsc::SyncSender<Option<String>>,
    warnings: mpsc::SyncSender<String>,
}

struct Pending {
    lines: mpsc::Receiver<Option<String>>,
    warnings: mpsc::Receiver<String>,
}

impl Pending {
    fn write_to(self, mut output: impl Write) -> io::Result<()> {
        for line in self.lines {
            // Deliver cleanup warnings first when a stalled reader resumes.
            for message in self.warnings.try_iter().chain(line) {
                writeln!(output, "{message}")?;
            }
        }
        Ok(())
    }
}

impl Diagnostics {
    pub(crate) fn line(&self, message: String) {
        if let Some(sender) = &self.0 {
            // Progress is best effort. Never wait for a stalled consumer.
            let _ = sender.lines.try_send(Some(message));
        } else {
            let _ = writeln!(io::stderr(), "{message}");
        }
    }

    pub(crate) fn warning(&self, message: String) {
        if let Some(sender) = &self.0 {
            if sender.warnings.try_send(message).is_ok() {
                // Wake an idle worker. A full queue already guarantees a wakeup.
                let _ = sender.lines.try_send(None);
            }
        } else {
            self.line(message);
        }
    }

    fn channel() -> (Self, Pending) {
        let (lines, pending) = mpsc::sync_channel(8);
        // WorkingCopyCleanup records up to 16 errors, plus the stdin copy.
        let (warnings, errors) = mpsc::sync_channel(17);
        (
            Self(Some(Senders { lines, warnings })),
            Pending {
                lines: pending,
                warnings: errors,
            },
        )
    }

    pub(crate) fn buffered<T>(run: impl FnOnce(Self) -> T) -> T {
        let (log, pending) = Self::channel();
        let (complete, drained) = mpsc::channel();
        // This worker owns only messages, never a source or a file operation.
        // A closed stderr (or inability to start the worker) drops diagnostics.
        let _ = std::thread::Builder::new()
            .name("quarry-stderr".into())
            .spawn(move || {
                let _ = pending.write_to(io::stderr());
                let _ = complete.send(());
            });
        let result = run(log);
        // All senders have dropped along with the private inputs. Allow normal
        // readers to receive the last message without joining a blocked write.
        let _ = drained.recv_timeout(Duration::from_millis(200));
        result
    }
}

/// A blocked error stream must not keep a cancelled command alive at exit.
pub fn report_error(error: impl std::fmt::Display) {
    Diagnostics::buffered(|log| log.line(format!("error: {error}")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_warning_survives_a_full_progress_queue() {
        // Keep the reader paused until both progress and cleanup have run.
        let (log, pending) = Diagnostics::channel();
        for i in 0..32 {
            log.line(format!("progress {i}"));
        }
        let cleanup = crate::CleanupReport(Default::default(), log.clone());
        cleanup.0.report("test workspace");
        drop(cleanup);
        log.warning("stdin cleanup".into());
        drop(log);
        let mut output = Vec::new();
        pending.write_to(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        let mut lines = output.lines();
        assert!(lines.next().unwrap().contains("test workspace"));
        assert_eq!(lines.next(), Some("stdin cleanup"));
        assert_eq!(lines.next(), Some("progress 0"));
        assert!(!output.contains("progress 31"));
    }

    #[test]
    fn cleanup_without_progress_still_wakes_the_writer() {
        let (log, pending) = Diagnostics::channel();
        log.warning("cleanup".into());
        drop(log);
        let mut output = Vec::new();
        pending.write_to(&mut output).unwrap();
        assert_eq!(output, b"cleanup\n");
    }
}
