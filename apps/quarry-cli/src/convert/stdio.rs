//! A producer or consumer can stall with its end of a pipe still open.
//! Keep Ctrl-C responsive without changing shared descriptor flags in the
//! calling shell. Always go through the normal error path for scratch cleanup.

use std::io::{self, Read, Write};

#[cfg(unix)]
pub(super) use unix::{input, output};

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::interrupt;
    use std::fs::File;
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::fs::FileTypeExt;

    fn ready(file: &File, events: libc::c_short) -> io::Result<()> {
        let mut fd = libc::pollfd {
            fd: file.as_raw_fd(),
            events,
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
                ready(&self.0, libc::POLLIN)?;
                self.0.read(buf)
            }
        }
        Ok(Input(io::stdin().as_fd().try_clone_to_owned()?.into()))
    }

    pub(crate) fn output() -> io::Result<impl Write> {
        struct Output {
            file: File,
            pipe: bool,
        }
        impl Write for Output {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if !self.pipe || data.is_empty() {
                    return self.file.write(data);
                }
                ready(&self.file, libc::POLLOUT)?;
                // A full-sized buffered write can block again immediately.
                // Write only the atomic pipe unit before checking for signals.
                self.file.write(&data[..data.len().min(libc::PIPE_BUF)])
            }

            fn flush(&mut self) -> io::Result<()> {
                self.file.flush()
            }
        }
        let file: File = io::stdout().as_fd().try_clone_to_owned()?.into();
        let kind = file.metadata()?.file_type();
        Ok(Output {
            file,
            pipe: kind.is_fifo() || kind.is_socket(),
        })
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
