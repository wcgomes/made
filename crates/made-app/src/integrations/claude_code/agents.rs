//! Spike: follow a Claude Code `/cd` through `claude agents --json`.
//!
//! Claude Code fires no hook for `/cd`, so the hook spool only learns the new
//! directory at the next prompt. `claude agents --json` reports every running
//! session's process id and current working directory immediately. Nothing
//! runs it on a timer: a tab with a live owned session [`trigger`]s a short
//! burst of runs ([`BURST`]) when a session starts, its user submits input,
//! its window title changes or a hook names a folder that the listing has to
//! confirm, the moments a `/cd` or an agent-view switch can happen. One app-wide worker thread does the runs (never through a shell,
//! never two at once, never two starts closer than [`MIN_RUN_GAP`], in its own
//! process group that is killed after a short timeout, when the worker is
//! stopped, or, once the run has exited, when its output is still held open;
//! on Unix what the run wrote before exiting is its listing even then, while
//! elsewhere a run whose output has not ended shortly after it exits is
//! ignored) and
//! publishes the latest snapshot; tabs match
//! it to their owned Claude Code pids. Every failure leaves the previous
//! snapshot in place, a snapshot older than a few seconds is not used, and the
//! worker stops once no burst run is pending or the app shuts down
//! ([`shutdown`]).
//!
//! A background session opened from Claude Code's agent view runs under the
//! Claude Code daemon, not under the tab, so it is never matched by pid. While
//! the tab's host session shows a live status, the tab's window title names the
//! attached session: a title that equals the `name` of exactly one background
//! entry selects that entry's directory ([`background_for_name`]). The
//! selection outlives the snapshot that made it while the title stays the
//! same; a title change detaches it.
//!
//! Each array entry is decoded on its own, so a malformed entry drops only
//! itself. Only `pid`, `cwd`, `kind` and `name` are kept; every other field is
//! discarded, and nothing is logged.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use made_platform::ChildPipe;

pub(crate) use made_remote::claude::{background_for_name, cwd_for_pid, normalize_title};
pub use made_remote::claude::{parse_agents, AgentCwd};

use crate::integrations::CLAUDE_CODE;
use crate::wake::AppWake;

/// When the runs of one burst are due, measured from its [`trigger`].
const BURST: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(700),
    Duration::from_secs(2),
];

/// Shortest time between the starts of two runs, so triggers that keep
/// arriving never run `claude` back to back.
const MIN_RUN_GAP: Duration = Duration::from_millis(500);

/// Longest a run may take before it is killed and ignored.
const RUN_TIMEOUT: Duration = Duration::from_secs(2);

/// A snapshot whose run started longer ago than this is not used.
const MAX_SNAPSHOT_AGE: Duration = Duration::from_secs(5);

/// How long the output may still take to end once the run has exited, where
/// its end of file is awaited.
const EXIT_GRACE: Duration = Duration::from_millis(200);

/// Granularity of every wait, and so of reacting to [`shutdown`].
const STEP: Duration = Duration::from_millis(10);

/// Most output bytes read from one run.
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;

/// The output of one successful run.
pub(crate) struct AgentSnapshot {
    /// When the run started: the reported directories are at least this new.
    pub started_at: Instant,
    pub entries: Vec<AgentCwd>,
}

struct Poller {
    /// When the pending runs are due, earliest first. The worker stops once it
    /// is empty.
    due: Vec<Instant>,
    /// When the latest run started.
    last_started: Option<Instant>,
    running: bool,
    worker: Option<JoinHandle<()>>,
    /// The output pipe of the latest run where its end of file is still to be
    /// waited for. No run starts before it has ended.
    reader: Option<ChildPipe>,
    snapshot: Option<Arc<AgentSnapshot>>,
    /// The window to wake when a run changes the snapshot: the one that
    /// triggered the burst. Tabs read the snapshot during a frame only.
    wake: Option<AppWake>,
}

static POLLER: Mutex<Poller> = Mutex::new(Poller {
    due: Vec::new(),
    last_started: None,
    running: false,
    worker: None,
    reader: None,
    snapshot: None,
    wake: None,
});

/// Bumped by [`shutdown`]. A worker runs only while the generation it started
/// in is current, so a shutdown stops exactly the workers started before it.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Longest [`shutdown`] waits for the stopped worker to exit.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(1);

fn poller() -> std::sync::MutexGuard<'static, Poller> {
    POLLER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the worker started in `generation` has been stopped.
fn stopped(generation: u64) -> bool {
    GENERATION.load(Ordering::Acquire) != generation
}

/// Whether `snapshot` is recent enough to be used.
fn is_fresh(snapshot: &AgentSnapshot) -> bool {
    snapshot.started_at.elapsed() <= MAX_SNAPSHOT_AGE
}

/// The latest snapshot unless it is too old. Starts nothing.
pub(crate) fn latest() -> Option<Arc<AgentSnapshot>> {
    poller()
        .snapshot
        .clone()
        .filter(|snapshot| is_fresh(snapshot))
}

/// Schedule a burst of runs for a tab with a live owned session, starting the
/// worker when it is not running. Never blocks on the command.
pub(crate) fn trigger() {
    let mut poller = poller();
    let wake = crate::wake::ambient();
    if wake.is_bound() {
        poller.wake = Some(wake);
    }
    schedule_burst(&mut poller.due, Instant::now());
    if !poller.running {
        let generation = GENERATION.load(Ordering::Acquire);
        if let Ok(worker) = thread::Builder::new()
            .name("made-claude-agents".to_owned())
            .spawn(move || work(generation))
        {
            poller.running = true;
            poller.worker = Some(worker);
        }
    }
}

