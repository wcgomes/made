//! Runs a test in a child of the test harness, so one that takes its process
//! down fails with its name instead of ending the whole file, and so a test can
//! have a process of its own for what is set once.

use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Set in the child, where the test itself runs.
const CHILD: &str = "MADE_TEST_IN_CHILD";
/// A child that runs longer is killed, which fails its test.
const LONGEST: Duration = Duration::from_secs(120);

/// Run the test called `name` in a child process. Returns `true` in the parent,
/// after the child ran the test.
pub fn in_child(name: &str) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    // One at a time: they keep processors busy, and they measure.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Read while it runs, so that it never waits for a full pipe.
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let out = std::thread::spawn(move || read(out));
    let err = std::thread::spawn(move || read(err));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > LONGEST {
            child.kill().unwrap();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (out, err) = (out.join().unwrap(), err.join().unwrap());
    assert!(
        status.success() && out.contains("1 passed"),
        "{status:?}: {out}\n{err}"
    );
    // What it measured.
    eprint!("{err}");
    true
}

fn read(output: Option<impl std::io::Read>) -> String {
    let mut text = Vec::new();
    if let Some(mut output) = output {
        // What was written before it was killed is enough.
        let _ = output.read_to_end(&mut text);
    }
    String::from_utf8_lossy(&text).into_owned()
}
