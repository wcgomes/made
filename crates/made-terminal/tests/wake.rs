//! Wake callback and idle-monitor tests for the PTY adapter.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use made_platform::{
    host_platform, Clipboard, Environment, ExitStatus, Platform, PlatformError, PlatformFamily,
    PtyRequest, PtySession, PtySize, ShellSpec,
};
use made_terminal::{PtyOptions, PtyProcess, Wake};

fn counter() -> (Arc<AtomicUsize>, Wake) {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    (
        count,
        Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }),
    )
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    done()
}

/// Drains the output queued so far into `output`, answering the console
/// host's cursor-position query (`ESC[6n`): Windows conhost and PowerShell
/// read no input until it is answered, so without the reply the shell never
/// runs a command. `carry` holds the tail of the last read, so a query split
/// between reads is still seen.
fn pump(pty: &mut PtyProcess, output: &mut Vec<u8>, carry: &mut Vec<u8>) {
    let bytes = pty.drain_output();
    let mut scan = std::mem::take(carry);
    scan.extend_from_slice(&bytes);
    for _ in scan.windows(4).filter(|window| *window == b"\x1b[6n") {
        let _ = pty.write(b"\x1b[1;1R");
    }
    *carry = scan[scan.len().saturating_sub(3)..].to_vec();
    output.extend_from_slice(&bytes);
}

#[test]
fn wake_follows_output_and_exit_of_a_real_shell() {
    let root = std::env::temp_dir();
    let platform = host_platform();
    let mut pty = PtyProcess::spawn(
        &platform,
        PtyOptions::new(&root).with_size(PtySize { rows: 24, cols: 80 }),
    )
    .expect("spawn");
    let (count, wake) = counter();
    pty.set_wake(wake);

    pty.write(if cfg!(windows) {
        b"echo wake-ok\r\n"
    } else {
        b"echo wake-ok\n"
    })
    .expect("write");
    assert!(
        wait_until(Duration::from_secs(10), || count.load(Ordering::SeqCst) > 0),
        "no wake after PTY output"
    );
    let mut output = Vec::new();
    let mut carry = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !String::from_utf8_lossy(&output).contains("wake-ok") {
        assert!(
            Instant::now() < deadline,
            "the shell did not run the command: {:?}",
            String::from_utf8_lossy(&output)
        );
        pump(&mut pty, &mut output, &mut carry);
        std::thread::sleep(Duration::from_millis(5));
    }

    let before = count.load(Ordering::SeqCst);
    pty.write(if cfg!(windows) {
        b"exit\r\n"
    } else {
        b"exit\n"
    })
    .expect("write exit");
    let deadline = Instant::now() + Duration::from_secs(10);
    while pty.exit_status().is_none() {
        assert!(Instant::now() < deadline, "shell did not exit");
        pump(&mut pty, &mut output, &mut carry);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        wait_until(Duration::from_secs(2), || count.load(Ordering::SeqCst)
            > before),
        "no wake after exit"
    );
}

#[derive(Default)]
struct Shared {
    /// Reader is released (EOF) when set.
    eof: Mutex<bool>,
    eof_changed: Condvar,
    exited: AtomicBool,
    try_waits: AtomicUsize,
}

struct IdlePlatform(Arc<Shared>);
struct IdleSession(Arc<Shared>);
struct IdleReader(Arc<Shared>);

impl Platform for IdlePlatform {
    fn family(&self) -> PlatformFamily {
        PlatformFamily::current()
    }

    fn resolve_shell(&self, _requested: Option<&OsStr>) -> Result<ShellSpec, PlatformError> {
        Ok(ShellSpec::new("/fake/shell"))
    }

    fn environment(
        &self,
        _overrides: &[(OsString, OsString)],
        _removed: &[OsString],
    ) -> Environment {
        Environment::from_pairs([("PATH", "/bin")])
    }

    fn app_paths(&self) -> Result<made_platform::AppPaths, PlatformError> {
        Err(PlatformError::message("not used"))
    }

    fn clipboard(&self) -> Result<Box<dyn Clipboard>, PlatformError> {
        Err(PlatformError::message("not used"))
    }

    fn spawn_pty(&self, _request: &PtyRequest) -> Result<Box<dyn PtySession>, PlatformError> {
        Ok(Box::new(IdleSession(self.0.clone())))
    }
}

impl PtySession for IdleSession {
    fn take_reader(&self) -> Result<Box<dyn Read + Send>, PlatformError> {
        Ok(Box::new(IdleReader(self.0.clone())))
    }

    fn take_writer(&self) -> Result<Box<dyn Write + Send>, PlatformError> {
        Ok(Box::new(io::sink()))
    }

    fn resize(&self, _size: PtySize) -> Result<(), PlatformError> {
        Ok(())
    }

    fn size(&self) -> Result<PtySize, PlatformError> {
        Ok(PtySize::default())
    }

    fn try_wait(&self) -> Result<Option<ExitStatus>, PlatformError> {
        self.0.try_waits.fetch_add(1, Ordering::SeqCst);
        Ok(self.0.exited.load(Ordering::SeqCst).then_some(ExitStatus {
            code: 0,
            signal: None,
        }))
    }

    fn kill(&self) -> Result<(), PlatformError> {
        self.0.exited.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn pid(&self) -> Option<u32> {
        Some(4242)
    }
}

impl Read for IdleReader {
    fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
        let mut eof = self.0.eof.lock().unwrap();
        while !*eof {
            eof = self.0.eof_changed.wait(eof).unwrap();
        }
        Ok(0)
    }
}

/// An idle child costs the monitor at most one check per second, and the end
/// of its output wakes both the consumer and the monitor immediately.
#[test]
fn idle_monitor_does_not_poll_and_reacts_to_end_of_output() {
    let shared = Arc::new(Shared::default());
    let platform = IdlePlatform(shared.clone());
    let mut pty =
        PtyProcess::spawn(&platform, PtyOptions::new(std::env::temp_dir())).expect("spawn");
    let (count, wake) = counter();
    pty.set_wake(wake);

    std::thread::sleep(Duration::from_millis(2500));
    let checks = shared.try_waits.load(Ordering::SeqCst);
    assert!(
        checks <= 4,
        "idle monitor polled the child {checks} times in 2.5 s"
    );
    assert_eq!(count.load(Ordering::SeqCst), 0, "idle process woke the UI");

    // The child exits, then its output ends: the monitor reacts at once.
    shared.exited.store(true, Ordering::SeqCst);
    *shared.eof.lock().unwrap() = true;
    shared.eof_changed.notify_all();
    let started = Instant::now();
    assert!(
        wait_until(Duration::from_millis(500), || pty.exit_status().is_some()),
        "exit not seen after end of output"
    );
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(
        wait_until(Duration::from_secs(1), || count.load(Ordering::SeqCst) >= 2),
        "expected wakes for end of output and for exit"
    );
}

#[test]
fn kill_is_observed_without_waiting_for_the_idle_check() {
    let shared = Arc::new(Shared::default());
    let platform = IdlePlatform(shared.clone());
    let mut pty =
        PtyProcess::spawn(&platform, PtyOptions::new(std::env::temp_dir())).expect("spawn");
    std::thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    let status = pty.terminate().expect("terminate");
    assert_eq!(status.code, 0);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "terminate waited {:?}",
        started.elapsed()
    );
    // Release the reader so Drop does not leave it parked.
    *shared.eof.lock().unwrap() = true;
    shared.eof_changed.notify_all();
}
