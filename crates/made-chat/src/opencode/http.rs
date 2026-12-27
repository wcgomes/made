//! A small HTTP client for one service on this computer.
//!
//! It connects to a loopback address only, uses no proxy, follows no redirect,
//! and holds at most a fixed number of bytes of any answer. Its errors carry a
//! status or a kind, never an address, a header or content.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use serde_json::Value;

const CONNECT: Duration = Duration::from_secs(2);
/// A request that takes longer has failed. Running a command may take long,
/// but nothing waits for that.
pub(super) const ANSWER: Duration = Duration::from_secs(30);
/// The service sends a sign of life every 15 seconds.
const SILENCE: Duration = Duration::from_secs(60);
const MAX_HEAD: u64 = 64 * 1024;
/// A page of messages holds their images too.
pub(super) const MAX_ANSWER: usize = 32 * 1024 * 1024;

/// The service's address and password.
#[derive(Clone)]
pub(super) struct Endpoint {
    address: SocketAddr,
    authorization: String,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Endpoint")
    }
}

impl Endpoint {
    /// `None` when `url` leads anywhere but to this computer.
    pub(super) fn new(url: &str, password: &str) -> Option<Self> {
        let url = url::Url::parse(url).ok()?;
        if url.scheme() != "http" {
            return None;
        }
        let ip = match url.host()? {
            url::Host::Ipv4(ip) => IpAddr::V4(ip),
            url::Host::Ipv6(ip) => IpAddr::V6(ip),
            url::Host::Domain("localhost") => IpAddr::V4(Ipv4Addr::LOCALHOST),
            url::Host::Domain(_) => return None,
        };
        let ip = match ip {
            // A service that listens on every address does so here too.
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        let engine = base64::engine::general_purpose::STANDARD;
        ip.is_loopback().then(|| Self {
            address: SocketAddr::new(ip, url.port_or_known_default().unwrap_or(80)),
            authorization: engine.encode(format!("opencode:{password}")),
        })
    }
}

#[derive(Debug)]
pub(super) enum HttpError {
    /// No answer, or not a complete one.
    Lost,
    /// More than [`MAX_ANSWER`].
    TooLarge,
    /// Anything but success, with what the service says about it.
    Status { status: u16, message: String },
}

impl HttpError {
    pub(super) fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl From<io::Error> for HttpError {
    fn from(_: io::Error) -> Self {
        Self::Lost
    }
}

/// The open sockets of a connection, so that closing it ends what waits.
#[derive(Clone, Default)]
pub(super) struct Sockets(Arc<Registry>);

#[derive(Default)]
struct Registry {
    closed: AtomicBool,
    next: AtomicU64,
    open: Mutex<Vec<(u64, TcpStream)>>,
}

impl Sockets {
    fn open(&self) -> MutexGuard<'_, Vec<(u64, TcpStream)>> {
        self.0
            .open
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn close(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
        for (_, socket) in self.open().drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    /// Ends what waits now; new connections are still made.
    pub(super) fn interrupt(&self) {
        for (_, socket) in self.open().iter() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::SeqCst)
    }

    fn connect(&self, address: SocketAddr) -> io::Result<Socket> {
        let stream = TcpStream::connect_timeout(&address, CONNECT)?;
        stream.set_nodelay(true)?;
        let number = self.0.next.fetch_add(1, Ordering::Relaxed);
        let mut open = self.open();
        // Looked at with the list held: a close after this finds the socket.
        if self.is_closed() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        open.push((number, stream.try_clone()?));
        drop(open);
        Ok(Socket {
            stream,
            number,
            sockets: self.clone(),
        })
    }
}

struct Socket {
    stream: TcpStream,
    number: u64,
    sockets: Sockets,
}

impl Read for Socket {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buffer)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.sockets
            .open()
            .retain(|(number, _)| *number != self.number);
    }
}

#[derive(Clone)]
pub(super) struct Client {
    pub(super) endpoint: Endpoint,
    pub(super) sockets: Sockets,
}

impl Client {
    pub(super) fn get(&self, path: &str) -> Result<Value, HttpError> {
        self.request("GET", path, None)
    }

    /// Sends a request and reads the answer as JSON; `Null` when it is empty.
    pub(super) fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, HttpError> {
        self.request_within(ANSWER, method, path, body)
    }

