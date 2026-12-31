//! Codex's shared local server: WebSocket over a socket in Codex's folder.
//! Without a server nothing listens there.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use made_platform::{LocalSocket, LocalStream};
use serde_json::{json, Value};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{client::client_with_config, Error, HandshakeError, Message, WebSocket};

/// Most read from the server for one question.
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

/// Why the server gave no usable answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    TimedOut,
    UnrecognizedFormat,
    Unreadable,
}

/// The server's socket, by Codex's own folder (`CODEX_HOME`).
pub fn socket(home: &Path) -> PathBuf {
    home.join("app-server-control")
        .join("app-server-control.sock")
}

/// Runs the command with which Codex starts its server, which outlives it.
/// Whether it said that the server runs.
pub(super) fn begin(mut command: Command, limit: Duration) -> bool {
    let started = {
        let Some(_starting) = made_platform::spawning() else {
            return false;
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        made_platform::own_process_group(&mut command).spawn()
    };
    let Ok(mut child) = started else {
        return false;
    };
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                made_platform::kill_child_and_group(&mut child);
                return false;
            }
        }
    }
}

/// A connection to the server that asks one question after the other.
pub struct Server {
    socket: WebSocket<LocalSocket>,
    /// The identifier of the last request.
    request: u64,
    /// Bytes read so far.
    taken: usize,
}

impl Server {
    /// `None` when no server listens at `path`, or it refuses. No message
    /// over `largest` bytes is read, and nothing waits beyond `deadline`.
    ///
    /// # Errors
    ///
    /// Fails when something listens there that does not answer as the server.
    pub fn connect(
        path: &Path,
        deadline: Instant,
        largest: usize,
    ) -> Result<Option<Self>, Failure> {
        let stream = match LocalSocket::connect(path, deadline) {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::Unsupported
                ) =>
            {
                return Ok(None)
            }
            Err(error) => return Err(failure(&Error::Io(error))),
        };
        match client_with_config("ws://localhost/", stream, Some(config(largest))) {
            Ok((socket, _)) => Ok(Some(Self {
                socket,
                request: 0,
                taken: 0,
            })),
            Err(HandshakeError::Failure(Error::Http(_))) => Ok(None),
            Err(HandshakeError::Failure(error)) => Err(failure(&error)),
            Err(HandshakeError::Interrupted(_)) => Err(Failure::TimedOut),
        }
    }

    /// # Errors
    ///
    /// Fails when the connection ended.
    pub fn send(&mut self, message: &Value) -> Result<(), Failure> {
        self.socket
            .send(Message::text(message.to_string()))
            .map_err(|error| failure(&error))
    }

    /// The result of a request; `None` when the server refuses it as one it
    /// does not take. Any other error says nothing about what runs.
    ///
    /// # Errors
    ///
    /// Fails when there is no usable answer in time.
    pub fn ask(&mut self, method: &str, params: Value) -> Result<Option<Value>, Failure> {
        let mut answer = self.answer(method, params)?;
        if let Some(result) = answer.get_mut("result") {
            return Ok(Some(result.take()));
        }
        match answer.pointer("/error/code").and_then(Value::as_i64) {
            // Invalid request, unknown method, invalid parameters.
            Some(-32602..=-32600) => Ok(None),
            _ => Err(Failure::Unreadable),
        }
    }

    /// The result of a request for more about threads known to be loaded;
    /// `None` when the server gives none, for whatever reason.
    ///
    /// # Errors
    ///
    /// Fails when there is no usable answer in time.
    pub fn ask_more(&mut self, method: &str, params: Value) -> Result<Option<Value>, Failure> {
        let mut answer = self.answer(method, params)?;
        Ok(answer.get_mut("result").map(Value::take))
    }

    /// The answer to a request. What else the server sends meanwhile is
    /// dropped.
    fn answer(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.request += 1;
        self.send(&json!({"id": self.request, "method": method, "params": params}))?;
        loop {
            let message = self.socket.read().map_err(|error| failure(&error))?;
            self.taken += message.len();
            if self.taken > MAX_TOTAL_BYTES {
                return Err(Failure::Unreadable);
            }
            let Message::Text(text) = message else {
                continue;
            };
            let message: Value =
                serde_json::from_str(&text).map_err(|_| Failure::UnrecognizedFormat)?;
            // The server numbers its own requests, which have a method.
            if message.get("id") == Some(&json!(self.request)) && message.get("method").is_none() {
                return Ok(message);
            }
        }
    }

    /// The connection for messages both ways and without a deadline. Only for
    /// right after an answer: what was read beyond it is lost.
    pub(super) fn into_stream(self) -> io::Result<LocalStream> {
        self.socket.into_inner().into_stream()
    }
}

pub(super) fn config(largest: usize) -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(largest))
        .max_frame_size(Some(largest))
}

fn failure(error: &Error) -> Failure {
    match error {
        Error::Io(error) if error.kind() == io::ErrorKind::TimedOut => Failure::TimedOut,
        Error::Protocol(_) | Error::Utf8(_) => Failure::UnrecognizedFormat,
        _ => Failure::Unreadable,
    }
}
