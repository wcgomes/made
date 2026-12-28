//! A connection to a local (Unix domain) socket that never outlives a moment
//! given in advance.

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// A connection whose reads and writes fail with `TimedOut` once its deadline
/// has passed, however slowly the other end feeds it.
pub struct LocalSocket {
    stream: backend::Stream,
    deadline: Instant,
}

/// The stream below a [`LocalSocket`]. Where there is none, it only has the
/// right shape.
pub type LocalStream = backend::Stream;

impl LocalSocket {
    /// Connects to the socket at `path`.
    ///
    /// # Errors
    ///
    /// Fails with `Unsupported` on Windows, with `NotFound` or
    /// `ConnectionRefused` when nothing listens, or with the system's error.
    pub fn connect(path: &Path, deadline: Instant) -> io::Result<Self> {
        let stream = match backend::connect(path) {
            // The system takes only short paths; a link may stand for one.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                backend::connect(&std::fs::canonicalize(path)?)?
            }
            connected => connected?,
        };
        backend::set_timeout(&stream, left(deadline)?)?;
        Ok(Self { stream, deadline })
    }

    /// The connection without its deadline: reads and writes wait as long as
    /// it takes.
    ///
    /// # Errors
    ///
    /// Fails with the system's error when the other end is gone.
    pub fn into_stream(self) -> io::Result<LocalStream> {
        self.stream.set_read_timeout(None)?;
        self.stream.set_write_timeout(None)?;
        Ok(self.stream)
    }

    /// Makes the next operation end at the deadline.
    fn limit(&self) -> io::Result<()> {
        // macOS refuses the change once the other end is gone. What it sent
        // can still be read, and nothing waits any more.
        let _ = backend::set_timeout(&self.stream, left(self.deadline)?);
        Ok(())
    }
}

/// The time until `deadline`, which must not have passed.
fn left(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(left)
}

/// A timeout of the system arrives as `WouldBlock`, which means something else
/// to a protocol reader.
fn timed_out<T>(result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| match error.kind() {
        io::ErrorKind::WouldBlock => io::ErrorKind::TimedOut.into(),
        _ => error,
    })
}

impl Read for LocalSocket {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.limit()?;
        timed_out(self.stream.read(buffer))
    }
}

impl Write for LocalSocket {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.limit()?;
        timed_out(self.stream.write(buffer))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(unix)]
mod backend {
    use std::io;
    pub use std::os::unix::net::UnixStream as Stream;
    use std::path::Path;
    use std::time::Duration;

    pub fn connect(path: &Path) -> io::Result<Stream> {
        Stream::connect(path)
    }

    pub fn set_timeout(stream: &Stream, limit: Duration) -> io::Result<()> {
        stream.set_read_timeout(Some(limit))?;
        stream.set_write_timeout(Some(limit))
    }
}

/// Nothing connects here, so the stream only has to have the right shape.
#[cfg(not(unix))]
mod backend {
    use std::io;
    pub use std::net::TcpStream as Stream;
    use std::path::Path;
    use std::time::Duration;

    pub fn connect(_path: &Path) -> io::Result<Stream> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn set_timeout(stream: &Stream, limit: Duration) -> io::Result<()> {
        stream.set_read_timeout(Some(limit))?;
        stream.set_write_timeout(Some(limit))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn a_connection_ends_at_its_deadline_and_reads_what_a_gone_end_sent() {
        use super::*;
        use std::os::unix::net::UnixListener;
        use std::thread;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("s");
        let soon = |ms| Instant::now() + Duration::from_millis(ms);
        let missing = LocalSocket::connect(&path, soon(1000)).err().unwrap();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        let listener = UnixListener::bind(&path).unwrap();

        // A long name that is a link to a short one, as Codex leaves.
        let deep = folder.path().join("d".repeat(120));
        std::fs::create_dir(&deep).unwrap();
        let link = deep.join("s");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let mut socket = LocalSocket::connect(&link, soon(20_000)).unwrap();
        let (mut other, _) = listener.accept().unwrap();
        other.write_all(b"last").unwrap();
        drop(other);
        let mut text = String::new();
        socket.read_to_string(&mut text).unwrap();
        assert_eq!(text, "last");

        // One byte at a time never extends the limit.
        let started = Instant::now();
        let mut socket = LocalSocket::connect(&path, soon(150)).unwrap();
        let (mut other, _) = listener.accept().unwrap();
        thread::spawn(move || {
            while other.write_all(b".").is_ok() {
                thread::sleep(Duration::from_millis(10));
            }
        });
        let error = socket.read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(20));

        drop(listener);
        // A sibling thread's child can hold it a moment longer.
        while std::os::unix::net::UnixStream::connect(&path).is_ok() {
            thread::sleep(Duration::from_millis(5));
        }
        let refused = LocalSocket::connect(&path, soon(1000)).err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::ConnectionRefused);
    }
}
