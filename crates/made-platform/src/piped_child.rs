//! A child whose standard output and error are pipes, started either as std
//! starts it or without any terminal to ask on.

use std::io;
use std::process::{Child, Command, ExitStatus};

use crate::ChildPipe;

/// A started child, read through [`ChildPipe`]s and stopped with its process
/// group.
pub struct PipedChild {
    inner: Inner,
    /// Windows has no process groups: a child started without a terminal is
    /// put in a kill-on-close job, which [`PipedChild::kill_and_group`] ends
    /// and dropping it closes, so the programs it started end with it.
    #[cfg(windows)]
    job: Option<crate::windows::ProcessJob>,
}

enum Inner {
    Std(Child),
    #[cfg(target_os = "macos")]
    Session(crate::macos::SessionChild),
}

impl PipedChild {
    /// Start `command` as std does, with the standard streams it names.
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        command.spawn().map(|child| Self::new(Inner::Std(child)))
    }

    fn new(inner: Inner) -> Self {
        Self {
            inner,
            #[cfg(windows)]
            job: None,
        }
    }

    /// Start `command` so that it and the programs it starts cannot ask
    /// anything on a terminal: stdin is `/dev/null` (the null device),
    /// stdout and stderr are pipes, whatever `command` names. The child leads
    /// its own process group, so `command` must not be given one
    /// ([`crate::own_process_group`]).
    ///
    /// - macOS: a new session without a controlling terminal, which is also a
    ///   new process group the child leads, started with `posix_spawn` and
    ///   `POSIX_SPAWN_SETSID` (a `pre_exec` closure would make std fork, and a
    ///   forked child of a multithreaded process can trap in libSystem; see
    ///   `macos::spawn`).
    /// - Linux: the same session through `setsid` in `pre_exec`; std has no
    ///   stable setter for it, and glibc's fork has no such trap.
    /// - Windows: a hidden console (`CREATE_NO_WINDOW`), which the console
    ///   programs it starts share, so no console window ever appears, and a
    ///   kill-on-close job, so a kill reaches those programs too. A program
    ///   that reads that console still waits on it: callers must keep their
    ///   children from asking.
    pub fn spawn_without_terminal(command: &mut Command) -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::spawn_piped_in_new_session(command)
                .map(|child| Self::new(Inner::Session(child)))
        }
        #[cfg(not(target_os = "macos"))]
        {
            use std::process::Stdio;

            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;

                // SAFETY: the closure runs in the forked child before exec and
                // only calls setsid, which is async-signal-safe, allocates
                // nothing and touches no state of the parent. Its failure is
                // reported back and the spawn returns that error.
                unsafe {
                    command.pre_exec(|| {
                        if libc::setsid() < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
            }
            #[cfg(windows)]
            crate::hide_console_window(command);
            #[allow(unused_mut)]
            let mut child = Self::spawn(command)?;
            // A program the child starts before it is in the job stays outside
            // it: the window between the spawn and the assignment is short,
            // and git starts its transport later. Without a job only the child
            // itself is killed.
            #[cfg(windows)]
            {
                child.job = crate::windows::ProcessJob::assign(child.id());
            }
            Ok(child)
        }
    }

    /// The child's process id.
    pub fn id(&self) -> u32 {
        match &self.inner {
            Inner::Std(child) => child.id(),
            #[cfg(target_os = "macos")]
            Inner::Session(child) => child.id(),
        }
    }

    /// The exit status once the child has exited, reaping it; `None` while it
    /// runs.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match &mut self.inner {
            Inner::Std(child) => child.try_wait(),
            #[cfg(target_os = "macos")]
            Inner::Session(child) => child.try_wait(),
        }
    }

    /// Kill the child and the process group it leads, then reap it, as
    /// [`crate::kill_child_and_group`] does.
    pub fn kill_and_group(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        match &mut self.inner {
            Inner::Std(child) => crate::kill_child_and_group(child),
            #[cfg(target_os = "macos")]
            Inner::Session(child) => child.kill_and_group(),
        }
    }

    /// Take the child's standard output and error, each as a [`ChildPipe`];
    /// fails when either is not a pipe or was taken already.
    pub fn take_pipes(&mut self) -> io::Result<[io::Result<ChildPipe>; 2]> {
        let missing = |name: &str| io::Error::other(format!("child {name} missing"));
        match &mut self.inner {
            Inner::Std(child) => {
                let stdout = child.stdout.take().ok_or_else(|| missing("stdout"))?;
                let stderr = child.stderr.take().ok_or_else(|| missing("stderr"))?;
                Ok([ChildPipe::stdout(stdout), ChildPipe::stderr(stderr)])
            }
            #[cfg(target_os = "macos")]
            Inner::Session(child) => {
                let stdout = child.stdout.take().ok_or_else(|| missing("stdout"))?;
                let stderr = child.stderr.take().ok_or_else(|| missing("stderr"))?;
                Ok([Ok(stdout), Ok(stderr)])
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Run `script` without a terminal and return its standard output.
    fn run(script: &str) -> (Option<i32>, String) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let mut child = PipedChild::spawn_without_terminal(&mut command).unwrap();
        let [stdout, stderr] = child.take_pipes().unwrap();
        let (mut stdout, _stderr) = (stdout.unwrap(), stderr.unwrap());
        let mut output = Vec::new();
        let start = Instant::now();
        loop {
            stdout
                .read_available(|chunk| {
                    output.extend_from_slice(chunk);
                    Ok::<_, io::Error>(())
                })
                .unwrap();
            if let Some(status) = child.try_wait().unwrap() {
                if stdout.ended() {
                    return (status.code(), String::from_utf8(output).unwrap());
                }
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_child_without_terminal_leads_its_session_and_reads_nothing() {
        let (code, output) = run(
            "ps -o stat= -p $$; [ \"$(ps -o pgid= -p $$ | tr -d ' ')\" = $$ ] && echo leader; \
             (: < /dev/tty) 2>/dev/null && echo tty; read line || echo eof; exit 4",
        );
        assert_eq!(code, Some(4));
        let lines: Vec<&str> = output.lines().collect();
        assert!(lines[0].contains('s'), "a session leader: {output}");
        assert_eq!(lines[1..], ["leader", "eof"], "{output}");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A program the child started holds its output open; ending the job
    /// ends it too, so the output ends.
    #[test]
    fn a_kill_ends_the_programs_the_child_started() {
        let mut command = Command::new("cmd");
        command.args([
            "/c",
            "start",
            "/b",
            "ping",
            "-n",
            "60",
            "127.0.0.1",
            "&",
            "ping",
            "-n",
            "60",
            "127.0.0.1",
        ]);
        let mut child = PipedChild::spawn_without_terminal(&mut command).unwrap();
        assert!(child.job.is_some());
        let [stdout, _stderr] = child.take_pipes().unwrap();
        let mut stdout = stdout.unwrap();
        std::thread::sleep(Duration::from_millis(500));
        child.kill_and_group();
        let start = Instant::now();
        while !stdout.ended() {
            stdout.read_available(|_| Ok::<_, io::Error>(())).unwrap();
            assert!(start.elapsed() < Duration::from_secs(10), "still held");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
