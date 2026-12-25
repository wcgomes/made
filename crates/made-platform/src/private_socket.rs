//! A private endpoint of this user: a stream socket in an owner-only directory
//! on Unix, a same-user-only named pipe on Windows. Messages are length-prefixed
//! frames with a bound that the reader chooses. Both ends check that the other
//! one is the same user.
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

/// How long an endpoint that cannot accept waits before it tries again.
const ACCEPT_RETRY: Duration = Duration::from_secs(1);

/// The listening end. Dropping it removes the endpoint and ends its thread;
/// connections that were already handed over stay open.
pub(crate) struct PrivateSocket {
    path: PathBuf,
    /// Set once [`PrivateSocket::serve`] started a thread.
    stop: Option<Arc<AtomicBool>>,
    #[cfg(unix)]
    directory: PathBuf,
    #[cfg(unix)]
    listener: std::os::unix::net::UnixListener,
    /// The first pipe instance, until the serving thread takes it.
    #[cfg(windows)]
    first: Option<std::os::windows::io::OwnedHandle>,
}

impl PrivateSocket {
    /// Bind one endpoint under `parent`, or in its own owner-only directory
    /// under the OS temp root when that path exceeds the AF_UNIX address
    /// limit. `kind` is a short name for its files.
    #[cfg(unix)]
    pub fn bind(parent: &Path, kind: &str) -> io::Result<Self> {
        use crate::shell_integration::{
            publish_private_socket, sink_directory_name, temp_root_sink_directory,
            AF_UNIX_ENDPOINT_CHARS,
        };
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::AtomicU64;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let file = format!("{kind}.sock");
        let mut directory = None;
        let mut last = None;
        for _ in 0..16 {
            let name = format!(
                "{kind}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let own = parent.join(name);
            let attempt = if own.join(&file).as_os_str().len() <= AF_UNIX_ENDPOINT_CHARS {
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&own)
                    .map(|()| own)
            } else {
                temp_root_sink_directory(&sink_directory_name(&NEXT))
            };
            match attempt {
                Ok(created) => {
                    directory = Some(created);
                    break;
                }
                Err(error) => last = Some(error),
            }
        }
        let Some(directory) = directory else {
            return Err(last.unwrap_or_else(|| io::Error::other("no private socket directory")));
        };
        let path = directory.join(file);
        let listener = match std::os::unix::net::UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(error) => {
                let _ = std::fs::remove_dir(&directory);
                return Err(error);
            }
        };
        let published = publish_private_socket(listener.as_raw_fd(), &path)
            .and_then(|()| listener.set_nonblocking(true));
        if let Err(error) = published {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_dir(&directory);
            return Err(error);
        }
        Ok(Self {
            path,
            stop: None,
            directory,
            listener,
        })
    }

    #[cfg(windows)]
    pub fn bind(_parent: &Path, kind: &str) -> io::Result<Self> {
        use std::sync::atomic::AtomicU64;
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("no system randomness"))?;
        let name = format!(
            r"\\.\pipe\made-{kind}-{}-{}-{:016x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            u64::from_be_bytes(nonce)
        );
        let first = crate::ssh_askpass::windows_pipe::create_instance(&name, true)?;
        Ok(Self {
            path: PathBuf::from(name),
            stop: None,
            first: Some(first),
        })
    }

    /// The address a client connects to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Hand each connection of this user to `handle`, on a thread of its own.
    /// While `most` of them run, further clients are turned away. Call it once.
    pub fn serve(
        &mut self,
        name: &str,
        most: usize,
        handle: impl Fn(Connection) + Send + Sync + 'static,
    ) -> io::Result<()> {
        let mut accept = self.acceptor()?;
        let stop = Arc::new(AtomicBool::new(false));
        let ending = Arc::clone(&stop);
        let handle = Arc::new(handle);
        let running = Arc::new(AtomicUsize::new(0));
        let client = format!("{name}-client");
        thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || loop {
                let accepted = accept();
                if ending.load(Ordering::Acquire) {
                    break;
                }
                let connection = match accepted {
                    Ok(connection) => connection,
                    Err(_) => {
                        thread::sleep(ACCEPT_RETRY);
                        if ending.load(Ordering::Acquire) {
                            break;
                        }
                        continue;
                    }
                };
                if running.load(Ordering::Acquire) >= most || !connection.same_user() {
                    continue;
                }
                running.fetch_add(1, Ordering::AcqRel);
                let slot = Slot(Arc::clone(&running));
                let handle = Arc::clone(&handle);
                // Without a thread the connection closes, which refuses it.
                let _ = thread::Builder::new().name(client.clone()).spawn(move || {
                    let _slot = slot;
                    handle(connection);
                });
            })?;
        self.stop = Some(stop);
        Ok(())
    }

    /// Waits for the next client, whoever it is.
    #[cfg(unix)]
    fn acceptor(&mut self) -> io::Result<impl FnMut() -> io::Result<Connection>> {
        let listener = self.listener.try_clone()?;
        // The clone shares the listener: from now on only the thread accepts.
        listener.set_nonblocking(false)?;
        Ok(move || loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    return Ok(Connection::new(stream));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        })
    }

    /// Waits for the next client, whoever it is. The next instance exists
    /// before the connected one is handed over, so the name stays ours.
    #[cfg(windows)]
    fn acceptor(&mut self) -> io::Result<impl FnMut() -> io::Result<Connection>> {
        use crate::ssh_askpass::windows_pipe;
        let mut waiting = self.first.take().ok_or(io::ErrorKind::AlreadyExists)?;
        let name = self.path.to_string_lossy().into_owned();
        Ok(move || {
            windows_pipe::wait_for_client(&waiting)?;
            match windows_pipe::create_instance(&name, false) {
                Ok(next) => Ok(Connection::new(std::mem::replace(&mut waiting, next))),
                Err(error) => {
                    windows_pipe::disconnect(&waiting);
                    Err(error)
                }
            }
        })
    }

    /// The next client without waiting, `WouldBlock` when there is none and
    /// `None` for one of another user. Only for an endpoint without a thread.
    #[cfg(unix)]
    pub fn try_accept(&self) -> io::Result<Option<Connection>> {
        let (stream, _) = self.listener.accept()?;
        let connection = Connection::new(stream);
        let usable = connection.same_user() && connection.stream.set_nonblocking(true).is_ok();
        Ok(usable.then_some(connection))
    }
}

