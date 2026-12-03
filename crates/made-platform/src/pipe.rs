//! Reading a child's output pipe without waiting for its end of file.
//!
//! A pipe ends only when every process holding its write end has closed it,
//! and the child is not necessarily the only one: a process spawned by another
//! thread at the same moment inherits it where std creates pipes
//! non-atomically (macOS), and the child can leave a helper behind. So once
//! the child has exited, the bytes already in the pipe are the whole output
//! and no end of file is awaited.
//!
//! Unix reads the pipe in non-blocking mode and polls it while idle;
//! elsewhere a reader thread feeds the same interface and the end of file is
//! still awaited. There the thread outlives the [`ChildPipe`] for as long as
//! another process holds the write end.

use std::io::{self, Read};
use std::process::{ChildStderr, ChildStdout};
#[cfg(not(unix))]
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const CHUNK_BYTES: usize = 16 * 1024;

/// One output pipe of a child process, drained by a caller's polling loop.
pub struct ChildPipe {
    #[cfg(unix)]
    stream: std::fs::File,
    #[cfg(not(unix))]
    chunks: mpsc::Receiver<io::Result<Vec<u8>>>,
    ended: bool,
}

impl ChildPipe {
    /// Take over a child's standard output.
    pub fn stdout(stream: ChildStdout) -> io::Result<Self> {
        Self::new(stream)
    }

    /// Take over a child's standard error.
    pub fn stderr(stream: ChildStderr) -> io::Result<Self> {
        Self::new(stream)
    }

    /// Take over the read end of a pipe whose write end a child holds.
    #[cfg(unix)]
    pub fn from_fd(fd: std::os::fd::OwnedFd) -> io::Result<Self> {
        Self::new(fd)
    }

    #[cfg(unix)]
    fn new(stream: impl Into<std::os::fd::OwnedFd>) -> io::Result<Self> {
        use std::os::fd::AsRawFd;

        let stream = std::fs::File::from(stream.into());
        let fd = stream.as_raw_fd();
        // SAFETY: `fd` is open and owned by `stream`, which outlives both calls.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: as above; only the descriptor's status flags change.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            stream,
            ended: false,
        })
    }

    #[cfg(not(unix))]
    fn new(mut stream: impl Read + Send + 'static) -> io::Result<Self> {
        let (sender, chunks) = mpsc::sync_channel(4);
        thread::Builder::new().spawn(move || {
            let mut chunk = [0; CHUNK_BYTES];
            loop {
                let read = match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => Ok(chunk[..read].to_vec()),
                    Err(error) => Err(error),
                };
                let failed = read.is_err();
                if sender.send(read).is_err() || failed {
                    break;
                }
            }
        })?;
        Ok(Self {
            chunks,
            ended: false,
        })
    }

    /// Pass what the pipe holds now to `accept`, chunk by chunk. Returns
    /// whether anything was read; fails with the first error `accept` returns
    /// or a read error.
    #[cfg(unix)]
    pub fn read_available<E: From<io::Error>>(
        &mut self,
        mut accept: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<bool, E> {
        let mut progressed = false;
        let mut chunk = [0; CHUNK_BYTES];
        while !self.ended {
            match self.stream.read(&mut chunk) {
                Ok(0) => self.ended = true,
                Ok(read) => {
                    progressed = true;
                    accept(&chunk[..read])?;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(progressed)
    }

    /// Pass what the reader thread has delivered to `accept`, as on Unix.
    #[cfg(not(unix))]
    pub fn read_available<E: From<io::Error>>(
        &mut self,
        mut accept: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<bool, E> {
        let mut progressed = false;
        while !self.ended {
            match self.chunks.try_recv() {
                Ok(Ok(chunk)) => {
                    progressed = true;
                    accept(&chunk)?;
                }
                Ok(Err(error)) => return Err(error.into()),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => self.ended = true,
            }
        }
        Ok(progressed)
    }

    /// Whether the end of file has been read.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Whether the output is complete once the child has exited and the pipe
    /// was read dry: always on Unix, at the end of file elsewhere.
    pub fn settled(&self) -> bool {
        cfg!(unix) || self.ended
    }

    /// Wait up to `timeout` for output on any of `pipes`, so a writer blocked
    /// on a full pipe resumes at once. A pipe that has ended is not polled: it
    /// would report hang-up again and again.
    #[cfg(unix)]
    pub fn wait_readable(pipes: &[&Self], timeout: Duration) {
        use std::os::fd::AsRawFd;

        let mut fds: Vec<_> = pipes
            .iter()
            .filter(|pipe| !pipe.ended)
            .map(|pipe| libc::pollfd {
                fd: pipe.stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if fds.is_empty() {
            thread::sleep(timeout);
            return;
        }
        let millis = i32::try_from(timeout.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX);
        // SAFETY: `fds` is a live, writable array of `fds.len()` entries whose
        // descriptors the borrowed pipes keep open for the whole call.
        let polled = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
        // An interrupted wait is as good as a timeout: the caller reads again.
        if polled < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            thread::sleep(timeout);
        }
    }

    /// Wait `timeout`: the reader thread has no descriptor to poll.
    #[cfg(not(unix))]
    pub fn wait_readable(_: &[&Self], timeout: Duration) {
        thread::sleep(timeout);
    }
}