    pub(super) fn request_within(
        &self,
        silence: Duration,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, HttpError> {
        let (status, body) = self.begin(method, path, body, silence)?;
        let mut bytes = Vec::new();
        body.take(MAX_ANSWER as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_ANSWER {
            return Err(HttpError::TooLarge);
        }
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        if (200..300).contains(&status) {
            if value.is_null() && !bytes.is_empty() {
                return Err(HttpError::Lost);
            }
            Ok(value)
        } else {
            let message = value["message"].as_str().unwrap_or_default().to_owned();
            Err(HttpError::Status { status, message })
        }
    }

    /// Begins to receive the events of the service.
    pub(super) fn stream(&self, path: &str) -> Result<impl BufRead + Send, HttpError> {
        let (status, body) = self.begin("GET", path, None, SILENCE)?;
        if status != 200 {
            return Err(HttpError::Status {
                status,
                message: String::new(),
            });
        }
        Ok(BufReader::with_capacity(64 * 1024, body))
    }

    fn begin(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        silence: Duration,
    ) -> Result<(u16, Body), HttpError> {
        let mut socket = self.sockets.connect(self.endpoint.address)?;
        socket.stream.set_read_timeout(Some(silence))?;
        socket.stream.set_write_timeout(Some(ANSWER))?;
        let body = body.map(Value::to_string).unwrap_or_default();
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            self.endpoint.address,
            self.endpoint.authorization,
            body.len(),
        );
        socket.stream.write_all(head.as_bytes())?;
        socket.stream.write_all(body.as_bytes())?;
        read_head(BufReader::new(socket))
    }
}

fn read_head(mut input: BufReader<Socket>) -> Result<(u16, Body), HttpError> {
    let mut left = MAX_HEAD;
    let mut line = |input: &mut BufReader<Socket>| -> Result<String, HttpError> {
        let mut line = String::new();
        left -= input.take(left).read_line(&mut line)? as u64;
        if !line.ends_with('\n') {
            return Err(HttpError::Lost);
        }
        Ok(line.trim_end().to_owned())
    };
    let first = line(&mut input)?;
    let status: u16 = first
        .strip_prefix("HTTP/1.")
        .and_then(|rest| rest.split(' ').nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or(HttpError::Lost)?;
    let mut rest = Rest::UntilEnd;
    loop {
        let header = line(&mut input)?;
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').ok_or(HttpError::Lost)?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.eq_ignore_ascii_case("chunked") {
                return Err(HttpError::Lost);
            }
            rest = Rest::Chunk(0);
        } else if name.eq_ignore_ascii_case("content-length") && rest == Rest::UntilEnd {
            rest = Rest::Exactly(value.parse().map_err(|_| HttpError::Lost)?);
        }
    }
    if status == 204 || status == 304 {
        rest = Rest::Exactly(0);
    }
    Ok((
        status,
        Body {
            input,
            rest,
            began: false,
        },
    ))
}

#[derive(PartialEq, Eq)]
enum Rest {
    Exactly(u64),
    /// Bytes left of the current chunk.
    Chunk(u64),
    UntilEnd,
}

/// The body of an answer. One that ends early is an error, not an end.
struct Body {
    input: BufReader<Socket>,
    rest: Rest,
    /// A chunk was read, whose line end comes before the next one.
    began: bool,
}

impl Body {
    fn next_chunk(&mut self) -> io::Result<u64> {
        let mut line = String::new();
        if self.began {
            (&mut self.input).take(2).read_line(&mut line)?;
            line.clear();
        }
        self.began = true;
        (&mut self.input).take(1024).read_line(&mut line)?;
        let size = line.trim_end().split(';').next().unwrap_or_default();
        u64::from_str_radix(size.trim(), 16).map_err(|_| io::ErrorKind::UnexpectedEof.into())
    }
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.rest == Rest::Chunk(0) {
            self.rest = match self.next_chunk()? {
                0 => Rest::Exactly(0),
                size => Rest::Chunk(size),
            };
        }
        let left = match &mut self.rest {
            Rest::UntilEnd => return self.input.read(buffer),
            Rest::Exactly(0) => return Ok(0),
            Rest::Exactly(left) | Rest::Chunk(left) => left,
        };
        let wanted = buffer
            .len()
            .min(usize::try_from(*left).unwrap_or(usize::MAX));
        let read = self.input.read(&mut buffer[..wanted])?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        *left -= read as u64;
        Ok(read)
    }
}

/// Escapes one value for the query or path of an address.
pub(super) fn escape(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computer_is_an_endpoint() {
        for url in [
            "http://127.0.0.1:4096",
            "http://127.0.0.1:4096/",
            "http://[::1]:4096",
            "http://localhost:4096",
            "http://0.0.0.0:4096",
        ] {
            let endpoint = Endpoint::new(url, "x").expect(url);
            assert!(endpoint.address.ip().is_loopback(), "{url}");
            assert_eq!(endpoint.address.port(), 4096);
        }
        for url in [
            "https://127.0.0.1:4096",
            "http://192.168.1.4:4096",
            "http://127.0.0.1.example.com:4096",
            "http://example.com",
            "http://127.0.0.1@example.com/",
            "file:///tmp/x",
            "",
        ] {
            assert!(Endpoint::new(url, "x").is_none(), "{url}");
        }
    }
}
