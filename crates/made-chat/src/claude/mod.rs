//! Claude Code: its published program in print mode, with JSON messages both
//! ways.
//!
//! - `session`: the engine, which follows the conversation while it runs
//! - `requests`: permissions, questions and plans, with the answers
//! - `tools`: calls and their results as items
//! - `options`: model, effort, permission mode, commands and skills
//! - `servers`: the MCP servers
//! - `transcript`: what was said before, from the stored conversation
//! - `watch`: reads along while the program's own interface still works
//!
//! The program runs with the user's own settings, hooks, skills and sign-in,
//! none of which Made reads or changes. The arguments below only choose the
//! form of its output, who is asked for permission, and the conversation; a
//! model, effort or mode is named only when [`Open::options`] has one.

mod options;
mod requests;
mod servers;
mod session;
mod todos;
mod tools;
mod transcript;
mod usage;
mod watch;

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Sender;

use crate::{
    ChatError, Connection, Event, Found, Open, OptionKind, Outlet, Reason, Text, ValueId, Waker,
};

pub use watch::watch;

/// The oldest version whose messages the connection was made for.
pub const NEEDED: &str = "2.1.358";

/// How long the stored conversation is, for [`permission_since`].
pub fn stored_length(folder: &Path, id: &str) -> Option<u64> {
    files(folder, id)?.length()
}

/// Whether the program surely stored nothing of a conversation: it names one
/// before anything is said, and makes its file with the first message.
pub fn is_not_stored(id: &str) -> bool {
    transcript::is_plain(id)
        && transcript::data_directory(&[])
            .is_some_and(|data| transcript::Files::are_missing(&data, id))
}

/// The permission mode that the program wrote into the stored conversation
/// after it was `from` bytes long. Its interface writes a change only when it
/// ends, so an earlier record can name a mode that is no longer in use.
pub fn permission_since(folder: &Path, id: &str, from: u64) -> Option<String> {
    files(folder, id)?.permission_since(from)
}

/// The model and the effort that the last answer of a stored conversation was
/// made with, for another process that takes it over.
pub fn in_use(folder: &Path, id: &str) -> Vec<(OptionKind, ValueId)> {
    let found = files(folder, id).and_then(|files| files.in_use());
    let Some((model, effort)) = found else {
        return Vec::new();
    };
    let model = (OptionKind::Model, model.as_str().into());
    let effort = effort.map(|effort| (OptionKind::Effort, effort.as_str().into()));
    std::iter::once(model).chain(effort).collect()
}

fn files(folder: &Path, id: &str) -> Option<transcript::Files> {
    if !transcript::is_plain(id) {
        return None;
    }
    transcript::Files::find(&transcript::data_directory(&[])?, folder, id)
}

/// Opens a conversation with Claude Code. See [`Connection`].
///
/// # Errors
///
/// Fails with [`Reason::NotStarted`] when the program cannot be started, and
/// with [`Reason::NotFound`] for an identifier that names no file.
pub fn open(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    let named = open.conversation.as_ref().map(|id| id.as_str());
    let original = open.branch.as_ref().map(|of| of.conversation.as_str());
    let until = open.branch.as_ref().and_then(|of| of.until.as_deref());
    if [named, original, until]
        .iter()
        .flatten()
        .any(|id| !transcript::is_plain(id))
    {
        return Err(Reason::NotFound.into());
    }
    let resumed = named.is_some();
    let id = named.map_or_else(new_id, |id| Ok(id.to_owned()))?;
    let data = transcript::data_directory(&open.environment);
    // The program makes the copy with the first message; then it is there.
    let is_there = data
        .as_deref()
        .is_some_and(|data| transcript::Files::find(data, &open.folder, &id).is_some());
    let branch = open.branch.clone().filter(|_| resumed && !is_there);
    let cut = branch.as_ref().and_then(|of| of.until.clone());
    let cut = cut.map(Text::into_string);
    let which = if resumed {
        session::which(&id, branch.as_ref(), cut.as_deref())
    } else {
        vec!["--session-id".to_owned(), id.clone()]
    };
    let mut command = command(&open, &which);
    let start = session::Start {
        id,
        resumed,
        branch,
        cut,
        data,
        open,
    };
    let outlet = Outlet::new(events, waker);
    crate::process::connect(&mut command, move |process, inbox| {
        session::run(start, outlet, process, inbox);
    })
}

/// The setting that `open` asks for. A value never reads as another argument.
fn option(open: &Open, kind: OptionKind) -> Option<&str> {
    open.options
        .iter()
        .find(|(known, _)| *known == kind)
        .map(|(_, value)| value.as_str())
        .filter(|value| !value.is_empty() && !value.starts_with('-'))
}

fn mode(open: &Open) -> Option<&str> {
    option(open, OptionKind::Permission).or_else(|| option(open, OptionKind::Mode))
}

const TODO_TOOLS: &str = "CLAUDE_CODE_ENABLE_TODO_TOOLS";

/// The program for the conversation that `which` names.
fn command(open: &Open, which: &[String]) -> Command {
    let mut command = Command::new(&open.program);
    command
        .args(["-p", "--verbose", "--include-partial-messages"])
        .args(["--input-format", "stream-json"])
        .args(["--output-format", "stream-json"])
        .args(["--permission-prompt-tool", "stdio"])
        .args(&open.arguments)
        .args(which);
    for (name, value) in [
        ("--model", option(open, OptionKind::Model)),
        ("--effort", option(open, OptionKind::Effort)),
        ("--permission-mode", mode(open)),
    ] {
        if let Some(value) = value {
            command.args([name, value]);
        }
    }
    // Newer models get the tools for a task list only with this.
    if std::env::var_os(TODO_TOOLS).is_none() {
        command.env(TODO_TOOLS, "1");
    }
    command
        .current_dir(&open.folder)
        .env("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1")
        .env("CLAUDE_CODE_STARTUP_FAILURE_RESULTS", "1")
        // It notes how files were before each message, as in its interface.
        .env("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "true")
        .envs(open.environment.iter().map(|(name, value)| (name, value)));
    command
}

/// A random identifier in the form that Claude Code takes, a UUID of version 4.
fn new_id() -> Result<String, ChatError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| ChatError::from(Reason::NotStarted))?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let mut id = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            id.push('-');
        }
        let _ = write!(id, "{byte:02x}");
    }
    Ok(id)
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

/// The files and images in the conversation `open` names, which another process
/// may work on. `None` where nothing of it is stored.
pub fn look(open: &Open) -> Option<Found> {
    let id = open.conversation.as_ref()?.as_str();
    let data = transcript::data_directory(&open.environment)?;
    let id = Some(id).filter(|id| transcript::is_plain(id))?;
    let files = transcript::Files::find(&data, &open.folder, id)?;
    let since = files.interface_since(id);
    let runs = since.is_some_and(|since| !files.background(since).is_empty());
    let found = files.found(None)?;
    Some(Found { runs, ..found })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_number() {
        for (version, supported) in [
            ("2.1.358", true),
            ("2.1.1000", true),
            ("3.0.0", true),
            ("2.1.358-beta.1", true),
            ("2.1.357", false),
            ("2.0.999", false),
            ("", false),
            ("new", false),
        ] {
            assert_eq!(is_supported(version), supported, "{version}");
        }
    }

    #[test]
    fn a_new_identifier_is_a_random_uuid() {
        let (one, other) = (new_id().unwrap(), new_id().unwrap());
        assert_ne!(one, other);
        assert_eq!(one.len(), 36);
        assert_eq!(one.as_bytes()[14], b'4');
        assert!(b"89ab".contains(&one.as_bytes()[19]));
    }
}