/// One running handler.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Drop for PrivateSocket {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            // Wake the accepting thread so it sees the stop, while the
            // endpoint still exists.
            stop.store(true, Ordering::Release);
            #[cfg(unix)]
            let _ = std::os::unix::net::UnixStream::connect(&self.path);
            #[cfg(windows)]
            if let Ok(handle) = crate::ssh_askpass::windows_pipe::connect(&self.path) {
                crate::ssh_askpass::windows_pipe::close(handle);
            }
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.path);
            let _ = std::fs::remove_dir(&self.directory);
        }
    }
}

/// One end of a connection.
pub(crate) struct Connection {
    #[cfg(unix)]
    stream: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    stream: std::os::windows::io::OwnedHandle,
    received: Vec<u8>,
}

impl Connection {
    #[cfg(unix)]
    fn new(stream: std::os::unix::net::UnixStream) -> Self {
        Self {
            stream,
            received: Vec::new(),
        }
    }

    #[cfg(windows)]
    fn new(stream: std::os::windows::io::OwnedHandle) -> Self {
        Self {
            stream,
            received: Vec::new(),
        }
    }

    #[cfg(unix)]
    fn same_user(&self) -> bool {
        use std::os::fd::AsRawFd;
        crate::ssh_askpass::same_user_peer(self.stream.as_raw_fd()).is_ok()
    }

