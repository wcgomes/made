//! Deleting one session the user confirmed (`Open Workspace Session Deletion`).
//!
//! Each program deletes its own session with its documented command. Claude
//! Code has none, so its two paths are removed as Anthropic's Agent SDK does.
//! A session that runs is stopped first, and one that is not known to have
//! stopped is not deleted (`Active session deletion`).
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use made_platform::Environment;
use serde::{Deserialize, Serialize};

use super::active::claude::listing;
use super::active::{is_active, run, same_id, Turn};
use super::{
    claude, home_directory, read_sessions_within, valid_session_id, ReadContext, SessionProgram,
    SOURCE_DEADLINE,
};

/// Time limit of one deletion.
pub const DELETE_DEADLINE: Duration = Duration::from_secs(60);
/// Pause between looks at a running program.
const POLL_INTERVAL: Duration = Duration::from_millis(25);
/// Pause between questions whether a session still runs.
const QUESTION_INTERVAL: Duration = Duration::from_millis(100);

/// What is known to run the session that is to be deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeletionStart {
    /// Nothing; a session that proves to run is not deleted.
    Inactive,
    /// The program's background, which stops it.
    Background,
    /// A tab that was closed for this deletion.
    TabClosed,
}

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
    /// A program runs the session; nothing was stopped or deleted.
    Running,
    /// The session is not known to have stopped; nothing was deleted.
    NotStopped,
    /// The session was stopped, and could not be deleted.
    StoppedOnly,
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
/// the one the program's direct launch gets, once it is known to have stopped:
/// `start` says what runs it. `executable` is the program as that launch finds
/// it. Blocks for at most [`DELETE_DEADLINE`].
pub fn delete_session(
    program: SessionProgram,
    id: &str,
    start: DeletionStart,
    executable: Option<&Path>,
    environment: &Environment,
) -> SessionDeletion {
    delete_session_within(program, id, start, executable, environment, LIMITS)
}

/// Time limits of a deletion.
#[derive(Clone, Copy)]
struct Limits {
    /// Of all of it.
    whole: Duration,
    /// Of the part that stops the session.
    stop: Duration,
    /// Of one question to the program.
    question: Duration,
}

const LIMITS: Limits = Limits {
    whole: DELETE_DEADLINE,
    stop: Duration::from_secs(10),
    question: SOURCE_DEADLINE,
};

fn delete_session_within(
    program: SessionProgram,
    id: &str,
    start: DeletionStart,
    executable: Option<&Path>,
    environment: &Environment,
    limits: Limits,
) -> SessionDeletion {
    let Some(home) = home_directory(environment).filter(|_| names_one_session(program, id)) else {
        return SessionDeletion::Failed;
    };
    let context = ReadContext {
        environment: environment.clone(),
        home,
        deadline: Instant::now() + limits.whole,
    };
    let stopped = match stop(program, id, start, executable, &context, limits) {
        Ok(stopped) => stopped,
        Err(outcome) => return outcome,
    };
    match delete(program, id, executable, &context) {
        SessionDeletion::Failed | SessionDeletion::ProgramMissing if stopped => {
            SessionDeletion::StoppedOnly
        }
        outcome => outcome,
    }
}

/// Make sure that nothing runs session `id`, by what `start` says of it.
/// Returns whether it was stopped for this deletion, or why nothing may be
/// deleted. A program that is not installed cannot be asked and runs nothing.
fn stop(
    program: SessionProgram,
    id: &str,
    start: DeletionStart,
    executable: Option<&Path>,
    context: &ReadContext,
    limits: Limits,
) -> Result<bool, SessionDeletion> {
    let within = |limit| ReadContext {
        deadline: context.deadline.min(Instant::now() + limit),
        ..context.clone()
    };
    let Some(executable) = executable else {
        return match start {
            DeletionStart::Background => Err(SessionDeletion::ProgramMissing),
            DeletionStart::Inactive => Ok(false),
            DeletionStart::TabClosed => Ok(true),
        };
    };
    let runs = |limit| {
        is_active(program, id, executable, &within(limit)).map_err(|_| SessionDeletion::NotStopped)
    };
    match (start, program) {
        // Their own deletion stops the session.
        (DeletionStart::Background, SessionProgram::Codex | SessionProgram::OpenCode) => Ok(false),
        (DeletionStart::Background, SessionProgram::Claude) => {
            stop_claude(id, executable, &within(limits.stop), limits.question)
        }
        (DeletionStart::Background | DeletionStart::Inactive, _) => {
            if runs(limits.question)? {
                Err(SessionDeletion::Running)
            } else {
                Ok(false)
            }
        }
        (DeletionStart::TabClosed, _) => {
            let deadline = Instant::now() + limits.stop;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if !runs(limits.question.min(left))? {
                    return Ok(true);
                }
                pause(deadline)?;
            }
        }
    }
}