/// Replace the pending runs in `due` with a burst triggered at `now`. A run
/// already due before the burst's first one is kept, so triggers that keep
/// arriving never postpone every run; runs are never stacked.
fn schedule_burst(due: &mut Vec<Instant>, now: Instant) {
    let earliest = due.first().copied();
    due.clear();
    due.extend(BURST.iter().map(|offset| now + *offset));
    if let Some(earliest) = earliest.filter(|earliest| *earliest < due[0]) {
        due.insert(0, earliest);
    }
}

/// When the next run may start: its due time, but no sooner than
/// [`MIN_RUN_GAP`] after the latest start. `None` when no run is pending.
fn next_start(due: &[Instant], last_started: Option<Instant>) -> Option<Instant> {
    let next = *due.first()?;
    Some(last_started.map_or(next, |last| next.max(last + MIN_RUN_GAP)))
}

/// Remove every run in `due` that is due at `now`; they are served by one run.
/// Returns whether any was.
fn take_due(due: &mut Vec<Instant>, now: Instant) -> bool {
    let count = due.partition_point(|at| *at <= now);
    due.drain(..count);
    count > 0
}

/// Stop the worker, killing the process group of its in-flight run, and wait
/// a bounded time for it to exit. A later [`trigger`] starts a new worker.
pub(crate) fn shutdown() {
    let worker = {
        let mut poller = poller();
        GENERATION.fetch_add(1, Ordering::AcqRel);
        poller.running = false;
        poller.due.clear();
        poller.snapshot = None;
        poller.worker.take()
    };
    let Some(worker) = worker else {
        return;
    };
    let deadline = Instant::now() + SHUTDOWN_WAIT;
    while !worker.is_finished() && Instant::now() < deadline {
        thread::sleep(STEP);
    }
    if worker.is_finished() {
        let _ = worker.join();
    }
}

/// Serve the pending burst runs, then stop. A run due while the previous run's
/// output pipe has not ended, where that is waited for, is skipped.
fn work(generation: u64) {
    let stop = || stopped(generation);
    loop {
        let run = {
            let mut poller = poller();
            if stop() {
                return;
            }
            let Some(next) = next_start(&poller.due, poller.last_started) else {
                poller.running = false;
                return;
            };
            let now = Instant::now();
            if next > now {
                Err(next - now)
            } else {
                take_due(&mut poller.due, now);
                let idle = poller.reader.as_mut().is_none_or(reader_ended);
                if idle {
                    poller.last_started = Some(now);
                }
                Ok(idle.then_some(now))
            }
        };
        match run {
            // A newer trigger may move the next run earlier: wait in steps.
            Err(wait) => pause(wait.min(STEP), &stop),
            Ok(None) => {}
            Ok(Some(started_at)) => {
                let mut reader = None;
                let entries = run_agents(&mut reader, &stop);
                // The window is woken after the lock is released: a tab reads
                // the snapshot only in a frame, and the run ended after the
                // output that triggered it.
                let (keep, wake) = {
                    let mut poller = poller();
                    let before = poller.snapshot.clone();
                    let keep = publish(&mut poller, &stop, reader, entries, started_at);
                    let changed =
                        keep && snapshot_changed(before.as_deref(), poller.snapshot.as_deref());
                    (keep, changed.then(|| poller.wake.clone()).flatten())
                };
                if let Some(wake) = wake {
                    wake.wake();
                }
                if !keep {
                    return;
                }
            }
        }
    }
}

/// Record a finished run in `poller`, unless the worker was stopped meanwhile:
/// a stopped worker leaves the state of a newer one alone. Returns whether the
/// worker keeps running.
fn publish(
    poller: &mut Poller,
    stop: &dyn Fn() -> bool,
    reader: Option<ChildPipe>,
    entries: Option<Vec<AgentCwd>>,
    started_at: Instant,
) -> bool {
    if stop() {
        return false;
    }
    poller.reader = reader;
    if let Some(entries) = entries {
        poller.snapshot = Some(Arc::new(AgentSnapshot {
            started_at,
            entries,
        }));
    }
    true
}

/// Whether a tab that applied `before` has something new in `after`: any
/// later run, even with the same entries, since a listing counts only if its
/// run started after the session's last hook-driven move.
fn snapshot_changed(before: Option<&AgentSnapshot>, after: Option<&AgentSnapshot>) -> bool {
    match (before, after) {
        (_, None) => false,
        (Some(before), Some(after)) => before.started_at != after.started_at,
        (None, Some(_)) => true,
    }
}

/// Sleep for `duration`, or until `stop` answers yes.
fn pause(duration: Duration, stop: &dyn Fn() -> bool) {
    let until = Instant::now() + duration;
    while !stop() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        thread::sleep(left.min(STEP));
    }
}

/// Whether a previous run's output pipe has ended; what it still delivers is
/// dropped.
fn reader_ended(pipe: &mut ChildPipe) -> bool {
    pipe.read_available(|_| Ok::<_, io::Error>(()))
        .map_or(true, |_| pipe.ended())
}

/// Run `<absolute claude> agents --json` once, without a shell. `reader`
/// receives the run's output pipe if it is still to be waited for.
fn run_agents(reader: &mut Option<ChildPipe>, stop: &dyn Fn() -> bool) -> Option<Vec<AgentCwd>> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let program = made_platform::find_executable_on_path(
        OsStr::new(CLAUDE_CODE.descriptor().program),
        &path,
    )?;
    let bytes = run_with_timeout(&program, &["agents", "--json"], RUN_TIMEOUT, reader, stop)?;
    parse_agents(&bytes)
}

/// Whether a process of `program` has the session `id` open, or the program
/// does not say.
pub(super) fn has_open(program: &Path, id: &str) -> bool {
    let args = ["agents", "--json"];
    run_with_timeout(program, &args, RUN_TIMEOUT, &mut None, &|| false)
        .is_none_or(|listed| String::from_utf8_lossy(&listed).contains(id))
}

