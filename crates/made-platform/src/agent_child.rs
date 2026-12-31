//! An agent's program that talks over its standard streams, and the end of
//! everything it started.

use std::io;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::process::{end_trees, is_running};

/// How long [`AgentChild::end`] waits for what it ended to be gone.
const END_WAIT: Duration = Duration::from_millis(500);

/// Set for the child, with a value of its own, and inherited by what it
/// starts.
#[cfg(unix)]
const MARK: &str = "MADE_CHAT_PROCESS";

/// A child with pipes for its input, output and errors. It leads its own
/// process group and never opens a console window.
///
/// Agents run commands in groups and sessions of their own, and a command may
/// leave a process behind that has lost its parent. On Unix those are found by
/// a variable in their environment, and by [`AgentChild::remember`] where
/// macOS hides the environment, as it does for its own programs. On Windows a
/// job holds all of them.
///
/// Dropping it ends all of them at once, unless it was let go.
pub struct AgentChild {
    child: Child,
    /// Set by [`AgentChild::let_go`].
    free: bool,
    /// What the child writes to, for who reads it after this process.
    #[cfg(unix)]
    written: Vec<std::os::fd::OwnedFd>,
    /// The descendants seen so far, each with its start.
    #[cfg(unix)]
    seen: Vec<(u32, u64)>,
    #[cfg(unix)]
    mark: Vec<u8>,
    #[cfg(windows)]
    job: Option<crate::windows::ProcessJob>,
}

/// What the child reads and writes.
pub struct AgentPipes {
    pub input: ChildStdin,
    pub output: ChildStdout,
    pub errors: ChildStderr,
}

