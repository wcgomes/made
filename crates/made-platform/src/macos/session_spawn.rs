//! A piped child in a new session through `posix_spawn(2)` instead of
//! `fork(2)`.
//!
//! A new session (no controlling terminal) takes a `pre_exec` `setsid` with
//! std's `Command`, which forks; see [`super::spawn`] for why a forked child
//! can trap on macOS. This starts the program a `Command` describes with the
//! shared fork-free spawn instead: a new session that the child leads, which
//! is also a new process group, stdin on `/dev/null`, stdout and stderr on
//! pipes, only those three descriptors inherited, `SIGPIPE` at its default
//! and an empty signal mask.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use super::spawn::{env_refs, prepare, wait_pid, FileActions, SpawnRequest};
use crate::{find_executable_on_path, kill_reaped_child_group, ChildPipe};

/// A child started by [`spawn_piped_in_new_session`]. It leads its own
/// session and process group.
pub(crate) struct SessionChild {
    pid: libc::pid_t,
    status: Option<ExitStatus>,
    /// The read end of the child's standard output, until taken.
    pub(crate) stdout: Option<ChildPipe>,
    /// The read end of the child's standard error, until taken.
    pub(crate) stderr: Option<ChildPipe>,
}

impl SessionChild {
    /// The child's process id, which is also its process group id.
    pub(crate) fn id(&self) -> u32 {
        self.pid as u32
    }

    /// The exit status once the child has exited, reaping it; `None` while it
    /// runs. Once reaped, the same status is returned again.
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.status.is_none() {
            self.status = wait_pid(self.pid, libc::WNOHANG)?.map(ExitStatus::from_raw);
        }
        Ok(self.status)
    }

    /// Kill the child and its process group, then reap it, as
    /// [`crate::kill_child_and_group`] does for a std child.
    pub(crate) fn kill_and_group(&mut self) {
        if self.status.is_some() {
            return;
        }
        kill_reaped_child_group(self.id());
        // SAFETY: the pid is this process's unreaped child.
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
        }
        if let Ok(Some(raw)) = wait_pid(self.pid, 0) {
            self.status = Some(ExitStatus::from_raw(raw));
        }
        kill_reaped_child_group(self.id());
    }
}

/// Start the program of `command` with its arguments, the environment it
/// would give the child (this process's, changed as `command` changes it) and
/// its working directory, in a new session as described in the module
/// documentation. The standard streams `command` names are not used: stdin is
/// `/dev/null`, stdout and stderr are pipes whose read ends are non-blocking.
/// A program named without a path is looked up on the child's `PATH`.
pub(crate) fn spawn_piped_in_new_session(command: &Command) -> io::Result<SessionChild> {
    let mut env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (key, value) in command.get_envs() {
        env.retain(|(name, _)| name.as_os_str() != key);
        if let Some(value) = value {
            env.push((key.to_owned(), value.to_owned()));
        }
    }
    let program = resolve(command.get_program(), &env)?;
    let mut actions = FileActions::new("session child")?;
    if let Some(directory) = command.get_current_dir() {
        actions.chdir(directory)?;
    }
    actions.open(0, Path::new("/dev/null"), libc::O_RDONLY)?;
    let (stdout, stdout_writer) = std::io::pipe()?;
    let (stderr, stderr_writer) = std::io::pipe()?;
    // The read ends are close-on-exec, so with POSIX_SPAWN_CLOEXEC_DEFAULT the
    // child keeps only the write ends it gets as 1 and 2.
    actions.dup2(stdout_writer.as_raw_fd(), 1)?;
    actions.dup2(stderr_writer.as_raw_fd(), 2)?;
    let stdout = ChildPipe::from_fd(OwnedFd::from(stdout))?;
    let stderr = ChildPipe::from_fd(OwnedFd::from(stderr))?;
    let request = SpawnRequest {
        what: "session child",
        path: &program,
        argv: std::iter::once(command.get_program())
            .chain(command.get_args())
            .collect(),
        env: env_refs(&env),
        default_signals: &[libc::SIGPIPE],
    };
    let pid = prepare(&request, actions)?.spawn()?;
    drop((stdout_writer, stderr_writer));
    Ok(SessionChild {
        pid,
        status: None,
        stdout: Some(stdout),
        stderr: Some(stderr),
    })
}

/// `program` as a path to execute: as given when it names a path, else found
/// on the `PATH` of `env`, as `execvp` would.
fn resolve(program: &OsStr, env: &[(OsString, OsString)]) -> io::Result<PathBuf> {
    if Path::new(program).components().count() > 1 {
        return Ok(PathBuf::from(program));
    }
    env.iter()
        .find(|(key, _)| key == "PATH")
        .and_then(|(_, path)| find_executable_on_path(program, path))
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn output(child: &mut SessionChild) -> (ExitStatus, Vec<u8>, Vec<u8>) {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let start = Instant::now();
        loop {
            let status = child.try_wait().unwrap();
            for (pipe, bytes) in [
                (child.stdout.as_mut().unwrap(), &mut stdout),
                (child.stderr.as_mut().unwrap(), &mut stderr),
            ] {
                pipe.read_available(|chunk| {
                    bytes.extend_from_slice(chunk);
                    Ok::<_, io::Error>(())
                })
                .unwrap();
            }
            let ended =
                child.stdout.as_ref().unwrap().ended() && child.stderr.as_ref().unwrap().ended();
            if let (Some(status), true) = (status, ended) {
                return (status, stdout, stderr);
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_child_leads_a_new_session_with_piped_output_and_the_commands_setup() {
        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path().canonicalize().unwrap();
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "echo \"$MADE_SESSION_TEST|$HOME|$(pwd)|$(ps -o stat= -p $$)|$(ps -o pgid= -p $$ | tr -d ' ')|$$\"; read line || echo eof >&2; exit 3",
            ])
            .env("MADE_SESSION_TEST", "set")
            .env_remove("HOME")
            .current_dir(&directory);
        let mut child = spawn_piped_in_new_session(&command).unwrap();
        let (status, stdout, stderr) = output(&mut child);
        assert_eq!(status.code(), Some(3));
        assert_eq!(String::from_utf8_lossy(&stderr), "eof\n");
        let line = String::from_utf8(stdout).unwrap();
        let fields: Vec<&str> = line.trim().split('|').collect();
        assert_eq!(fields[..3], ["set", "", directory.to_str().unwrap()]);
        let pid = child.id().to_string();
        assert_eq!(fields[5], pid);
        assert_eq!(fields[4], pid, "leads its process group");
        assert!(fields[3].contains('s'), "leads a session: {}", fields[3]);
        assert_eq!(child.try_wait().unwrap().unwrap().code(), Some(3));
    }

    #[test]
    fn a_kill_reaches_the_group_and_reaps_the_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 60 & sleep 60"]);
        let mut child = spawn_piped_in_new_session(&command).unwrap();
        child.kill_and_group();
        assert!(child.try_wait().unwrap().is_some());
        // The background sleep held the pipes; killed with the group, it lets
        // them end.
        let start = Instant::now();
        let stdout = child.stdout.as_mut().unwrap();
        while !stdout.ended() {
            stdout.read_available(|_| Ok::<_, io::Error>(())).unwrap();
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_missing_program_is_not_found() {
        let spawned = spawn_piped_in_new_session(&Command::new("made-no-such-program"));
        assert!(matches!(spawned, Err(error) if error.kind() == io::ErrorKind::NotFound));
    }
}
