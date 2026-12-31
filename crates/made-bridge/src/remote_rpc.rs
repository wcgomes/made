//! Authenticated raw loopback relay for companion frontends. This module knows
//! no remote domain DTOs and cannot introduce a bridge -> remote dependency.
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub const MAX_FRAME: usize = 256 * 1024;
pub const AUTH_DEADLINE: Duration = Duration::from_secs(5);
/// Begins the question whether the listener is the one of a session: these
/// bytes and 32 random ones. Nothing in it is secret, and as a first message
/// it would name epoch zero, which no listener takes.
const CHALLENGE: [u8; 16] = *b"made-rpc-proof-1";
const HELLO: usize = 56;

/// What only who knows `capability` can answer on `port`. A port is part of it,
/// so that nobody passes on the answer of another listener.
fn proof(capability: &[u8; 32], nonce: &[u8], port: u16) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    // Every part has a fixed length.
    Sha256::new()
        .chain_update(CHALLENGE)
        .chain_update(capability)
        .chain_update(nonce)
        .chain_update(port.to_be_bytes())
        .finalize()
        .into()
}

/// Connect to the listener of a session that knows `capability`, within
/// `limit`. It has to show that before it is told anything: the address of one
/// that is gone may be another program's by now, which gives
/// `PermissionDenied`.
pub fn connect_proven(
    addr: SocketAddr,
    capability: &[u8; 32],
    limit: Duration,
) -> io::Result<TcpStream> {
    if !addr.ip().is_loopback() {
        return Err(invalid());
    }
    let deadline = Instant::now() + limit;
    let mut stream = TcpStream::connect_timeout(&addr, limit)?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(limit))?;
    let mut question = [0; HELLO];
    question[..16].copy_from_slice(&CHALLENGE);
    getrandom::fill(&mut question[16..48]).map_err(|_| io::Error::other("no randomness"))?;
    stream.write_all(&question)?;
    let mut answer = [0; 32];
    let expected = proof(capability, &question[16..48], addr.port());
    // One that is too busy closes the connection without a word.
    read_deadline(&mut stream, &mut answer, deadline)?;
    if answer != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another program listens there",
        ));
    }
    Ok(stream)
}