impl AgentChild {
    /// Start `command`, whatever standard streams it names.
    ///
    /// # Errors
    ///
    /// Fails when the program cannot be started, or when Made is ending.
    pub fn spawn(command: &mut Command) -> io::Result<(Self, AgentPipes)> {
        let _starting = crate::spawning().ok_or(io::ErrorKind::Interrupted)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::own_process_group(command);
        crate::hide_console_window(command);
        #[cfg(unix)]
        let mark = {
            use std::fmt::Write as _;
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(io::Error::other)?;
            let mut value = String::new();
            for byte in nonce {
                let _ = write!(value, "{byte:02x}");
            }
            command.env(MARK, &value);
            format!("{MARK}={value}").into_bytes()
        };
        let mut child = command.spawn()?;
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let this = Self {
            free: false,
            #[cfg(unix)]
            written: Vec::new(),
            #[cfg(windows)]
            job: crate::windows::ProcessJob::assign(child.id()),
            #[cfg(unix)]
            seen: Vec::new(),
            #[cfg(unix)]
            mark,
            child,
        };
        let (Some(input), Some(output), Some(errors)) = pipes else {
            return Err(io::Error::other("a pipe of the child is missing"));
        };
        #[cfg(unix)]
        let this = {
            use std::os::fd::AsFd as _;
            let mut this = this;
            let written = [output.as_fd(), errors.as_fd()];
            for pipe in written {
                this.written.push(pipe.try_clone_to_owned()?);
            }
            this
        };
        let pipes = AgentPipes {
            input,
            output,
            errors,
        };
        Ok((this, pipes))
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// The exit status once the child has exited, reaping it; `None` while it
    /// runs.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Notes which processes are below the child now, so that they are ended
    /// with it also after they lost their parent.
    pub fn remember(&mut self) {
        #[cfg(unix)]
        {
            let start_of = crate::process::start_of;
            self.seen
                .retain(|&(pid, start)| start_of(pid) == Some(start));
            let parents = crate::process_parent_map();
            let mut tree: Vec<u32> = self.seen.iter().map(|&(pid, _)| pid).collect();
            if self.runs() {
                tree.push(self.child.id());
            }
            let known = tree.len();
            let mut next = 0;
            while let Some(&parent) = tree.get(next) {
                next += 1;
                for (&pid, &of) in &parents {
                    if of == parent && !tree.contains(&pid) {
                        tree.push(pid);
                    }
                }
            }
            let new = tree[known..].iter();
            self.seen
                .extend(new.filter_map(|&pid| Some((pid, start_of(pid)?))));
        }
    }

    /// Lets the child and what it started go on after this process, and says
    /// whether it does. An agent whose output nobody takes gives up its work,
    /// so a program of the system reads it until it ends. Windows has none
    /// that is known to do that, and its job ends the child with this process.
    pub fn let_go(&mut self) -> bool {
        #[cfg(unix)]
        if !self.free && self.runs() {
            let Some(_starting) = crate::spawning() else {
                return false;
            };
            let mut readers = Vec::new();
            for pipe in self.written.drain(..) {
                let mut reader = Command::new("/bin/cat");
                reader
                    .stdin(pipe)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .current_dir("/");
                match crate::own_process_group(&mut reader).spawn() {
                    Ok(reader) => readers.push(reader),
                    Err(_) => {
                        for reader in &mut readers {
                            crate::kill_child_and_group(reader);
                        }
                        return false;
                    }
                }
            }
            self.free = true;
            // They end with the child, and have to be collected while this
            // process still runs.
            let _ = thread::Builder::new()
                .name("made-let-go".to_owned())
                .spawn(move || {
                    for mut reader in readers {
                        let _ = reader.wait();
                    }
                });
        }
        self.free
    }

    /// Whether it was let go.
    pub fn is_free(&self) -> bool {
        self.free
    }

    /// Asks the child to end, as closing a terminal would. Windows has no such
    /// request for a program without a window.
    pub fn terminate(&mut self) {
        #[cfg(unix)]
        if self.runs() {
            if let Ok(pid) = libc::pid_t::try_from(self.child.id()) {
                // SAFETY: the child has not been reaped, so the pid is its.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
        }
    }

    /// Ends the child and everything it started by force, stopped processes
    /// included. False when one of them is still ending after half a second.
    /// One that was let go is left alone.
    pub fn end(&mut self) -> bool {
        if self.free {
            return true;
        }
        let deadline = Instant::now() + END_WAIT;
        let mut ended = Vec::new();
        loop {
            let found = self.end_now();
            ended.retain(|&pid| is_running(pid));
            if found.is_empty() && ended.is_empty() && !self.runs() {
                return true;
            }
            ended.extend(found);
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn runs(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// The processes that were still there.
    fn end_now(&mut self) -> Vec<u32> {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        // The number of a child that was reaped may be another program's.
        let mut roots = Vec::from_iter(self.runs().then(|| self.child.id()));
        #[cfg(unix)]
        {
            self.seen
                .retain(|&(pid, start)| crate::process::start_of(pid) == Some(start));
            roots.extend(self.seen.iter().map(|&(pid, _)| pid));
            roots.extend(self.marked());
            roots.sort_unstable();
            roots.dedup();
        }
        roots.retain(|&pid| is_running(pid));
        end_trees(&roots)
    }

    #[cfg(unix)]
    fn marked(&self) -> Vec<u32> {
        let own = std::process::id();
        let mut lines = crate::process::CommandLines::new();
        crate::process_parent_map()
            .into_keys()
            .filter(|&pid| pid > 1 && pid != own)
            .filter(|&pid| {
                lines.with_environment(pid).is_some_and(|text| {
                    text.split(|byte| *byte == 0)
                        .any(|part| part == self.mark.as_slice())
                })
            })
            .collect()
    }
}

impl Drop for AgentChild {
    fn drop(&mut self) {
        if self.free {
            let _ = self.child.try_wait();
            return;
        }
        self.end_now();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::{BufRead as _, BufReader, Write as _};

    const SLEEPER: &str = "agent_child::tests::sleeps";

    /// What the tests below start: not a program of the system's own.
    #[test]
    #[ignore = "waits"]
    fn sleeps() {
        thread::sleep(Duration::from_secs(60));
    }

    fn gone(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_running(pid) {
            assert!(Instant::now() < deadline, "still running");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    fn shell(script: &str) -> (AgentChild, ChildStdin, BufReader<ChildStdout>) {
        let mut command = Command::new("sh");
        command
            .args(["-c", script])
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", SLEEPER]);
        let (child, pipes) = AgentChild::spawn(&mut command).unwrap();
        (child, pipes.input, BufReader::new(pipes.output))
    }

    #[cfg(unix)]
    fn pid(output: &mut BufReader<ChildStdout>) -> u32 {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        line.trim().parse().unwrap()
    }

    #[test]
    fn dropping_ends_the_child() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--ignored", "--exact", SLEEPER]);
        let (mut child, _pipes) = AgentChild::spawn(&mut command).unwrap();
        let pid = child.id();
        assert!(child.try_wait().unwrap().is_none());
        drop(child);
        gone(pid);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_lost_its_parent_is_found_by_its_environment() {
        let (mut child, _input, mut output) =
            shell("(\"$0\" \"$@\" >/dev/null 2>&1 & echo $!); read line");
        let orphan = pid(&mut output);
        assert!(is_running(orphan));
        assert!(child.end());
        assert!(!is_running(orphan));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_process_seen_before_it_lost_its_parent_is_ended_after_the_child() {
        // Of `sleep` macOS does not tell the environment. dash complains that
        // it has no terminal, and nobody reads that here.
        let (mut child, mut input, mut output) =
            shell("sh -mc 'sleep 60 >/dev/null 2>&1 & echo $!; read line' 2>/dev/null; echo 0");
        let orphan = pid(&mut output);
        child.remember();
        input.write_all(b"\n").unwrap();
        assert_eq!(pid(&mut output), 0);
        while child.try_wait().unwrap().is_none() {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(is_running(orphan));
        assert!(child.end());
        assert!(!is_running(orphan));
    }

    #[cfg(unix)]
    #[test]
    fn the_child_is_asked_before_it_is_forced() {
        let (mut child, _input, mut output) =
            shell("trap 'echo 7; exit 3' TERM; echo 1; while :; do sleep 0.01; done");
        assert_eq!(pid(&mut output), 1);
        child.terminate();
        assert_eq!(pid(&mut output), 7);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(status.code(), Some(3));
        assert!(child.end());
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_was_let_go_finishes_although_nobody_here_reads_it() {
        let folder = tempfile::tempdir().unwrap();
        let done = folder.path().join("done");
        let mut command = Command::new("sh");
        // More than a pipe holds, so that it also has to be read.
        command
            .args([
                "-c",
                "echo 1; read line; i=0; while [ $i -lt 3000 ]; do \
                 echo 0123456789012345678901234567890123456789 || exit 1; \
                 echo 0123456789012345678901234567890123456789 >&2 || exit 1; \
                 i=$((i+1)); done; echo well > \"$0\"",
            ])
            .arg(&done);
        let (mut child, pipes) = AgentChild::spawn(&mut command).unwrap();
        let mut output = BufReader::new(pipes.output);
        assert_eq!(pid(&mut output), 1);
        let number = child.id();
        assert!(child.let_go());
        assert!(child.end(), "ending it is no longer ours");
        drop((child, output, pipes.errors));
        assert!(is_running(number));
        drop(pipes.input);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&done).is_ok_and(|text| text == "well\n") {
            assert!(Instant::now() < deadline, "it gave up");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_has_ended_cannot_be_let_go() {
        let (mut child, _input, _output) = shell("exit 0");
        while child.try_wait().unwrap().is_none() {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!child.let_go());
    }

    #[cfg(unix)]
    #[test]
    fn processes_of_others_are_left_alone() {
        let (mut other, _other_input, mut output) = shell("echo 1; read line");
        assert_eq!(pid(&mut output), 1);
        let (mut child, _input, _output) = shell("read line");
        child.remember();
        assert!(child.end());
        assert!(other.try_wait().unwrap().is_none());
    }
}