/// Stop the background session `id` with the program's own command, by the
/// name its listing has for it, and wait until it is not listed any more. The
/// program's `rm` is not used: it can remove a worktree.
fn stop_claude(
    id: &str,
    executable: &Path,
    context: &ReadContext,
    question: Duration,
) -> Result<bool, SessionDeletion> {
    let listed = || {
        let context = ReadContext {
            deadline: context.deadline.min(Instant::now() + question),
            ..context.clone()
        };
        let mut entries = Turn::take(SessionProgram::Claude, &context)
            .and_then(|_turn| listing(executable, &context))
            .ok()
            .flatten()
            .ok_or(SessionDeletion::NotStopped)?;
        entries.retain(|entry| same_id(entry.id(), id));
        Ok(entries)
    };
    let entries = listed()?;
    let live: Vec<_> = entries.iter().filter(|entry| entry.live).collect();
    if live.is_empty() {
        return Ok(false);
    }
    let name = live.iter().find_map(|entry| entry.short_id());
    let name = name.ok_or(SessionDeletion::NotStopped)?;
    if !matches!(run(executable, &["stop", name], context), Ok(Some(_))) {
        return Err(SessionDeletion::NotStopped);
    }
    while !listed()?.is_empty() {
        pause(context.deadline)?;
    }
    Ok(true)
}

/// Wait before the next question, unless there is no time for one.
fn pause(deadline: Instant) -> Result<(), SessionDeletion> {
    if Instant::now() + QUESTION_INTERVAL >= deadline {
        return Err(SessionDeletion::NotStopped);
    }
    thread::sleep(QUESTION_INTERVAL);
    Ok(())
}