    #[cfg(windows)]
    fn same_user(&self) -> bool {
        crate::ssh_askpass::windows_pipe::same_user(self.handle())
    }

    #[cfg(windows)]
    fn handle(&self) -> windows_sys::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        self.stream.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE
    }

    /// The other end's frame once it is complete, `None` while more is to
    /// come, and an error when it is malformed, over `cap` or cut off. For a
    /// connection that [`PrivateSocket::try_accept`] returned.
    #[cfg(unix)]
    pub fn read_ready(&mut self, cap: usize) -> io::Result<Option<Vec<u8>>> {
        loop {
            match self.read_step(cap) {
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                read => return read,
            }
        }
    }

    /// The other end's frame, or `TimedOut` when it is not whole at `deadline`.
    pub fn read_frame(&mut self, cap: usize, deadline: Instant) -> io::Result<Vec<u8>> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.wait_to_read(left)?;
            match self.read_step(cap) {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// One read, and the frame if that completed it.
    fn read_step(&mut self, cap: usize) -> io::Result<Option<Vec<u8>>> {
        let mut chunk = [0u8; 1024];
        let read = match self.read_some(&mut chunk) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(None),
            Err(error) => return Err(error),
        };
        self.received.extend_from_slice(&chunk[..read]);
        let Some(size) = self.received.first_chunk::<4>() else {
            return Ok(None);
        };
        let end = (u32::from_be_bytes(*size) as usize).saturating_add(4);
        if end > cap + 4 || self.received.len() > end {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((self.received.len() == end).then(|| self.received.split_off(4)))
    }

    /// Makes the next read wait up to `left`.
    #[cfg(unix)]
    fn wait_to_read(&self, left: Duration) -> io::Result<()> {
        // macOS refuses the change once the other end is gone. What it sent
        // can still be read, and nothing waits any more.
        match self.stream.set_read_timeout(Some(left)) {
            Err(error) if error.kind() != io::ErrorKind::InvalidInput => Err(error),
            _ => Ok(()),
        }
    }

    /// A pipe read has no timeout, so its data is looked for instead.
    #[cfg(windows)]
    fn wait_to_read(&self, left: Duration) -> io::Result<()> {
        if crate::ssh_askpass::windows_pipe::available(self.handle())? == 0 {
            thread::sleep(left.min(Duration::from_millis(5)));
        }
        Ok(())
    }

    #[cfg(unix)]
    fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut self.stream, buffer)
    }

    #[cfg(windows)]
    fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use crate::ssh_askpass::windows_pipe;
        let ready = windows_pipe::available(self.handle())?.min(buffer.len());
        if ready == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        windows_pipe::read(self.handle(), &mut buffer[..ready])
    }

    /// Send one frame.
    #[cfg(unix)]
    pub fn write_frame(&mut self, bytes: &[u8]) -> io::Result<()> {
        let length = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut frame = Vec::with_capacity(4 + bytes.len());
        frame.extend_from_slice(&length.to_be_bytes());
        frame.extend_from_slice(bytes);
        io::Write::write_all(&mut self.stream, &frame)
    }

    /// Send one frame and wait until the other end has read it.
    #[cfg(windows)]
    pub fn write_frame(&mut self, bytes: &[u8]) -> io::Result<()> {
        crate::ssh_askpass::windows_pipe::write_blob(self.handle(), bytes)
    }

    /// Limits how long a write may wait for the other end to read.
    #[cfg(unix)]
    pub fn limit_writes(&self, limit: Duration) {
        // It fails only when the other end is gone, and then nothing waits.
        let _ = self.stream.set_write_timeout(Some(limit));
    }

    /// Whether the other end closed the connection or its process ended.
    #[cfg(unix)]
    pub fn peer_left(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut byte = 0u8;
        // SAFETY: the descriptor is open and `byte` is writable for the one
        // byte asked for. The call neither waits nor takes the byte.
        let read = unsafe {
            libc::recv(
                self.stream.as_raw_fd(),
                (&raw mut byte).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        match read {
            0 => true,
            1.. => false,
            _ => !matches!(
                io::Error::last_os_error().kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ),
        }
    }

    /// Whether the other end closed the connection or its process ended.
    #[cfg(windows)]
    pub fn peer_left(&self) -> bool {
        crate::ssh_askpass::windows_pipe::available(self.handle()).is_err()
    }
}

/// Connect to the endpoint at `path`, which must belong to this user.
#[cfg(unix)]
fn connect(path: &Path, _deadline: Instant) -> io::Result<Connection> {
    let connection = Connection::new(std::os::unix::net::UnixStream::connect(path)?);
    own(connection)
}

/// Connect to the endpoint at `path`, which must belong to this user. A server
/// between two instances is busy for a moment.
#[cfg(windows)]
fn connect(path: &Path, deadline: Instant) -> io::Result<Connection> {
    use crate::ssh_askpass::windows_pipe;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
    let handle = loop {
        match windows_pipe::connect(path) {
            Err(error)
                if error.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            connected => break connected?,
        }
    };
    // SAFETY: `connect` returned a live handle that nothing else owns.
    let stream = unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) };
    if windows_pipe::same_user_server(handle) {
        Ok(Connection::new(stream))
    } else {
        Err(foreign())
    }
}

