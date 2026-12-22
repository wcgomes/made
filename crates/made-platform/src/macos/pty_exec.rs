//! The step between `posix_spawn(2)` and a PTY child's program that gives the
//! child its controlling terminal.
//!
//! `posix_spawn` applies its file actions before `POSIX_SPAWN_SETSID`, so the
//! PTY opened as stdio does not become the new session's controlling terminal,
//! and no spawn attribute asks for it. Without one the kernel has no foreground
//! process group to send `SIGWINCH` (or Ctrl+C's `SIGINT`) to. A shell hides
//! this by opening the terminal again itself; a TUI started directly keeps its
//! old layout after every resize.
//!
//! `TIOCSCTTY` has to run in the child, and forking for it is ruled out (see
//! [`super::spawn`]). So Made's own program is spawned instead, with
//! [`ARGUMENT`]: [`startup`] takes the terminal and execs the real program in
//! the same process, keeping pid, session, environment and stdio.

use std::ffi::{OsStr, OsString};
use std::io::{self, PipeReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// First argument of the step, followed by the child's own value of
/// [`TEXT_ENCODING`] (empty for none), the program's path, its `argv[0]` and
/// its arguments.
pub(super) const ARGUMENT: &str = "--pty-exec";

/// CoreFoundation, which Made links, sets this variable as it is loaded. The
/// step puts back what the child was to get.
pub(super) const TEXT_ENCODING: &str = "__CF_USER_TEXT_ENCODING";

/// Descriptor on which the step writes [`REACHED`] and then the errno of a
/// failed exec. A successful exec closes it.
pub(super) const REPORT_FD: libc::c_int = 3;

/// Tells a step that ran from a program that ended without taking it.
const REACHED: u8 = 1;

/// How long a spawn waits for the exec. It takes milliseconds; the limit is for
/// a write end that a process started meanwhile on another thread inherited.
const REPORT_LIMIT: Duration = Duration::from_secs(2);

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// See [`crate::pty_exec_startup`].
pub(crate) fn startup() {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().is_some_and(|first| first == ARGUMENT) {
        run(arguments);
    }
    if let Ok(program) = std::env::current_exe() {
        let _ = PROGRAM.set(program);
    }
}

/// The program that serves the step, once [`startup`] ran in this process.
pub(super) fn program() -> Option<&'static Path> {
    PROGRAM.get().map(PathBuf::as_path)
}

fn run(mut arguments: impl Iterator<Item = OsString>) -> ! {
    let (Some(encoding), Some(path), Some(argv0)) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        std::process::exit(2);
    };
    // SAFETY: descriptor calls and a write of one live byte. Without the terminal the program still
    // runs, only without its signals, so a failure does not stop it.
    unsafe {
        libc::fcntl(REPORT_FD, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::write(REPORT_FD, [REACHED].as_ptr().cast(), 1);
        libc::ioctl(0, libc::TIOCSCTTY as libc::c_ulong, 0);
    }
    // `exec` is `execvp`, with its `/bin/sh` fallback for ENOEXEC, and resets
    // the SIGPIPE that Rust's runtime ignores.
    let mut command = Command::new(path);
    command.arg0(argv0).args(arguments);
    if encoding.is_empty() {
        command.env_remove(TEXT_ENCODING);
    } else {
        command.env(TEXT_ENCODING, encoding);
    }
    let error = command.exec();
    let code = error.raw_os_error().unwrap_or(libc::EINVAL).to_ne_bytes();
    // SAFETY: writes the four bytes of a live buffer.
    unsafe { libc::write(REPORT_FD, code.as_ptr().cast(), code.len()) };
    std::process::exit(127);
}

/// `argv` of the step that execs `path` with `argv`; `encoding` is the child's
/// value of [`TEXT_ENCODING`].
pub(super) fn step_argv<'a>(
    program: &'a Path,
    encoding: Option<&'a OsStr>,
    path: &'a Path,
    argv: Vec<&'a OsStr>,
) -> Vec<&'a OsStr> {
    [
        program.as_os_str(),
        OsStr::new(ARGUMENT),
        encoding.unwrap_or_default(),
        path.as_os_str(),
    ]
    .into_iter()
    .chain(argv)
    .collect()
}

/// What became of a started step.
pub(super) enum Outcome {
    /// The program runs.
    Started,
    /// The program could not be exec'd.
    Failed(io::Error),
    /// The started program ended or was exec'd without taking the step: it is
    /// no longer a Made that knows it.
    NotTaken,
}

/// Wait until the step exec'd the program or ended.
pub(super) fn wait_for_exec(mut report: PipeReader) -> Outcome {
    let deadline = Instant::now() + REPORT_LIMIT;
    let mut poll = libc::pollfd {
        fd: report.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // `REACHED`, then the errno when the exec failed.
    let mut bytes = [0; 5];
    let mut length = 0;
    while length < bytes.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        // SAFETY: one initialized pollfd for the duration of the call.
        match unsafe { libc::poll(&mut poll, 1, left.as_millis() as libc::c_int) } {
            0 => return Outcome::Started,
            -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => continue,
            -1 => return Outcome::Started,
            _ => {}
        }
        match report.read(&mut bytes[length..]) {
            Ok(0) if length == 0 => return Outcome::NotTaken,
            Ok(0) => return Outcome::Started,
            Ok(read) => length += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Outcome::Started,
        }
    }
    let [_, code @ ..] = bytes;
    Outcome::Failed(io::Error::from_raw_os_error(i32::from_ne_bytes(code)))
}
