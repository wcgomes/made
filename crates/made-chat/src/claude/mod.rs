//! Claude Code: its published program in print mode, with JSON messages both
//! ways.
//!
//! - `session`: the engine, which follows the conversation while it runs
//! - `requests`: permissions, questions and plans, with the answers
//! - `tools`: calls and their results as items
//! - `options`: model, effort, permission mode, commands and skills
//! - `transcript`: what was said before, from the stored conversation
//!
//! The program runs with the user's own settings, hooks, skills and sign-in,
//! none of which Made reads or changes. The arguments below only choose the
//! form of its output, who is asked for permission, and the conversation; a
//! model, effort or mode is named only when [`Open::options`] has one.

mod options;
mod requests;
mod session;
mod tools;
mod transcript;

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Sender;

use crate::{ChatError, Connection, Event, Open, OptionKind, Outlet, Reason, Waker};

/// The oldest version whose messages the connection was made for.
pub const NEEDED: &str = "2.1.358";

/// How long the stored conversation is, for [`permission_since`].
pub fn stored_length(folder: &Path, id: &str) -> Option<u64> {
    files(folder, id)?.length()
}

/// The permission mode that the program wrote into the stored conversation
/// after it was `from` bytes long. Its interface writes a change only when it
/// ends, so an earlier record can name a mode that is no longer in use.
pub fn permission_since(folder: &Path, id: &str, from: u64) -> Option<String> {
    files(folder, id)?.permission_since(from)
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
    let resumed = open.conversation.as_ref().map(|id| id.as_str().to_owned());
    if resumed
        .as_deref()
        .is_some_and(|id| !transcript::is_plain(id))
    {
        return Err(Reason::NotFound.into());
    }
    let is_resumed = resumed.is_some();
    let id = match resumed {
        Some(id) => id,
        None => new_id()?,
    };
    let option = |kind| {
        open.options
            .iter()
            .find(|(known, _)| *known == kind)
            .map(|(_, value)| value.as_str())
            // A value never reads as another argument.
            .filter(|value| !value.is_empty() && !value.starts_with('-'))
    };
    let mode = option(OptionKind::Permission).or_else(|| option(OptionKind::Mode));

    let mut command = Command::new(&open.program);
    command
        .args(["-p", "--verbose", "--include-partial-messages"])
        .args(["--input-format", "stream-json"])
        .args(["--output-format", "stream-json"])
        .args(["--permission-prompt-tool", "stdio"])
        .args(&open.arguments)
        .arg(if is_resumed {
            "--resume"
        } else {
            "--session-id"
        })
        .arg(&id);
    for (name, value) in [
        ("--model", option(OptionKind::Model)),
        ("--effort", option(OptionKind::Effort)),
        ("--permission-mode", mode),
    ] {
        if let Some(value) = value {
            command.args([name, value]);
        }
    }
    command
        .current_dir(&open.folder)
        .env("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1")
        .env("CLAUDE_CODE_STARTUP_FAILURE_RESULTS", "1")
        .envs(open.environment.iter().map(|(name, value)| (name, value)));

    let start = session::Start {
        id,
        resumed: is_resumed,
        data: transcript::data_directory(&open.environment),
        model: option(OptionKind::Model).map(str::to_owned),
        bypass: mode == Some(options::BYPASS),
        folder: open.folder,
    };
    let outlet = Outlet::new(events, waker);
    crate::process::connect(&mut command, move |process, inbox| {
        session::run(start, outlet, process, inbox);
    })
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
