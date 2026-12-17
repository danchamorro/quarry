//! A producer or consumer can stall with its end of a pipe still open.
//! A paused terminal can block a large stdout write the same way.
//! Keep Ctrl-C responsive without changing shared descriptor flags in the
//! calling shell. Always go through the normal error path for scratch cleanup.

use std::io::{self, Read, Write};

pub(super) const BUFFER_BYTES: usize = 512 * 1024;

pub(super) fn emit(text: &str) -> io::Result<()> {
    let mut writer = output()?;
    writer.write_all(text.as_bytes())?;
    writer.flush()
}

#[cfg(unix)]
pub(super) use unix::{input, output};

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::interrupt;
    use std::fs::File;
    use std::io::IsTerminal;
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::fs::FileTypeExt;
    use std::sync::mpsc;
    use std::time::Duration;

    fn ready(file: &File) -> io::Result<()> {
        let mut fd = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        while !interrupt::requested() {
            // SAFETY: one initialized pollfd, whose descriptor is borrowed
            // from a live file. On HUP/ERR the I/O call returns EOF/EPIPE.
            match unsafe { libc::poll(&mut fd, 1, 100) } {
                -1 => {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::Interrupted {
                        return Err(err);
                    }
                }
                0 => continue,
                _ => return Ok(()),
            }
        }
        Err(io::Error::other("conversion interrupted"))
    }

    pub(crate) fn input() -> io::Result<impl Read> {
        struct Input(File);
        impl Read for Input {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                ready(&self.0)?;
                self.0.read(buf)
            }
        }
        Ok(Input(io::stdin().as_fd().try_clone_to_owned()?.into()))
    }

    // A writable pipe can stall again during a large write. Waiting on an
    // acknowledgement instead of the descriptor keeps Ctrl-C responsive
    // without splitting every buffer into PIPE_BUF (512 bytes on macOS).
    struct Pipe {
        send: mpsc::Sender<Vec<u8>>,
        done: mpsc::Receiver<io::Result<Vec<u8>>>,
        // None while the worker owns the buffer. The next write or flush
        // collects the result before reporting success.
        buffer: Option<Vec<u8>>,
    }

    impl Pipe {
        fn buffer(&mut self) -> io::Result<Vec<u8>> {
            while !interrupt::requested() {
                if let Some(buffer) = self.buffer.take() {
                    return Ok(buffer);
                }
                match self.done.recv_timeout(Duration::from_millis(50)) {
                    Ok(result) => return result,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(io::Error::other("output writer stopped"));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            Err(io::Error::other("conversion interrupted"))
        }
    }

    impl Write for Pipe {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let mut buffer = self.buffer()?;
            let len = data.len().min(BUFFER_BYTES);
            buffer.clear();
            buffer.extend_from_slice(&data[..len]);
            self.send
                .send(buffer)
                .map_err(|_| io::Error::other("output writer stopped"))?;
            Ok(len)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.buffer = Some(self.buffer()?);
            Ok(())
        }
    }

    pub(crate) fn output() -> io::Result<Box<dyn Write>> {
        let mut file: File = io::stdout().as_fd().try_clone_to_owned()?.into();
        let kind = file.metadata()?.file_type();
        if !kind.is_fifo() && !kind.is_socket() && !file.is_terminal() {
            return Ok(Box::new(file));
        }
        let (send, requests) = mpsc::channel::<Vec<u8>>();
        let (reply, done) = mpsc::channel();
        // Only one bounded buffer can be in flight. The worker owns no input
        // or scratch files. Do not join a blocked write on cancellation: the
        // CLI must first unwind and remove its private copies before exiting.
        std::thread::Builder::new()
            .name("quarry-stdout".into())
            .spawn(move || {
                for buffer in requests {
                    let result = file.write_all(&buffer);
                    let failed = result.is_err();
                    if reply.send(result.map(|()| buffer)).is_err() || failed {
                        break;
                    }
                }
            })?;
        Ok(Box::new(Pipe {
            send,
            done,
            buffer: Some(Vec::new()),
        }))
    }
}

#[cfg(not(unix))]
pub(super) fn input() -> io::Result<impl Read> {
    Ok(io::stdin().lock())
}

#[cfg(not(unix))]
pub(super) fn output() -> io::Result<impl Write> {
    Ok(io::stdout().lock())
}