/// Standard output of a successful run of `program`, or `None` when it fails
/// to start, exits unsuccessfully, outlives `timeout` or `stop` answers yes.
/// The run leads its own process group: on timeout or stop the group is killed
/// with the run, and when the output pipe is still held open after the run
/// exits, what is left of the group is killed. What the run wrote before it
/// exited is its whole output, held pipe or not; only where the end of file is
/// awaited (see [`ChildPipe`]) an output not complete shortly after the exit is
/// dropped. `reader` receives the output pipe when it is still to be waited
/// for, which is the case only there; it may outlive the call.
fn run_with_timeout(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    reader: &mut Option<ChildPipe>,
    stop: &dyn Fn() -> bool,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    made_platform::own_process_group(&mut command);
    made_platform::hide_console_window(&mut command);
    let mut child = command.spawn().ok()?;
    let pipe = child
        .stdout
        .take()
        .and_then(|stdout| ChildPipe::stdout(stdout).ok());
    let Some(pipe) = pipe else {
        made_platform::kill_child_and_group(&mut child);
        return None;
    };
    let mut output = Output {
        pipe: Some(pipe),
        bytes: Vec::new(),
    };
    let status = loop {
        if stop() {
            break None;
        }
        let Ok(progressed) = output.read_available() else {
            break None;
        };
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                if !progressed {
                    output.wait_readable(STEP);
                }
            }
            _ => break None,
        }
    };
    let Some(status) = status else {
        made_platform::kill_child_and_group(&mut child);
        *reader = output.unfinished();
        return None;
    };
    // Everything the run wrote before it exited is in the pipe by now. Take it
    // without waiting for an end of file where that is not needed: a process
    // left behind holds the pipe open.
    let grace = Instant::now() + EXIT_GRACE;
    let read = loop {
        match output.read_available() {
            Ok(_) if output.settled() || Instant::now() >= grace => break true,
            Ok(_) => output.wait_readable(STEP),
            Err(_) => break false,
        }
    };
    if output.open() {
        made_platform::kill_reaped_child_group(child.id());
    }
    let complete = read && output.settled() && status.success();
    *reader = output.unfinished();
    complete.then_some(output.bytes)
}

/// The standard output of one run, read by the polling loop of
/// [`run_with_timeout`]: at most `MAX_OUTPUT_BYTES`, after which the pipe is
/// closed so that the run is stopped by a broken pipe.
struct Output {
    pipe: Option<ChildPipe>,
    bytes: Vec<u8>,
}

impl Output {
    /// Take what the pipe holds now. Returns whether anything was read.
    fn read_available(&mut self) -> io::Result<bool> {
        let Some(pipe) = self.pipe.as_mut() else {
            return Ok(false);
        };
        let bytes = &mut self.bytes;
        let mut full = false;
        let read = pipe.read_available(|chunk| {
            let room = MAX_OUTPUT_BYTES as usize - bytes.len();
            bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
            full = bytes.len() as u64 >= MAX_OUTPUT_BYTES;
            if full {
                Err(io::Error::other("output limit"))
            } else {
                Ok(())
            }
        });
        if full {
            self.pipe = None;
            return Ok(true);
        }
        read
    }

    /// Whether the output is complete once the run has exited.
    fn settled(&self) -> bool {
        self.pipe.as_ref().is_none_or(ChildPipe::settled)
    }

    /// Whether the end of file was not reached and the pipe is still open.
    fn open(&self) -> bool {
        self.pipe.as_ref().is_some_and(|pipe| !pipe.ended())
    }

    fn wait_readable(&self, timeout: Duration) {
        let pipes: Vec<_> = self.pipe.iter().collect();
        ChildPipe::wait_readable(&pipes, timeout);
    }

    /// The pipe, if its end of file is still to be waited for.
    fn unfinished(&mut self) -> Option<ChildPipe> {
        self.pipe.take().filter(|pipe| !pipe.settled())
    }
}

#[cfg(test)]
mod tests {
    use super::super::follow::{ClaudeTab, HookStatus, Record};
    use super::*;
    use made_remote::claude::{SessionFolder, ASKED_AGAIN, LISTING_WAIT};