#[cfg(unix)]
fn own(connection: Connection) -> io::Result<Connection> {
    if connection.same_user() {
        Ok(connection)
    } else {
        Err(foreign())
    }
}

/// An endpoint of somebody else at our address: ours is gone.
fn foreign() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionRefused,
        "another user's process answers at the private address",
    )
}

/// Whether something of this user listens at `path`.
pub(crate) fn reach(path: &Path, timeout: Duration) -> io::Result<()> {
    let path = path.to_path_buf();
    within(timeout, move |deadline| connect(&path, deadline).map(drop))
}

/// Send `body` to the endpoint at `path` and return its answer of at most
/// `cap` bytes, or `TimedOut` when it is not there after `timeout`.
pub(crate) fn exchange(
    path: &Path,
    body: Vec<u8>,
    cap: usize,
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    let path = path.to_path_buf();
    within(timeout, move |deadline| {
        let mut connection = connect(&path, deadline)?;
        #[cfg(unix)]
        connection.limit_writes(deadline.saturating_duration_since(Instant::now()));
        connection.write_frame(&body)?;
        // Nobody else needs this thread, so on Windows it waits in the read.
        #[cfg(windows)]
        return crate::ssh_askpass::windows_pipe::read_blob(connection.handle(), cap);
        #[cfg(unix)]
        connection.read_frame(cap, deadline)
    })
}

/// Run `work` on a thread of its own, because not every step of it can have a
/// time limit. A thread that is still busy then ends with its connection or
/// with the process.
fn within<T: Send + 'static>(
    timeout: Duration,
    work: impl FnOnce(Instant) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let deadline = Instant::now() + timeout;
    let (done, result) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let _ = done.send(work(deadline));
    })?;
    result
        .recv_timeout(timeout)
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_frame_sent_drop_by_drop_does_not_extend_its_deadline() {
        let (mut slow, stream) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            let mut bytes = 200u32.to_be_bytes().to_vec();
            bytes.resize(204, b'.');
            for byte in bytes {
                if slow.write_all(&[byte]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        let started = Instant::now();
        let read = Connection::new(stream).read_frame(1000, started + Duration::from_millis(150));
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_client_that_left_is_noticed_and_one_that_waits_is_not() {
        let (client, stream) = UnixStream::pair().unwrap();
        let connection = Connection::new(stream);
        assert!(!connection.peer_left());
        drop(client);
        assert!(connection.peer_left());
    }
}
