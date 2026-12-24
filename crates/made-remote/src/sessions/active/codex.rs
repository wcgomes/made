//! Codex: the threads its local server has loaded, asked over the server's
//! own socket. No server is started: without one nothing listens there.
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use made_platform::LocalSocket;
use serde_json::{json, Value};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{client::client_with_config, Error, HandshakeError, Message, WebSocket};

use super::super::sqlite::first_text;
use super::super::{valid_session_id, ReadContext, SourceFailure};
use super::{text_of, time_of, ActiveStatus, FoundActive, Wanted, MAX_ACTIVE};

/// Largest message read. A thread's preview can be a long first prompt.
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
/// Most read from the server for one question.
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

pub(super) fn read(
    wanted: Wanted,
    context: &ReadContext,
) -> Result<Vec<FoundActive>, SourceFailure> {
    let Some(mut server) = connect(context)? else {
        return Ok(Vec::new());
    };
    let Some(loaded) = server.ask("thread/loaded/list", json!({}))? else {
        return Ok(Vec::new());
    };
    let ids: HashSet<&str> = data(&loaded)?
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| valid_session_id(id))
        .collect();
    if ids.is_empty() || wanted == Wanted::Ids {
        return Ok(ids.into_iter().map(untold).collect());
    }

    let recent = server.ask_more("thread/list", json!({"limit": MAX_ACTIVE}))?;
    let recent = recent.as_ref().map(data).transpose()?.unwrap_or_default();
    let mut threads: HashMap<_, _> = recent
        .iter()
        .filter_map(|thread| Some((thread.get("id")?.as_str()?, thread)))
        .collect();
    let mut found = Vec::new();
    for id in ids {
        if let Some(thread) = threads.remove(id) {
            found.extend(described(id, thread));
            continue;
        }
        // The list has the latest threads of the user's own sources only.
        let answer = server.ask_more("thread/read", json!({"threadId": id}))?;
        match answer.as_ref().and_then(|answer| answer.get("thread")) {
            Some(thread) => found.extend(described(id, thread)),
            None => found.push(untold(id)),
        }
    }
    Ok(found)
}

pub(super) fn read_status(id: &str, context: &ReadContext) -> Option<ActiveStatus> {
    let mut server = connect(context).ok()??;
    let answer = server
        .ask_more(
            "thread/read",
            json!({"threadId": id, "includeTurns": false}),
        )
        .ok()??;
    let thread = answer.get("thread")?;
    if !super::same_id(thread.get("id")?.as_str()?, id) {
        return None;
    }
    described(id, thread).map(|session| session.status)
}

fn connect(context: &ReadContext) -> Result<Option<Server>, SourceFailure> {
    let socket = context
        .data_directory("CODEX_HOME", ".codex")
        .join("app-server-control")
        .join("app-server-control.sock");
    let Some(mut server) = Server::connect(&socket, context)? else {
        return Ok(None);
    };
    let client = json!({"clientInfo": {"name": "made", "version": env!("CARGO_PKG_VERSION")}});
    if server.ask("initialize", client)?.is_none() {
        return Ok(None);
    }
    server.send(&json!({"method": "initialized"}))?;
    Ok(Some(server))
}

/// The `data` list of an answer.
fn data(answer: &Value) -> Result<&[Value], SourceFailure> {
    let data = answer.get("data").and_then(Value::as_array);
    Ok(data.ok_or(SourceFailure::UnrecognizedFormat)?)
}

/// A loaded thread the server says nothing more about.
fn untold(id: &str) -> FoundActive {
    FoundActive::in_service(id.to_owned(), ActiveStatus::Open)
}

