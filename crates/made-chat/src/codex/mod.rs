//! Codex: the app-server protocol of its published program.
//!
//! - `server`: the client of the shared local server, also for other crates
//! - `link`: the shared server or a process of its own, and their end
//! - `session`: the engine, which follows the conversation
//! - `threads`: subagents, background commands and stored conversations
//! - `actions`: what the user does
//! - `rewind`: taking back messages, branches and the context in use
//! - `requests`: permissions, questions and plans, with the answers
//! - `servers`: the MCP servers
//! - `content`: Codex's items as the conversation's
//! - `settings`: model, effort, modes, commands and skills
//!
//! While the shared server runs, only it can open a conversation that it has
//! loaded, so each opening looks for it first. It belongs to the user: it is
//! never stopped from here, and what it says about conversations of others is
//! ignored. [`open_lasting`] has Codex start it, as its own interface does,
//! because an answer in it goes on without this process.
//!
//! Codex runs with the user's own configuration, hooks, skills and sign-in. A
//! model, effort or mode is named only when [`Open::options`] has one.

mod actions;
mod content;
mod link;
mod requests;
mod rewind;
pub mod server;
mod servers;
mod session;
mod settings;
mod threads;
mod usage;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{Activity, ChatError, Connection, Event, Found, Open, Outlet, Reason, Waker};
use made_platform::Platform as _;
use server::Server;

/// The oldest version whose messages the connection was made for.
pub const NEEDED: &str = "0.180.0";

/// Opens a conversation with Codex. See [`Connection`].
///
/// # Errors
///
/// Fails with [`Reason::NotStarted`] when the program cannot be started, and
/// with [`Reason::NotFound`] for an identifier that names no conversation.
pub fn open(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    open_in(open, events, waker, false)
}

/// [`open`], and has Codex start its shared server where none runs. A process
/// of its own is used where that is not possible.
///
/// # Errors
///
/// As [`open`].
pub fn open_lasting(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    open_in(open, events, waker, made_platform::AGENTS_OUTLIVE_OWNER)
}

/// The command that starts the shared server. It serves other windows too, so
/// it gets nothing of this conversation or of the program that asks.
fn begin(open: &Open) -> Command {
    let mut command = Command::new(&open.program);
    command.args(["app-server", "daemon", "start"]);
    let own = |name: &OsString| name.to_string_lossy().starts_with("MADE_");
    for (name, _) in std::env::vars_os().filter(|(name, _)| own(name)) {
        command.env_remove(name);
    }
    let other_home = open.environment.iter().filter(|(name, _)| name == HOME);
    command.envs(other_home.map(|(name, value)| (name, value)));
    if let Ok(home) = made_platform::host_platform().home_dir() {
        command.current_dir(home);
    }
    command
}

fn open_in(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
    lasting: bool,
) -> Result<Box<dyn Connection>, ChatError> {
    let is_plain =
        |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if let Some(id) = &open.conversation {
        if !is_plain(id.as_str()) {
            return Err(Reason::NotFound.into());
        }
    }
    let mut command = Command::new(&open.program);
    command
        .args(&open.arguments)
        .arg("app-server")
        .current_dir(&open.folder)
        .envs(open.environment.iter().map(|(name, value)| (name, value)));

    let socket = home(&open.environment)
        .map(|home| server::socket(&home))
        .filter(|socket| lasting || socket.symlink_metadata().is_ok());
    let begin = lasting.then(|| begin(&open));
    let start = session::Start {
        conversation: open.conversation.map(|id| id.as_str().to_owned()),
        folder: open.folder,
        options: open.options,
    };
    let outlet = Outlet::new(events, waker);
    let Some(socket) = socket else {
        return crate::process::connect(&mut command, move |process, inbox| {
            session::run(start, outlet, link::Link::Own(process), None, inbox);
        });
    };
    let failed = outlet.clone();
    link::connect(
        socket,
        begin,
        ("initialize", greeting()),
        command,
        move |link, answer, inbox| session::run(start, outlet, link, answer, inbox),
        move |error| {
            failed.send(Event::Activity(Activity::Ended(error)));
        },
    )
}

/// The files and images in the conversation `open` names, which another window
/// may show. `None` where no shared server runs: none is started for it.
pub fn look(open: &Open) -> Option<Found> {
    const LIMIT: Duration = Duration::from_secs(20);
    const LARGEST: usize = 16 * 1024 * 1024;
    let thread = open.conversation.as_ref()?.as_str();
    let socket = server::socket(&home(&open.environment)?);
    let mut server = Server::connect(&socket, Instant::now() + LIMIT, LARGEST).ok()??;
    server.ask("initialize", greeting()).ok()??;
    server.send(&json!({ "method": "initialized" })).ok()?;
    threads::found(&mut server, thread)
}

/// What Made tells about itself.
fn greeting() -> Value {
    json!({
        "clientInfo": {
            "name": "made",
            "title": "Made",
            "version": env!("CARGO_PKG_VERSION"),
        },
        // Working modes and background commands are part of it.
        "capabilities": { "experimentalApi": true },
    })
}

const HOME: &str = "CODEX_HOME";

/// Codex's folder, as the program finds it.
fn home(environment: &[(OsString, OsString)]) -> Option<PathBuf> {
    environment
        .iter()
        .rev()
        .find(|(name, _)| name == HOME)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var_os(HOME))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            let home = made_platform::host_platform().home_dir().ok()?;
            Some(home.join(".codex"))
        })
}

/// The version in the server's description of itself, such as
/// `made/0.180.0 (Mac OS …)`.
fn version_in(description: &str) -> &str {
    let after = description
        .match_indices('/')
        .map(|(at, _)| &description[at + 1..])
        .find(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    after
        .and_then(|rest| rest.split([' ', '(']).next())
        .unwrap_or_default()
}

/// Whether `version` is at least [`NEEDED`].
fn is_supported(version: &str) -> bool {
    let numbers = |version: &str| -> Option<[u64; 3]> {
        let plain = version.split(['-', '+', ' ']).next()?;
        let mut parts = plain.split('.').map(|part| part.parse().ok());
        Some([parts.next()??, parts.next()??, parts.next()??])
    };
    numbers(version) >= numbers(NEEDED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_read_and_compared_by_number() {
        for (description, version, supported) in [
            (
                "made/0.180.0 (Mac OS 27.2.1; arm64) Made/0.8.2",
                "0.180.0",
                true,
            ),
            ("Some App/0.200.1 (Linux)", "0.200.1", true),
            ("made/1.0.0", "1.0.0", true),
            ("made/0.181.0-alpha.2 (x)", "0.181.0-alpha.2", true),
            ("made/0.179.9 (x)", "0.179.9", false),
            ("made", "", false),
        ] {
            assert_eq!(version_in(description), version);
            assert_eq!(is_supported(version), supported, "{version}");
        }
    }
}
