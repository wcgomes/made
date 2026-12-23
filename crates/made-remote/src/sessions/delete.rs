//! Deleting one session the user confirmed (`Open Workspace Session Deletion`).
//!
//! Each program deletes its own session with its documented command. Claude
//! Code has none, so its two paths are removed as Anthropic's Agent SDK does.
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use made_platform::Environment;
use serde::{Deserialize, Serialize};

use super::{claude, home_directory, read_sessions, valid_session_id, ReadContext, SessionProgram};

/// Time limit of one deletion.
pub const DELETE_DEADLINE: Duration = Duration::from_secs(60);
/// Pause between looks at a running program.
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// How a deletion ended. It carries no output of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionDeletion {
    Deleted,
    /// Some of the session was deleted and some could not be removed.
    Incomplete,
    /// The program was not found; nothing was deleted.
    ProgramMissing,
    /// The program, or the file system, refused.
    Failed,
    /// No answer came in time; the session may be gone or not.
    NoAnswer,
}

/// Whether `id` can only name one session of `program`. Codex and Claude Code
/// name theirs by UUID; another word could be a session's title, or a folder
/// that belongs to no session.
fn names_one_session(program: SessionProgram, id: &str) -> bool {
    let uuid = || {
        id.len() == 36
            && id.bytes().enumerate().all(|(at, byte)| match at {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            })
    };
    valid_session_id(id)
        && match program {
            SessionProgram::Claude | SessionProgram::Codex => uuid(),
            SessionProgram::Antigravity | SessionProgram::Grok | SessionProgram::OpenCode => true,
        }
}

/// The arguments that make `program` delete session `id` without asking again.
/// `None` for a program without such a command and for an identifier that must
/// not reach a command line.
fn delete_arguments(program: SessionProgram, id: &str) -> Option<Vec<OsString>> {
    if !names_one_session(program, id) {
        return None;
    }
    let options: &[&str] = match program {
        SessionProgram::Antigravity => &["conversations", "clean", "--yes"],
        SessionProgram::Claude => return None,
        SessionProgram::Codex => &["delete", "--force"],
        SessionProgram::Grok => &["sessions", "delete"],
        SessionProgram::OpenCode => &["session", "delete"],
    };
    let options = options.iter().map(OsString::from);
    Some(options.chain([OsString::from(id)]).collect())
}

/// Delete session `id` of `program` for the user of `environment`, which is
/// the one the program's direct launch gets. `executable` is the program as
/// that launch finds it. Blocks for at most [`DELETE_DEADLINE`].
pub fn delete_session(
    program: SessionProgram,
    id: &str,
    executable: Option<&Path>,
    environment: &Environment,
) -> SessionDeletion {
    delete_session_within(program, id, executable, environment, DELETE_DEADLINE)
}

fn delete_session_within(
    program: SessionProgram,
    id: &str,
    executable: Option<&Path>,
    environment: &Environment,
    limit: Duration,
) -> SessionDeletion {
    let Some(home) = home_directory(environment).filter(|_| names_one_session(program, id)) else {
        return SessionDeletion::Failed;
    };
    let deadline = Instant::now() + limit;
    if program == SessionProgram::Claude {
        let context = ReadContext {
            environment: environment.clone(),
            home,
            deadline,
        };
        let id = id.to_owned();
        let (sender, receiver) = mpsc::channel();
        // A removal stuck in the file system outlives the limit on its thread.
        let spawned = thread::Builder::new()
            .name("made-session-delete".to_owned())
            .spawn(move || {
                let _ = sender.send(claude::delete(&context, &id));
            });
        if spawned.is_err() {
            return SessionDeletion::Failed;
        }
        return receiver
            .recv_timeout(limit)
            .unwrap_or(SessionDeletion::NoAnswer);
    }
    let Some(executable) = executable else {
        return SessionDeletion::ProgramMissing;
    };
    let Some(arguments) = delete_arguments(program, id) else {
        return SessionDeletion::Failed;
    };
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .env_clear()
        .envs(environment.vars().iter().map(|(name, value)| (name, value)))
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    made_platform::own_process_group(&mut command);
    made_platform::hide_console_window(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SessionDeletion::ProgramMissing
        }
        Err(_) => return SessionDeletion::Failed,
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return if kept_silently(program, id, environment) {
                    SessionDeletion::Failed
                } else {
                    SessionDeletion::Deleted
                }
            }
            Ok(Some(_)) => return SessionDeletion::Failed,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
            _ => {
                made_platform::kill_child_and_group(&mut child);
                return SessionDeletion::NoAnswer;
            }
        }
    }
}

/// Whether `program` ended well and still lists session `id`: Antigravity CLI
/// skips a conversation that is open elsewhere, and Grok Build an unknown one,
/// and both exit with success.
fn kept_silently(program: SessionProgram, id: &str, environment: &Environment) -> bool {
    matches!(program, SessionProgram::Antigravity | SessionProgram::Grok)
        && read_sessions(&[program], environment)
            .records
            .iter()
            .any(|record| record.id == id)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn a_program_that_never_ends_is_stopped_at_the_limit() {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let program = home.path().join("codex");
        std::fs::write(&program, "#!/bin/sh\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let environment =
            Environment::from_pairs([("HOME", home.path().as_os_str()), ("PATH", "/bin".as_ref())]);
        let started = Instant::now();
        let outcome = delete_session_within(
            SessionProgram::Codex,
            "00000000-0000-4000-8000-000000000001",
            Some(&program),
            &environment,
            Duration::from_millis(300),
        );
        assert_eq!(outcome, SessionDeletion::NoAnswer);
        assert!(started.elapsed() < Duration::from_secs(30));
    }
}