/// One listener per live tab. Authentication happens before disclosing any byte.
pub struct RpcListener {
    listener: TcpListener,
    capability: [u8; 32],
    authority: [u8; 16],
    /// Set by [`RpcListener::set_wake`]: a thread accepts.
    acceptor: Option<Acceptor>,
}
/// What a listener with a wake callback accepted, in order, and how its
/// thread is stopped.
struct Acceptor {
    accepted: Mutex<mpsc::Receiver<io::Result<(TcpStream, SocketAddr)>>>,
    stop: Arc<AtomicBool>,
}
/// Connections an accepting thread holds before the owner takes them.
const ACCEPTED_QUEUE: usize = 8;
impl RpcListener {
    pub fn bind(capability: [u8; 32], authority: [u8; 16]) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            capability,
            authority,
            acceptor: None,
        })
    }
    /// Accept on a thread of the listener's own, which calls `wake` right
    /// after each connection (or failure) is queued for [`Self::accept`], so
    /// the owner can sleep until a client connects instead of polling. A
    /// failure other than an interrupted or aborted accept is queued last and
    /// ends the thread. Without it the listener starts no thread and `accept`
    /// does not block. A second call does nothing.
    pub fn set_wake(&mut self, wake: crate::Wake) -> io::Result<()> {
        if self.acceptor.is_some() {
            return Ok(());
        }
        let listener = self.listener.try_clone()?;
        // The clone shares the socket: from now on only the thread accepts.
        listener.set_nonblocking(false)?;
        let (sender, accepted) = mpsc::sync_channel(ACCEPTED_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        thread::Builder::new()
            .name("made-rpc-accept".to_owned())
            .spawn(move || loop {
                let result = listener.accept();
                if thread_stop.load(Ordering::Acquire) {
                    break;
                }
                let end = match &result {
                    Ok(_) => false,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                        ) =>
                    {
                        continue
                    }
                    Err(_) => true,
                };
                if sender.send(result).is_err() {
                    break;
                }
                wake();
                if end {
                    break;
                }
            })?;
        self.acceptor = Some(Acceptor {
            accepted: Mutex::new(accepted),
            stop,
        });
        Ok(())
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
    /// The caller schedules authentication on bounded workers (at most eight).
    pub fn accept(&self) -> io::Result<Option<TcpStream>> {
        let accepted = match &self.acceptor {
            Some(acceptor) => match acceptor
                .accepted
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .try_recv()
            {
                Ok(accepted) => accepted,
                Err(_) => return Ok(None),
            },
            None => self.listener.accept(),
        };
        match accepted {
            Ok((stream, peer)) if peer.ip().is_loopback() => Ok(Some(stream)),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "non-loopback peer",
            )),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn authenticate(&self, mut stream: TcpStream) -> io::Result<RpcConnection> {
        let deadline = Instant::now() + AUTH_DEADLINE;
        let mut hello = [0; HELLO];
        read_deadline(&mut stream, &mut hello, deadline)?;
        if hello[..16] == CHALLENGE && hello[48..] == [0; 8] {
            let port = self.listener.local_addr()?.port();
            stream.write_all(&proof(&self.capability, &hello[16..48], port))?;
            read_deadline(&mut stream, &mut hello, deadline)?;
        }
        let diff = hello[..32]
            .iter()
            .zip(self.capability)
            .fold(0u8, |d, (a, b)| d | (a ^ b));
        // Same constant-time fold as the capability. Slice `!=` would return at
        // the first mismatch and leak the authority prefix.
        let authority_diff = hello[32..48]
            .iter()
            .zip(self.authority)
            .fold(0u8, |d, (a, b)| d | (a ^ b));
        let epoch = u64::from_be_bytes(hello[48..].try_into().map_err(|_| invalid())?);
        if diff != 0 || authority_diff != 0 || epoch == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "authentication rejected",
            ));
        }
        stream.set_read_timeout(Some(Duration::from_millis(50)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        // Frames are small and latency-sensitive; Nagle plus delayed ACK adds
        // ~40 ms per relay hop on loopback.
        stream.set_nodelay(true)?;
        Ok(RpcConnection { stream, epoch })
    }
}
impl Drop for RpcListener {
    fn drop(&mut self) {
        if let Some(acceptor) = &self.acceptor {
            // Wake the thread out of its accept so it sees the stop.
            acceptor.stop.store(true, Ordering::Release);
            if let Ok(addr) = self.listener.local_addr() {
                let _ = TcpStream::connect_timeout(&addr, Duration::from_secs(1));
            }
        }
    }
}
pub struct RpcConnection {
    stream: TcpStream,
    epoch: u64,
}
impl RpcConnection {
    pub fn connect(
        addr: SocketAddr,
        capability: &[u8; 32],
        authority: &[u8; 16],
        epoch: u64,
    ) -> io::Result<Self> {
        if !addr.ip().is_loopback() {
            return Err(invalid());
        }
        let stream = TcpStream::connect_timeout(&addr, AUTH_DEADLINE)?;
        Self::greet(stream, capability, authority, epoch)
    }
    /// Tell the listener at the other end of `stream` who connects.
    pub fn greet(
        mut stream: TcpStream,
        capability: &[u8; 32],
        authority: &[u8; 16],
        epoch: u64,
    ) -> io::Result<Self> {
        if epoch == 0 {
            return Err(invalid());
        }
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(AUTH_DEADLINE))?;
        stream.write_all(capability)?;
        stream.write_all(authority)?;
        stream.write_all(&epoch.to_be_bytes())?;
        stream.set_read_timeout(Some(Duration::from_millis(50)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        Ok(Self { stream, epoch })
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn stream(&self) -> &TcpStream {
        &self.stream
    }
    pub fn into_stream(self) -> TcpStream {
        self.stream
    }
    /// A partial frame timeout is terminal: never resume at an uncertain boundary.
    pub fn read_frame(&mut self) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut length = [0; 4];
        read_deadline(&mut self.stream, &mut length, deadline)?;
        let n = u32::from_be_bytes(length) as usize;
        if n == 0 || n > MAX_FRAME {
            return Err(invalid());
        }
        let mut frame = vec![0; n];
        read_deadline(&mut self.stream, &mut frame, deadline)?;
        Ok(frame)
    }
    pub fn write_frame(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() || bytes.len() > MAX_FRAME {
            return Err(invalid());
        }
        self.stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
        self.stream.write_all(bytes)
    }
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid relay frame")
}
fn read_deadline(
    stream: &mut TcpStream,
    mut bytes: &mut [u8],
    deadline: Instant,
) -> io::Result<()> {
    while !bytes.is_empty() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "relay deadline"))?;
        stream.set_read_timeout(Some(remaining.min(Duration::from_millis(100))))?;
        match stream.read(bytes) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "relay closed")),
            Ok(n) => bytes = &mut bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
