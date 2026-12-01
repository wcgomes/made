//! Runs a child of a test to its end, but not for ever: a child that hangs, or
//! that ends and leaves a process behind that holds its output open, is stopped
//! and reported with what it wrote.
//!
//! `Command::output` waits for the end of the child's output, which comes when
//! every process that inherited it has closed it, so it can wait for a process
//! the test knows nothing of.

use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

/// The longest a child may take. Three times what the slowest whole test binary
/// took on any CI runner (207 s), and one child runs one test. A hang is found
/// well inside the 45 minutes of the Windows test step, which takes about 19.
pub const LIMIT: Duration = Duration::from_secs(600);

/// How much of each output a report shows: its end, in bytes.
const TAIL: usize = 8 * 1024;

/// How much earlier than it was asked for a process can seem to have started.
const CLOCK_STEP: Duration = Duration::from_millis(100);

/// How long one program that stops or describes the processes may take.
const HELPER_LIMIT: Duration = Duration::from_secs(30);

pub trait BoundedOutput {
    /// As `output().unwrap()`, within `limit` or else [`LIMIT`].
    fn bounded_output(&mut self, limit: Option<Duration>) -> Output;
}

impl BoundedOutput for Command {
    #[track_caller]
    fn bounded_output(&mut self, limit: Option<Duration>) -> Output {
        match run(self, limit.unwrap_or(LIMIT)) {
            Ok(output) => output,
            Err(report) => panic!("{report}"),
        }
    }
}

/// The output of the child that `command` starts, or why there is none.
fn run(command: &mut Command, limit: Duration) -> Result<Output, String> {
    let deadline = Instant::now() + limit;
    let since = SystemTime::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Read while it runs, so that it never waits for a full pipe.
    let stdout = Reader::start(child.stdout.take().unwrap());
    let stderr = Reader::start(child.stderr.take().unwrap());
    loop {
        let status = child.try_wait().unwrap();
        if let Some(status) = status {
            if stdout.ended() && stderr.ended() {
                return Ok(Output {
                    status,
                    stdout: stdout.text(),
                    stderr: stderr.text(),
                });
            }
        }
        if Instant::now() >= deadline {
            let processes = describe(&mut child);
            stop(&mut child, since);
            let what = match status {
                None => "was still running".to_owned(),
                Some(status) => {
                    format!("ended ({status}), but a process it left holds its output open")
                }
            };
            return Err(format!(
                "the child of this test {what} after {limit:?} and was stopped\n\
                 --- its processes\n{processes}\n--- stdout\n{}\n--- stderr\n{}",
                stdout.tail(),
                stderr.tail()
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Collects an output as it comes. The thread is not waited for: it ends with
/// the output, which a process that was not stopped can still hold open.
struct Reader {
    bytes: Arc<Mutex<Vec<u8>>>,
    thread: JoinHandle<()>,
}

impl Reader {
    fn start(mut output: impl Read + Send + 'static) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let collected = Arc::clone(&bytes);
        let thread = thread::spawn(move || {
            let mut chunk = [0; 16 * 1024];
            loop {
                match output.read(&mut chunk) {
                    Ok(read @ 1..) => collected
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend_from_slice(&chunk[..read]),
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Ok(0) | Err(_) => break,
                }
            }
        });
        Self { bytes, thread }
    }

    fn ended(&self) -> bool {
        self.thread.is_finished()
    }

    fn text(&self) -> Vec<u8> {
        self.bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn tail(&self) -> String {
        let text = self.text();
        let from = text.len().saturating_sub(TAIL);
        String::from_utf8_lossy(&text[from..]).into_owned()
    }
}

/// The processes started by `child`, directly or not, as far as they can be
/// told. On Unix only while it runs: what it left then has another parent, and
/// its own id may be another process by now. On Windows they keep its id, which
/// is not used again while the handle of the child is open.
fn family_of(child: &mut Child) -> Vec<u32> {
    let runs = matches!(child.try_wait(), Ok(None));
    if !runs && !cfg!(windows) {
        return Vec::new();
    }
    let ancestor = child.id();
    let parents: HashMap<u32, u32> = made_platform::process_parent_map();
    let mut family = Vec::new();
    let mut next = vec![ancestor];
    while let Some(parent) = next.pop() {
        for (&process, _) in parents.iter().filter(|(_, &of)| of == parent) {
            if process != ancestor && !family.contains(&process) {
                family.push(process);
                next.push(process);
            }
        }
    }
    family
}

/// Ends the child, which was started after `since`, and its family. They are
/// listed again, since it took a while to describe them, and the child is not
/// reaped before they are ended, so that its id stays its own.
fn stop(child: &mut Child, since: SystemTime) {
    let family: Vec<String> = family_of(child).iter().map(u32::to_string).collect();
    let _ = child.kill();
    if !family.is_empty() {
        let mut kill = if cfg!(windows) {
            // An id that is used again makes a process left by its earlier
            // owner look like a child of the new one: it is older.
            let since = since
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .saturating_sub(CLOCK_STEP)
                .as_millis();
            powershell(&format!(
                "$since = [DateTimeOffset]::FromUnixTimeMilliseconds({since}).LocalDateTime; \
                 Get-Process -Id {} -ErrorAction SilentlyContinue | \
                 Where-Object {{ $_.StartTime -ge $since }} | \
                 Stop-Process -Force -ErrorAction SilentlyContinue",
                family.join(",")
            ))
        } else {
            let mut kill = Command::new("kill");
            kill.arg("-9").args(&family);
            kill
        };
        said_by(&mut kill);
    }
    let _ = child.wait();
}

fn powershell(script: &str) -> Command {
    let mut command = Command::new("powershell");
    command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    command
}

/// What the system tells about the processes, for the report. On Windows also
/// what their threads wait for: `Suspended` is one that never began to run.
fn describe(child: &mut Child) -> String {
    let mut ids: Vec<String> = family_of(child).iter().map(u32::to_string).collect();
    if matches!(child.try_wait(), Ok(None)) {
        ids.push(child.id().to_string());
    }
    if ids.is_empty() {
        return String::new();
    }
    let mut tell = if cfg!(windows) {
        powershell(&format!(
            "foreach ($id in {}) {{ \
                   Get-CimInstance Win32_Process -Filter \"ProcessId=$id\" | ForEach-Object {{ \
                     \"$($_.ProcessId) parent $($_.ParentProcessId) since $($_.CreationDate): \
                      $($_.Name) $($_.CommandLine)\" }}; \
                   (Get-Process -Id $id -ErrorAction SilentlyContinue).Threads | ForEach-Object {{ \
                     \"  thread $($_.Id) $($_.ThreadState) $($_.WaitReason)\" }} }}",
            ids.join(",")
        ))
    } else {
        let mut tell = Command::new("ps");
        tell.args(["-o", "pid,ppid,pgid,stat,etime,command", "-p"])
            .arg(ids.join(","));
        tell
    };
    said_by(&mut tell)
}

/// What a helper program writes, if it ends in time.
fn said_by(command: &mut Command) -> String {
    let Ok(mut helper) = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    let said = Reader::start(helper.stdout.take().unwrap());
    let deadline = Instant::now() + HELPER_LIMIT;
    while !matches!(helper.try_wait(), Ok(Some(_)) | Err(_)) || !said.ended() {
        if Instant::now() >= deadline {
            let _ = helper.kill();
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    said.tail()
}
