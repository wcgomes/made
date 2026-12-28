//! Codex: the threads its local server has loaded, asked over the server's
//! own socket. No server is started: without one nothing listens there.
use std::collections::{HashMap, HashSet};

use made_chat::codex::server::{self, Failure, Server};
use serde_json::{json, Value};

use super::super::sqlite::first_text;
use super::super::{valid_session_id, ReadContext, SourceFailure};
use super::{text_of, time_of, ActiveStatus, FoundActive, Wanted, MAX_ACTIVE};

/// Largest message read. A thread's preview can be a long first prompt.
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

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
            found.extend(described(id, thread).filter(|it| !is_unused(it, thread)));
            continue;
        }
        // The list has the latest threads of the user's own sources only.
        let answer = server.ask_more("thread/read", json!({"threadId": id}))?;
        match answer.as_ref().and_then(|answer| answer.get("thread")) {
            Some(thread) => found.extend(described(id, thread).filter(|it| !is_unused(it, thread))),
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
    let socket = server::socket(&context.data_directory("CODEX_HOME", ".codex"));
    let Some(mut server) = Server::connect(&socket, context.deadline, MAX_MESSAGE_BYTES)? else {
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

/// Whether nothing was said in a thread yet, as in one that a chat or an
/// interface just opened. The stored list leaves it out too.
fn is_unused(session: &FoundActive, thread: &Value) -> bool {
    session.status == ActiveStatus::Idle
        && text_of(thread, "preview").is_some_and(|it| it.is_empty())
}

/// Whether a thread's source, a word or an object with one key, is a subagent.
fn is_subagent(source: &Value) -> bool {
    let key = || source.as_object()?.keys().next().map(String::as_str);
    source
        .as_str()
        .or_else(key)
        .is_some_and(|name| name.to_ascii_lowercase().starts_with("subagent"))
}

impl From<Failure> for SourceFailure {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::TimedOut => Self::TimedOut,
            Failure::UnrecognizedFormat => Self::UnrecognizedFormat,
            Failure::Unreadable => Self::Unreadable,
        }
    }
}