    const OUTPUT: &str = r#"[
        {"id":"b1","pid":4101,"cwd":"/work/background","kind":"background",
         "name":"n","sessionId":"s1","startedAt":1,"state":"x","status":"idle"},
        {"pid":4202,"cwd":"/work/after-cd","kind":"interactive","name":"n",
         "sessionId":"s2","startedAt":2,"status":"idle"},
        {"pid":4303,"kind":"interactive","sessionId":"s3"},
        {"cwd":"/work/no-pid","kind":"interactive","sessionId":"s4"}
    ]"#;

    #[test]
    fn parses_agents_and_matches_an_interactive_pid() {
        let entries = parse_agents(OUTPUT.as_bytes()).expect("a JSON array");
        assert_eq!(
            entries,
            vec![
                // Only a background session keeps its identifier.
                AgentCwd {
                    session_id: "s1".to_owned(),
                    ..background(4101, "/work/background", "n")
                },
                interactive(4202, "/work/after-cd"),
            ]
        );
        assert_eq!(cwd_for_pid(&entries, 4202), Some("/work/after-cd"));
        // A background session never matches, nor does a pid with no cwd.
        assert_eq!(cwd_for_pid(&entries, 4101), None);
        assert_eq!(cwd_for_pid(&entries, 4303), None);
        assert_eq!(cwd_for_pid(&entries, 9999), None);
    }

    /// Runs the real `claude agents --json`: `cargo test -- --ignored
    /// real_claude_agents`. Prints only pids.
    #[test]
    #[ignore = "needs claude on PATH"]
    fn real_claude_agents_output_parses() {
        let entries =
            run_agents(&mut None, &|| false).expect("claude agents --json ran and parsed");
        let pids: Vec<u32> = entries.iter().map(|entry| entry.pid).collect();
        eprintln!("agent pids: {pids:?}");
        assert!(entries.iter().all(|entry| !entry.cwd.is_empty()));
    }

    /// A script that first records its pid (its process group id), then
    /// leaves a background process holding its output open, marks that with a
    /// `.ready` file beside the pid file, and runs `tail`.
    #[cfg(unix)]
    fn group_script(temp: &Path, tail: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let program = temp.join("run");
        let pid_file = temp.join("pgid");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\necho $$ > '{pid}.tmp'\nmv '{pid}.tmp' '{pid}'\nsleep 30 &\n: > '{pid}.ready'\n{tail}\n",
                pid = pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        (program, pid_file)
    }

    /// Wait for the run's process group to be empty. Returns whether it is.
    #[cfg(unix)]
    fn group_gone(pid_file: &Path) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !pid_file.exists() && Instant::now() < deadline {
            thread::sleep(STEP);
        }
        let pgid = std::fs::read_to_string(pid_file).expect("the run recorded its pid");
        let group_alive = || {
            Command::new("/bin/sh")
                .args(["-c", "kill -0 -- -\"$1\"", "sh", pgid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        while group_alive() && Instant::now() < deadline {
            thread::sleep(STEP);
        }
        !group_alive()
    }

    #[cfg(unix)]
    #[test]
    fn a_timed_out_run_is_killed_with_its_whole_process_group() {
        let temp = tempfile::tempdir().unwrap();
        let (program, pid_file) = group_script(temp.path(), "sleep 30");
        let mut reader = None;
        let output = run_with_timeout(&program, &[], Duration::from_secs(3), &mut reader, &|| {
            false
        });
        assert_eq!(output, None);
        assert!(reader.is_none(), "no reader is left to wait for");
        assert!(group_gone(&pid_file));
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_run_is_killed_with_its_whole_process_group() {
        let temp = tempfile::tempdir().unwrap();
        let (program, pid_file) = group_script(temp.path(), "sleep 30");
        // Stop once the background process exists, not while it is forked.
        let ready = pid_file.with_extension("ready");
        let started = Instant::now();
        let mut reader = None;
        let output = run_with_timeout(&program, &[], Duration::from_secs(60), &mut reader, &|| {
            ready.exists()
        });
        assert_eq!(output, None);
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(reader.is_none(), "no reader is left to wait for");
        assert!(group_gone(&pid_file));
    }

    #[cfg(unix)]
    #[test]
    fn output_held_open_after_the_run_exits_is_kept_and_kills_the_rest_of_its_group() {
        let temp = tempfile::tempdir().unwrap();
        let (program, pid_file) = group_script(temp.path(), "printf '[]'\nexit 0");
        let mut reader = None;
        let output = run_with_timeout(&program, &[], Duration::from_secs(30), &mut reader, &|| {
            false
        });
        assert_eq!(output.as_deref(), Some(&b"[]"[..]));
        assert!(reader.is_none(), "no reader is left to wait for");
        assert!(group_gone(&pid_file));
    }

    /// Kills the holder the script recorded in `holder`, passing or not.
    #[cfg(unix)]
    struct Holder(std::path::PathBuf);

    #[cfg(unix)]
    impl Drop for Holder {
        fn drop(&mut self) {
            if let Some(pid) = holder_alive(&self.0) {
                let _ = Command::new("kill").arg(pid).status();
            }
        }
    }

    /// The pid recorded in `holder`, if that process still runs.
    #[cfg(unix)]
    fn holder_alive(holder: &Path) -> Option<String> {
        let pid = std::fs::read_to_string(holder).ok()?.trim().to_owned();
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&output.stdout);
        (!state.trim().is_empty() && !state.trim().starts_with('Z')).then_some(pid)
    }

    #[cfg(unix)]
    #[test]
    fn output_held_open_by_a_process_in_another_group_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("run");
        let holder = temp.path().join("holder");
        let fifo = temp.path().join("left-the-group");
        // The script waits on the fifo until the holder has left the group: it
        // opens the fifo for writing and keeps it only up to the `exec`.
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\nmkfifo '{fifo}'\n\
                 perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); exec \"sleep\", \"30\"' '{fifo}' &\n\
                 echo $! > '{holder}'\nread _ < '{fifo}'\nprintf '[]'\n",
                fifo = fifo.display(),
                holder = holder.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _holder = Holder(holder.clone());
        let mut reader = None;
        let output = run_with_timeout(&program, &[], Duration::from_secs(30), &mut reader, &|| {
            false
        });
        assert_eq!(output.as_deref(), Some(&b"[]"[..]));
        assert!(reader.is_none(), "no reader is left to wait for");
        assert!(
            holder_alive(&holder).is_some(),
            "the holder is out of the group's reach"
        );
    }

    #[cfg(unix)]
    #[test]
    fn output_is_kept_up_to_the_limit_and_cut_beyond_it() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let limit = MAX_OUTPUT_BYTES as usize;
        for (extra, label) in [(0, "at the limit"), (1, "beyond the limit")] {
            let program = temp.path().join(format!("big-{extra}"));
            std::fs::write(
                &program,
                format!(
                    "#!/bin/sh\ntrap '' PIPE\nhead -c {} /dev/zero\nexit 0\n",
                    limit + extra
                ),
            )
            .unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut reader = None;
            let output =
                run_with_timeout(&program, &[], Duration::from_secs(30), &mut reader, &|| {
                    false
                });
            assert_eq!(output.map(|bytes| bytes.len()), Some(limit), "{label}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn output_is_read_shortly_after_the_run_exits() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("quick");
        std::fs::write(&program, "#!/bin/sh\nprintf '[]'\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut reader = None;
        let output = run_with_timeout(&program, &[], RUN_TIMEOUT, &mut reader, &|| false);
        assert_eq!(output.as_deref(), Some(&b"[]"[..]));
    }

    #[cfg(unix)]
    #[test]
    fn a_session_is_open_when_it_is_listed_or_nothing_is_said() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("claude");
        for (tail, id, open) in [
            ("printf '[{\"sessionId\":\"s1\"}]'", "s1", true),
            ("printf '[{\"sessionId\":\"s1\"}]'", "s2", false),
            ("printf '[]'", "s1", false),
            ("exit 1", "s1", true),
        ] {
            std::fs::write(&program, format!("#!/bin/sh\n{tail}\n")).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(has_open(&program, id), open, "{tail}, {id}");
        }
        assert!(has_open(&temp.path().join("none"), "s1"));
    }

    #[test]
    fn a_snapshot_older_than_the_limit_is_not_used() {
        let snapshot = |age: Duration| AgentSnapshot {
            started_at: Instant::now()
                .checked_sub(age)
                .expect("the clock has run long enough"),
            entries: Vec::new(),
        };
        assert!(is_fresh(&snapshot(Duration::ZERO)));
        assert!(is_fresh(&snapshot(
            MAX_SNAPSHOT_AGE - Duration::from_millis(500)
        )));
        assert!(!is_fresh(&snapshot(
            MAX_SNAPSHOT_AGE + Duration::from_secs(1)
        )));
    }

    #[test]
    fn shutdown_stops_earlier_workers_only_and_may_run_concurrently() {
        let before = GENERATION.load(Ordering::Acquire);
        let shutdowns: Vec<_> = (0..4).map(|_| thread::spawn(shutdown)).collect();
        for handle in shutdowns {
            handle.join().unwrap();
        }
        // Other tests may shut down concurrently too: only the stop of the
        // earlier generation is certain.
        assert!(stopped(before), "a worker started before is stopped");
    }

    #[test]
    fn a_stopped_worker_leaves_the_poller_state_alone() {
        let mut poller = Poller {
            due: Vec::new(),
            last_started: None,
            running: true,
            worker: None,
            reader: None,
            snapshot: None,
            wake: None,
        };
        // The output pipe of a child that printed a few bytes and exited.
        let pipe = || {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--list", "--exact", "no_such_test"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let pipe = ChildPipe::stdout(child.stdout.take().unwrap()).unwrap();
            child.wait().unwrap();
            pipe
        };
        let entries = || Some(vec![interactive(1, "/work")]);
        assert!(!publish(
            &mut poller,
            &|| true,
            Some(pipe()),
            entries(),
            Instant::now()
        ));
        assert!(poller.reader.is_none() && poller.snapshot.is_none());
        assert!(publish(
            &mut poller,
            &|| false,
            Some(pipe()),
            entries(),
            Instant::now()
        ));
        assert!(poller.reader.is_some() && poller.snapshot.is_some());
    }

    fn interactive(pid: u32, cwd: &str) -> AgentCwd {
        AgentCwd {
            pid,
            cwd: cwd.to_owned(),
            background: false,
            name: String::new(),
            session_id: String::new(),
        }
    }

    fn background(pid: u32, cwd: &str, name: &str) -> AgentCwd {
        AgentCwd {
            pid,
            cwd: cwd.to_owned(),
            background: true,
            name: normalize_title(name),
            session_id: String::new(),
        }
    }

    /// The background directory a raw window title selects.
    fn for_title<'a>(entries: &'a [AgentCwd], title: &str) -> Option<&'a str> {
        background_for_name(entries, &normalize_title(title)).map(|entry| entry.cwd.as_str())
    }

    #[test]
    fn a_title_selects_exactly_one_background_session() {
        let entries = vec![
            background(90172, "/work/spec", "Spec grok-native-hook pendências"),
            background(90173, "/work/other", "Other task"),
        ];
        assert_eq!(
            for_title(&entries, "Spec grok-native-hook pendências"),
            Some("/work/spec")
        );
    }

    #[test]
    fn a_glyph_prefixed_title_matches_its_session() {
        let entries = vec![background(90172, "/work/spec", "Spec task")];
        for title in [
            "✳ Spec task",
            "⠂ Spec task",
            "✻  Spec task  ",
            " · Spec task",
        ] {
            assert_eq!(for_title(&entries, title), Some("/work/spec"), "{title}");
        }
    }

    #[test]
    fn a_title_that_names_no_background_session_matches_nothing() {
        let entries = vec![background(90172, "/work/spec", "Spec task")];
        assert_eq!(for_title(&entries, "Claude Code"), None);
        assert_eq!(for_title(&entries, "Spec"), None);
        assert_eq!(for_title(&entries, "✳ "), None);
        assert_eq!(for_title(&[], "Spec task"), None);
    }

    #[test]
    fn duplicate_background_names_match_nothing() {
        let entries = vec![
            background(1, "/work/a", "Same name"),
            background(2, "/work/b", "Same name"),
        ];
        assert_eq!(for_title(&entries, "Same name"), None);
    }

    #[test]
    fn an_interactive_session_with_the_same_name_is_ignored() {
        // The parser keeps no name for an interactive session.
        let parsed =
            parse_agents(br#"[{"pid":1,"cwd":"/work/a","kind":"interactive","name":"Shared"}]"#)
                .unwrap();
        assert_eq!(for_title(&parsed, "Shared"), None);
        let both = vec![parsed[0].clone(), background(2, "/work/b", "Shared")];
        assert_eq!(for_title(&both, "Shared"), Some("/work/b"));
        // A background entry never matches by pid.
        assert_eq!(cwd_for_pid(&both, 2), None);
    }

    #[test]
    fn the_attached_background_directory_falls_back_when_the_title_changes() {
        use made_terminal::{ProtocolApp, ProtocolEvent, ProtocolState};
        let pid = 4202;
        let alive = |candidate: u32| (candidate == pid).then_some(1);
        let mut tab = ClaudeTab::new(pid, true);
        tab.ingest(
            vec![Record {
                session_id: "host".to_owned(),
                cwd: "/work/host".to_owned(),
                event: "SessionStart".to_owned(),
                status: Some(HookStatus::Idle),
                title: String::new(),
                pids: vec![pid],
            }],
            alive,
        );
        let entries = vec![
            interactive(pid, "/work/host"),
            background(90172, "/work/spec", "Spec task"),
        ];

        // Without a live status the title is neither compared nor kept.
        assert!(!tab.apply_attached_title(Some(&entries), Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/host"));

        // Once trusted, the title counts as changed.
        tab.note_protocol(ProtocolEvent::Status {
            app: ProtocolApp::ClaudeCode,
            state: ProtocolState::Working,
            title: None,
        });
        assert!(tab.apply_attached_title(Some(&entries), Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/spec"));

        // The title changes: the host session's directory applies again.
        assert!(tab.apply_attached_title(Some(&entries), Some("✳ Claude Code")));
        assert_eq!(tab.directory().as_deref(), Some("/work/host"));
    }

    #[test]
    fn the_shown_conversation_follows_the_user_and_the_agent_view() {
        use made_terminal::{ProtocolApp, ProtocolEvent, ProtocolState};
        let (outer, inner) = (4200, 4300);
        let parent_of = |pid: u32| match pid {
            4300 => Some(4200),
            4200 => Some(1),
            _ => None,
        };
        let mut tab = ClaudeTab::new(outer, true);
        let send = |tab: &mut ClaudeTab, id: &str, event: &str, pids: &[u32]| {
            let record = Record {
                session_id: id.to_owned(),
                cwd: "/work".to_owned(),
                event: event.to_owned(),
                status: Some(HookStatus::Working),
                title: String::new(),
                pids: pids.to_vec(),
            };
            tab.ingest(vec![record], parent_of);
        };
        send(&mut tab, "host", "SessionStart", &[outer]);
        tab.note_submitted(Some(Instant::now()));
        send(&mut tab, "host", "UserPromptSubmit", &[outer]);
        // A nested `claude -p`, or a spare session of the daemon.
        send(&mut tab, "inner", "SessionStart", &[inner, outer]);
        send(&mut tab, "inner", "UserPromptSubmit", &[inner, outer]);
        assert_eq!(tab.displayed_session_id(), Some("host"));
        // The conversation goes on in the daemon: the user's next prompt runs there.
        tab.note_submitted(Some(Instant::now()));
        send(&mut tab, "inner", "UserPromptSubmit", &[inner, outer]);
        assert_eq!(tab.displayed_session_id(), Some("inner"));
        assert_eq!(tab.session_id(), Some("host"));

        let listed = |name: &str, id: &str| AgentCwd {
            session_id: id.to_owned(),
            ..background(90172, "/work/spec", name)
        };
        let entries = [
            listed("One", "one"),
            listed("Two", "two"),
            listed("Same", "x"),
            listed("Same", "y"),
        ];
        tab.apply_attached_title(Some(&entries), Some("One"));
        assert_eq!(tab.displayed_session_id(), Some("inner"), "no live status");
        tab.note_protocol(ProtocolEvent::Status {
            app: ProtocolApp::ClaudeCode,
            state: ProtocolState::Working,
            title: None,
        });
        for (title, shown) in [("One", "one"), ("Two", "two"), ("Same", "inner")] {
            tab.apply_attached_title(Some(&entries), Some(title));
            assert_eq!(tab.displayed_session_id(), Some(shown), "{title}");
        }
    }

    #[test]
    fn an_attached_selection_outlives_its_listing_until_the_title_changes() {
        use made_terminal::{ProtocolApp, ProtocolEvent, ProtocolState};
        let pid = 4202;
        let alive = |candidate: u32| (candidate == pid).then_some(1);
        let mut tab = ClaudeTab::new(pid, true);
        tab.ingest(
            vec![Record {
                session_id: "host".to_owned(),
                cwd: "/work/host".to_owned(),
                event: "SessionStart".to_owned(),
                status: Some(HookStatus::Idle),
                title: String::new(),
                pids: vec![pid],
            }],
            alive,
        );
        tab.note_protocol(ProtocolEvent::Status {
            app: ProtocolApp::ClaudeCode,
            state: ProtocolState::Working,
            title: None,
        });
        let entries = vec![
            interactive(pid, "/work/host"),
            background(90172, "/work/spec", "Spec task"),
        ];

        // A new title with no fresh listing selects nothing yet.
        assert!(tab.apply_attached_title(None, Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/host"));
        assert!(!tab.apply_attached_title(Some(&entries), Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/spec"));

        // The listing goes stale: the same title (a spinner frame is the same
        // title) keeps the selection.
        for title in ["✳ Spec task", "⠂ Spec task", "✳ Spec task"] {
            assert!(!tab.apply_attached_title(None, Some(title)), "{title}");
            assert_eq!(tab.directory().as_deref(), Some("/work/spec"));
        }

        // A protocol clear drops the selection; once the status is live
        // again the title counts as changed, so a burst lists it again.
        tab.note_protocol(ProtocolEvent::Clear {
            app: Some(ProtocolApp::ClaudeCode),
        });
        assert!(!tab.apply_attached_title(None, Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/host"));
        tab.note_protocol(ProtocolEvent::Status {
            app: ProtocolApp::ClaudeCode,
            state: ProtocolState::Idle,
            title: None,
        });
        assert!(tab.apply_attached_title(None, Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/host"));
        assert!(!tab.apply_attached_title(Some(&entries), Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/spec"));

        // A title change detaches at once, before any listing.
        assert!(tab.apply_attached_title(None, Some("✳ Claude Code")));
        assert_eq!(tab.directory().as_deref(), Some("/work/host"));
        // Coming back needs a listing again.
        assert!(tab.apply_attached_title(None, Some("✳ Spec task")));
        assert_eq!(tab.directory().as_deref(), Some("/work/host"));
    }

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn a_trigger_schedules_one_short_burst() {
        let start = Instant::now();
        let mut due = Vec::new();
        schedule_burst(&mut due, start);
        assert_eq!(due, vec![at(start, 200), at(start, 700), at(start, 2000)]);

        assert!(!take_due(&mut due, at(start, 199)));
        assert!(take_due(&mut due, at(start, 200)));
        assert!(!take_due(&mut due, at(start, 699)));
        // Runs that fell due together are served by one run.
        assert!(take_due(&mut due, at(start, 5000)));
        assert!(due.is_empty(), "the burst is over");
        assert!(!take_due(&mut due, at(start, 9000)));
    }

    #[test]
    fn a_new_trigger_restarts_the_burst_without_stacking_runs() {
        let start = Instant::now();
        let mut due = Vec::new();
        schedule_burst(&mut due, start);
        assert!(take_due(&mut due, at(start, 200)));
        assert!(take_due(&mut due, at(start, 700)));

        // Mid-burst: the burst restarts from the new trigger, dropping the run
        // still pending at 2 s.
        schedule_burst(&mut due, at(start, 1000));
        assert_eq!(due, vec![at(start, 1200), at(start, 1700), at(start, 3000)]);

        // Triggers that keep coming never postpone the run already due first.
        schedule_burst(&mut due, at(start, 1100));
        schedule_burst(&mut due, at(start, 1150));
        assert_eq!(
            due,
            vec![
                at(start, 1200),
                at(start, 1350),
                at(start, 1850),
                at(start, 3150)
            ]
        );
    }

    #[test]
    fn run_starts_keep_a_minimum_gap() {
        let start = Instant::now();
        assert_eq!(next_start(&[], Some(start)), None);
        assert_eq!(next_start(&[at(start, 200)], None), Some(at(start, 200)));
        // A run due 200 ms after the latest start waits for the gap.
        assert_eq!(
            next_start(&[at(start, 200)], Some(start)),
            Some(at(start, 500))
        );
        // A burst's own runs are already far enough apart.
        assert_eq!(
            next_start(&[at(start, 700)], Some(at(start, 200))),
            Some(at(start, 700))
        );
    }

    #[test]
    fn rejects_output_that_is_not_an_agent_array() {
        assert_eq!(parse_agents(b""), None);
        assert_eq!(parse_agents(b"{\"pid\":1}"), None);
        assert_eq!(parse_agents(b"[]"), Some(Vec::new()));
    }

    #[test]
    fn a_malformed_entry_drops_only_itself() {
        let parsed = parse_agents(
            br#"[{"pid":"x","cwd":"/work/bad"},7,{"pid":1,"cwd":["/work/bad"]},
                {"pid":4202,"cwd":"/work/good","kind":"interactive"}]"#,
        );
        assert_eq!(parsed, Some(vec![interactive(4202, "/work/good")]));
    }

    #[test]
    fn debug_output_leaves_out_the_directory_and_name() {
        let shown = format!("{:?}", background(7, "/work/secret-dir", "Secret name"));
        assert!(shown.contains('7'), "{shown}");
        assert!(
            !shown.contains("secret-dir") && !shown.contains("Secret"),
            "{shown}"
        );
    }

    /// A tab owning pid 4202 and a hook record builder for its session.
    fn hooked_tab() -> (
        ClaudeTab,
        impl Fn(&str) -> Record,
        impl Fn(u32) -> Option<u32>,
    ) {
        let pid = 4202;
        let record = move |cwd: &str| Record {
            session_id: "s2".to_owned(),
            cwd: cwd.to_owned(),
            event: "UserPromptSubmit".to_owned(),
            status: Some(HookStatus::Working),
            title: String::new(),
            pids: vec![pid],
        };
        let alive = move |candidate: u32| (candidate == pid).then_some(1);
        (ClaudeTab::new(pid, true), record, alive)
    }

    /// An instant strictly after every earlier one in the test.
    fn later() -> Instant {
        thread::sleep(Duration::from_millis(2));
        Instant::now()
    }

    #[test]
    fn a_listing_from_before_the_hook_change_does_not_apply() {
        let (mut tab, record, alive) = hooked_tab();
        let before_hook = Instant::now();
        thread::sleep(Duration::from_millis(2));
        tab.ingest(vec![record("/work/start")], alive);
        tab.apply_agent_cwds(&[interactive(4202, "/work/after-cd")], before_hook);
        assert_eq!(tab.directory().as_deref(), Some("/work/start"));
    }

    /// A command's `cd` changes the folder that hooks name and not the
    /// session's, and no hook may tell of the way back.
    #[test]
    fn a_folder_in_which_only_a_command_ran_never_shows() {
        let (mut tab, record, alive) = hooked_tab();
        let listing = [interactive(4202, "/work/root")];
        tab.ingest(vec![record("/work/root")], &alive);
        assert!(!tab.take_wants_listing(), "the first folder counts at once");

        tab.ingest(vec![record("/work/root/sub")], &alive);
        assert!(tab.take_wants_listing());
        assert_eq!(tab.directory().as_deref(), Some("/work/root"));
        tab.apply_agent_cwds(&listing, later());
        assert_eq!(tab.directory().as_deref(), Some("/work/root"));
        assert_eq!(tab.accept_unlisted(later() + LISTING_WAIT), None);
        assert_eq!(tab.directory().as_deref(), Some("/work/root"));

        // The listing has answered for it: later records do not ask again.
        for cwd in ["/work/root/sub", "/work/root", "/work/root/sub"] {
            tab.ingest(vec![record(cwd)], &alive);
            assert!(!tab.take_wants_listing(), "{cwd}");
            assert_eq!(tab.directory().as_deref(), Some("/work/root"));
        }
    }

    /// Claude Code tells nothing of some moves, so a folder in which only a
    /// command ran may be the session's later.
    #[test]
    fn a_refused_folder_is_asked_about_again_after_a_while() {
        let mut folder = SessionFolder::default();
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        folder.reported("/r", start);
        for (second, command) in [(1, "/r/a"), (3, "/r/b")] {
            assert!(folder.reported(command, at(second)));
            assert!(!folder.listed("/r", at(second + 1)));
        }
        // Commands that go back and forth start nothing.
        for command in ["/r/a", "/r/b", "/r/a", "/r/b"] {
            assert!(!folder.reported(command, at(5)));
        }
        // Without an answer the earlier one stands.
        let late = at(1) + ASKED_AGAIN;
        assert!(folder.reported("/r/a", late));
        assert!(!folder.unlisted(late + LISTING_WAIT, true));
        assert!(!folder.reported("/r/a", late + LISTING_WAIT));
        assert_eq!(folder.current(), Some(&"/r"));
        // The session is there now.
        let later = late + ASKED_AGAIN;
        assert!(folder.reported("/r/a", later));
        assert!(folder.listed("/r/a", later + Duration::from_secs(1)));
        assert_eq!(folder.current(), Some(&"/r/a"));
    }

    #[test]
    fn a_listing_under_way_when_the_wait_ends_still_decides() {
        let mut folder = SessionFolder::default();
        let start = Instant::now();
        let at = |millis: u64| start + Duration::from_millis(millis);
        folder.reported("/r", start);
        assert!(folder.reported("/r/sub", at(100)));
        assert!(!folder.unlisted(at(3000), true));
        assert!(folder.unlisted(at(3100), true));
        assert!(folder.settles(at(3200)) && !folder.settles(at(60_000)));
        assert_eq!(folder.current(), Some(&"/r/sub"));
        assert!(!folder.listed("/r", at(50)), "from before the question");
        assert!(folder.listed("/r", at(2300)));
        assert_eq!(folder.current(), Some(&"/r"));
    }

    /// A new conversation in the same process, as after `/clear`, is where
    /// the listing says and not where the last command was.
    #[test]
    fn a_new_session_id_keeps_the_folder_until_the_listing_decides() {
        let (mut tab, record, alive) = hooked_tab();
        tab.ingest(vec![record("/work/root")], &alive);
        for (id, ends) in [("s3", false), ("s4", true)] {
            if ends {
                let mut end = record("/work/root/sub");
                end.session_id = "s3".into();
                end.status = Some(HookStatus::Ended);
                tab.ingest(vec![end], &alive);
            }
            let mut new = record(&format!("/work/root/{id}"));
            new.session_id = id.into();
            tab.ingest(vec![new], &alive);
            assert!(tab.take_wants_listing(), "{id}");
            assert_eq!(tab.directory().as_deref(), Some("/work/root"));
            tab.apply_agent_cwds(&[interactive(4202, "/work/root")], later());
            assert_eq!(tab.directory().as_deref(), Some("/work/root"));
        }
    }

    #[test]
    fn a_folder_the_session_left_before_the_listing_is_forgotten() {
        let (mut tab, record, alive) = hooked_tab();
        tab.ingest(vec![record("/work/root"), record("/work/root/sub")], &alive);
        tab.ingest(vec![record("/work/root")], &alive);
        assert_eq!(tab.accept_unlisted(later() + LISTING_WAIT), None);
        assert_eq!(tab.directory().as_deref(), Some("/work/root"));
    }

    #[test]
    fn a_session_that_moved_is_followed_once_the_listing_confirms_it() {
        let (mut tab, record, alive) = hooked_tab();
        tab.ingest(vec![record("/work/start")], &alive);
        let in_flight = later();
        thread::sleep(Duration::from_millis(2));
        tab.ingest(vec![record("/work/tree")], &alive);
        // A run from before the record knows nothing of it.
        tab.apply_agent_cwds(&[interactive(4202, "/work/start")], in_flight);
        assert!(tab.accept_unlisted(Instant::now()).is_some(), "it waits");
        assert_eq!(tab.directory().as_deref(), Some("/work/start"));
        tab.apply_agent_cwds(&[interactive(4202, "/work/tree")], later());
        assert_eq!(tab.directory().as_deref(), Some("/work/tree"));
        assert_eq!(tab.accept_unlisted(Instant::now()), None);
    }

    #[test]
    fn without_a_listing_the_folder_of_the_hook_counts_after_a_while() {
        let (mut tab, record, alive) = hooked_tab();
        let before = Instant::now();
        later();
        tab.ingest(vec![record("/work/start"), record("/work/next")], &alive);
        // Another process's entry says nothing of this session.
        tab.apply_agent_cwds(&[interactive(1, "/work/other")], later());
        assert_eq!(tab.directory().as_deref(), Some("/work/start"));
        let late = Instant::now() + LISTING_WAIT;
        assert_eq!(tab.accept_unlisted(late), None);
        assert_eq!(tab.directory().as_deref(), Some("/work/next"));
        // A listing from before that record does not undo it, a later one
        // decides.
        let listing = [interactive(4202, "/work/start")];
        tab.apply_agent_cwds(&listing, before);
        assert_eq!(tab.directory().as_deref(), Some("/work/next"));
        tab.apply_agent_cwds(&listing, late + Duration::from_millis(1));
        assert_eq!(tab.directory().as_deref(), Some("/work/start"));
    }

    #[test]
    fn a_cd_still_follows() {
        let (mut tab, record, alive) = hooked_tab();
        tab.ingest(vec![record("/work/start")], &alive);
        // `/cd`: the listing changes and no hook fires.
        tab.apply_agent_cwds(&[interactive(4202, "/work/after-cd")], later());
        assert_eq!(tab.directory().as_deref(), Some("/work/after-cd"));
        // A stale record still naming the old directory is read late.
        tab.ingest(vec![record("/work/start")], &alive);
        tab.apply_agent_cwds(&[interactive(4202, "/work/after-cd")], later());
        assert_eq!(tab.directory().as_deref(), Some("/work/after-cd"));
        // `/cd` back to it follows again.
        tab.apply_agent_cwds(&[interactive(4202, "/work/start")], later());
        assert_eq!(tab.directory().as_deref(), Some("/work/start"));
    }
}
