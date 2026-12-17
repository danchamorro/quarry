//! Keep stderr backpressure out of conversion, cancellation and scratch cleanup.

use std::io::{self, Write};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub(crate) struct Diagnostics(Option<mpsc::SyncSender<String>>);

impl Diagnostics {
    pub(crate) fn line(&self, message: String) {
        if let Some(sender) = &self.0 {
            // Progress is best effort. Never wait for a stalled consumer.
            let _ = sender.try_send(message);
        } else {
            let _ = writeln!(io::stderr(), "{message}");
        }
    }

    pub(crate) fn buffered<T>(run: impl FnOnce(Self) -> T) -> T {
        let (send, lines) = mpsc::sync_channel::<String>(8);
        let (complete, drained) = mpsc::channel();
        // This worker owns only messages, never a source or a file operation.
        // A closed stderr (or inability to start the worker) drops diagnostics.
        let _ = std::thread::Builder::new()
            .name("quarry-stderr".into())
            .spawn(move || {
                for line in lines {
                    if writeln!(io::stderr(), "{line}").is_err() {
                        break;
                    }
                }
                let _ = complete.send(());
            });
        let result = run(Self(Some(send)));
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