/// Delete session `id`, which nothing runs any more or whose program stops it
/// with its own deletion.
fn delete(
    program: SessionProgram,
    id: &str,
    executable: Option<&Path>,
    context: &ReadContext,
) -> SessionDeletion {
    let deadline = context.deadline;
    if program == SessionProgram::Claude {
        let context = context.clone();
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
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(SessionDeletion::NoAnswer);
    }
    let Some(executable) = executable else {
        return SessionDeletion::ProgramMissing;
    };
    let Some(arguments) = delete_arguments(program, id) else {
        return SessionDeletion::Failed;
    };
    let mut command = context.command(executable);
    command
        .args(arguments)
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
                return match kept_silently(program, id, context) {
                    Some(true) => SessionDeletion::Failed,
                    Some(false) => SessionDeletion::Deleted,
                    None => SessionDeletion::NoAnswer,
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

/// Whether `program` ended well and still has session `id` in its store:
/// Antigravity CLI, for one, skips a conversation that is open elsewhere and
/// exits with success. `None` when the store cannot be read.
fn kept_silently(program: SessionProgram, id: &str, context: &ReadContext) -> Option<bool> {
    let left = context.deadline.saturating_duration_since(Instant::now());
    let list = read_sessions_within(&[program], &context.environment, left.min(SOURCE_DEADLINE));
    if list.records.iter().any(|record| record.id == id) {
        return Some(true);
    }
    list.failures.is_empty().then_some(false)
}

#[cfg(test)]
mod tests {
    /// The stand-ins are shell scripts.
    #[cfg(unix)]
    mod stand_ins {
        use super::super::*;
        use std::fs;
        use std::io::Write;
        use std::path::PathBuf;
        use std::process::Command;

        const ID: &str = "00000000-0000-4000-8000-000000000001";
        const SHORT: Limits = Limits {
            whole: Duration::from_secs(20),
            stop: Duration::from_millis(1500),
            question: Duration::from_millis(1000),
        };

        /// A home with one Claude Code conversation and a stand-in for a program.
        struct Host {
            home: tempfile::TempDir,
            program: PathBuf,
        }

        impl Host {
            /// The stand-in notes each run, with whether the conversation is there
            /// then, and goes on with `script`.
            fn new(script: &str) -> Self {
                let home = tempfile::tempdir().unwrap();
                let program = home.path().join("program");
                let text = format!(
                    "#!/bin/sh\nhere=gone\n[ -e .claude/projects/p/{ID}.jsonl ] && here=kept\n\
                 echo \"$* $here\" >> runs\n{script}\n"
                );
                // Written by a child: a descriptor of this process could be open in
                // a sibling thread's child, and the stand-in would not start.
                let mut writer = Command::new("/bin/sh")
                    .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
                    .arg(&program)
                    .stdin(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut input = writer.stdin.take().unwrap();
                input.write_all(text.as_bytes()).unwrap();
                drop(input);
                assert!(writer.wait().unwrap().success());
                let host = Self { home, program };
                fs::create_dir_all(host.conversation().parent().unwrap()).unwrap();
                fs::write(host.conversation(), "{}\n").unwrap();
                host
            }

            fn conversation(&self) -> PathBuf {
                let project = self.home.path().join(".claude/projects/p");
                project.join(format!("{ID}.jsonl"))
            }

            /// What the stand-in lists: the session with `fields` beside another.
            fn list(&self, fields: &str) {
                let live = std::process::id();
                let other =
                    format!("{{\"sessionId\":\"other\",\"kind\":\"interactive\",\"pid\":{live}}}");
                let session = format!("{{\"sessionId\":\"{ID}\",\"pid\":{live},{fields}}},");
                let session = if fields.is_empty() { "" } else { &session };
                // Whole at every moment, for a stand-in that reads it meanwhile.
                let new = self.home.path().join("new");
                fs::write(&new, format!("[{session}{other}]")).unwrap();
                fs::rename(new, self.home.path().join("list")).unwrap();
            }

            fn delete(&self, program: SessionProgram, start: DeletionStart) -> SessionDeletion {
                let environment = Environment::from_pairs([
                    ("HOME", self.home.path().as_os_str()),
                    ("PATH", "/usr/bin:/bin".as_ref()),
                ]);
                delete_session_within(program, ID, start, Some(&self.program), &environment, SHORT)
            }

            fn delete_claude(&self, start: DeletionStart) -> SessionDeletion {
                self.delete(SessionProgram::Claude, start)
            }

            fn runs(&self) -> Vec<String> {
                let runs = fs::read_to_string(self.home.path().join("runs")).unwrap_or_default();
                runs.lines().map(str::to_owned).collect()
            }
        }

        const BACKGROUND: &str = r#""kind":"background","id":"0a1b2c3d","status":"busy""#;
        /// Lists what the test says, and stops a session by listing nothing.
        const CLAUDE: &str = r#"case "$1" in agents) cat list;; stop) echo "[]" > list;; esac"#;

        #[test]
        fn a_background_session_is_stopped_before_its_files_go() {
            let host = Host::new(CLAUDE);
            host.list(BACKGROUND);
            let outcome = host.delete_claude(DeletionStart::Background);
            assert_eq!(outcome, SessionDeletion::Deleted);
            assert!(!host.conversation().exists());
            // Never `rm`, and nothing is deleted before the listing is empty.
            let expected = [
                "agents --json kept",
                "stop 0a1b2c3d kept",
                "agents --json kept",
            ];
            assert_eq!(host.runs(), expected);

            // One that ended meanwhile is not stopped again.
            let host = Host::new(CLAUDE);
            host.list("");
            let outcome = host.delete_claude(DeletionStart::Background);
            assert_eq!(outcome, SessionDeletion::Deleted);
            assert_eq!(host.runs(), ["agents --json kept"]);
        }

        #[test]
        fn what_did_not_stop_is_not_deleted() {
            let refuses = r#"[ "$1" = agents ] && exec cat list; exit 1"#;
            let stays = r#"[ "$1" = agents ] && exec cat list; exit 0"#;
            let hangs = r#"[ "$1" = agents ] && exec cat list; exec sleep 60"#;
            // The listing works once and then says nothing.
            let forgets = r#"[ "$1" = agents ] && [ -e list ] && exec cat list; rm list"#;
            let silent = "exec sleep 60";
            for script in [refuses, stays, hangs, forgets, silent] {
                let host = Host::new(script);
                host.list(BACKGROUND);
                let outcome = host.delete_claude(DeletionStart::Background);
                assert_eq!(outcome, SessionDeletion::NotStopped, "{script}");
                assert!(host.conversation().exists(), "{script}");
            }
            // Without its short name there is nothing to stop it by.
            for fields in [
                r#""kind":"interactive""#,
                r#""kind":"background","id":"--all""#,
            ] {
                let host = Host::new(CLAUDE);
                host.list(fields);
                let outcome = host.delete_claude(DeletionStart::Background);
                assert_eq!(outcome, SessionDeletion::NotStopped);
                assert_eq!(host.runs(), ["agents --json kept"]);
            }
        }

        #[test]
        fn a_session_that_runs_after_all_stays() {
            let host = Host::new(CLAUDE);
            for fields in [BACKGROUND, r#""kind":"interactive""#, r#""kind":"new""#] {
                host.list(fields);
                let outcome = host.delete_claude(DeletionStart::Inactive);
                assert_eq!(outcome, SessionDeletion::Running);
            }
            assert!(host.conversation().exists());
            assert_eq!(host.runs(), ["agents --json kept"; 3]);

            // No answer in time is no permission; a refusal is.
            let host = Host::new("exec sleep 60");
            let outcome = host.delete_claude(DeletionStart::Inactive);
            assert_eq!(outcome, SessionDeletion::NotStopped);
            assert!(host.conversation().exists());
            let host = Host::new("exit 1");
            let outcome = host.delete_claude(DeletionStart::Inactive);
            assert_eq!(outcome, SessionDeletion::Deleted);
        }

        #[test]
        fn a_closed_tab_is_waited_for() {
            let host = Host::new(CLAUDE);
            host.list(r#""kind":"interactive","status":"idle""#);
            let outcome = host.delete_claude(DeletionStart::TabClosed);
            assert_eq!(outcome, SessionDeletion::NotStopped);
            assert!(host.conversation().exists());
            let before = host.runs().len();
            assert!(before > 1, "it is asked again");
            let outcome = thread::scope(|scope| {
                scope.spawn(|| {
                    while host.runs().len() < before + 2 {
                        thread::sleep(Duration::from_millis(5));
                    }
                    host.list("");
                });
                host.delete_claude(DeletionStart::TabClosed)
            });
            assert_eq!(outcome, SessionDeletion::Deleted);
            assert!(!host.conversation().exists());
        }

        #[test]
        fn a_service_stops_its_session_with_the_deletion() {
            let host = Host::new("");
            for program in [SessionProgram::OpenCode, SessionProgram::Codex] {
                let outcome = host.delete(program, DeletionStart::Background);
                assert_eq!(outcome, SessionDeletion::Deleted);
            }
            let expected = [
                format!("session delete {ID} kept"),
                format!("delete --force {ID} kept"),
            ];
            assert_eq!(host.runs(), expected);
        }

        #[test]
        fn a_stopped_session_that_stays_in_its_store_is_told_apart() {
            let host = Host::new(CLAUDE);
            host.list(BACKGROUND);
            fs::remove_file(host.conversation()).unwrap();
            let outcome = host.delete_claude(DeletionStart::Background);
            assert_eq!(outcome, SessionDeletion::StoppedOnly);

            let host = Host::new("exit 1");
            for (start, expected) in [
                (DeletionStart::TabClosed, SessionDeletion::StoppedOnly),
                (DeletionStart::Background, SessionDeletion::Failed),
                (DeletionStart::Inactive, SessionDeletion::Failed),
            ] {
                assert_eq!(host.delete(SessionProgram::Codex, start), expected);
            }
        }

        #[test]
        fn a_program_that_never_ends_is_stopped_at_the_limit() {
            let host = Host::new("exec sleep 60");
            let environment = Environment::from_pairs([
                ("HOME", host.home.path().as_os_str()),
                ("PATH", "/bin".as_ref()),
            ]);
            let started = Instant::now();
            let outcome = delete_session_within(
                SessionProgram::Codex,
                ID,
                DeletionStart::Inactive,
                Some(&host.program),
                &environment,
                Limits {
                    whole: Duration::from_millis(300),
                    ..LIMITS
                },
            );
            assert_eq!(outcome, SessionDeletion::NoAnswer);
            assert!(started.elapsed() < Duration::from_secs(30));
        }
    }
}