/// A loaded thread as the server describes it; `None` when it was unloaded
/// meanwhile.
fn described(id: &str, thread: &Value) -> Option<FoundActive> {
    let state = thread.get("status");
    let field = |name| state.and_then(|state| state.get(name));
    let status = match field("type").and_then(Value::as_str) {
        Some("notLoaded") => return None,
        Some("systemError") => ActiveStatus::Attention,
        Some("idle") => ActiveStatus::Idle,
        Some("active") => {
            let flags = field("activeFlags").and_then(Value::as_array);
            let waits = flags.is_some_and(|flags| {
                flags.iter().any(|flag| {
                    matches!(
                        flag.as_str(),
                        Some("waitingOnApproval" | "waitingOnUserInput")
                    )
                })
            });
            if waits {
                ActiveStatus::Attention
            } else {
                ActiveStatus::Running
            }
        }
        _ => ActiveStatus::Open,
    };
    Some(FoundActive {
        child: thread.get("source").is_some_and(is_subagent),
        title: first_text([text_of(thread, "name")]),
        label: text_of(thread, "preview"),
        directory: text_of(thread, "cwd"),
        since_ms: time_of(thread, "updatedAt").or_else(|| time_of(thread, "createdAt")),
        ..FoundActive::in_service(id.to_owned(), status)
    })
}

/// Whether a thread's source, a word or an object with one key, is a subagent.
fn is_subagent(source: &Value) -> bool {
    let key = || source.as_object()?.keys().next().map(String::as_str);
    source
        .as_str()
        .or_else(key)
        .is_some_and(|name| name.to_ascii_lowercase().starts_with("subagent"))
}

/// A connection to the server.
struct Server {
    socket: WebSocket<LocalSocket>,
    /// The identifier of the last request.
    request: u64,
    /// Bytes read so far.
    taken: usize,
}

impl Server {
    /// `None` when no server listens at `path`, or it refuses.
    fn connect(path: &Path, context: &ReadContext) -> Result<Option<Self>, SourceFailure> {
        let stream = match LocalSocket::connect(path, context.deadline) {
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
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_MESSAGE_BYTES));
        match client_with_config("ws://localhost/", stream, Some(config)) {
            Ok((socket, _)) => Ok(Some(Self {
                socket,
                request: 0,
                taken: 0,
            })),
            Err(HandshakeError::Failure(Error::Http(_))) => Ok(None),
            Err(HandshakeError::Failure(error)) => Err(failure(&error)),
            Err(HandshakeError::Interrupted(_)) => Err(SourceFailure::TimedOut),
        }
    }

    fn send(&mut self, message: &Value) -> Result<(), SourceFailure> {
        self.socket
            .send(Message::text(message.to_string()))
            .map_err(|error| failure(&error))
    }

    /// The result of a request; `None` when the server refuses it as one it
    /// does not take. Any other error says nothing about what runs.
    fn ask(&mut self, method: &str, params: Value) -> Result<Option<Value>, SourceFailure> {
        let mut answer = self.answer(method, params)?;
        if let Some(result) = answer.get_mut("result") {
            return Ok(Some(result.take()));
        }
        match answer.pointer("/error/code").and_then(Value::as_i64) {
            // Invalid request, unknown method, invalid parameters.
            Some(-32602..=-32600) => Ok(None),
            _ => Err(SourceFailure::Unreadable),
        }
    }

    /// The result of a request for more about threads known to be loaded;
    /// `None` when the server gives none, for whatever reason.
    fn ask_more(&mut self, method: &str, params: Value) -> Result<Option<Value>, SourceFailure> {
        let mut answer = self.answer(method, params)?;
        Ok(answer.get_mut("result").map(Value::take))
    }

    /// The answer to a request. What else the server sends meanwhile is
    /// dropped.
    fn answer(&mut self, method: &str, params: Value) -> Result<Value, SourceFailure> {
        self.request += 1;
        self.send(&json!({"id": self.request, "method": method, "params": params}))?;
        loop {
            let message = self.socket.read().map_err(|error| failure(&error))?;
            self.taken += message.len();
            if self.taken > MAX_TOTAL_BYTES {
                return Err(SourceFailure::Unreadable);
            }
            let Message::Text(text) = message else {
                continue;
            };
            let message: Value =
                serde_json::from_str(&text).map_err(|_| SourceFailure::UnrecognizedFormat)?;
            // The server numbers its own requests, which have a method.
            if message.get("id") == Some(&json!(self.request)) && message.get("method").is_none() {
                return Ok(message);
            }
        }
    }
}

fn failure(error: &Error) -> SourceFailure {
    match error {
        Error::Io(error) if error.kind() == io::ErrorKind::TimedOut => SourceFailure::TimedOut,
        Error::Protocol(_) | Error::Utf8(_) => SourceFailure::UnrecognizedFormat,
        _ => SourceFailure::Unreadable,
    }
}
