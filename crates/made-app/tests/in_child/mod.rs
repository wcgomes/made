//! Runs a test in a child of the test harness, so one that takes its process
//! down fails with its name instead of ending the whole file, and so a test can
//! have a process of its own for what is set once.

use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::bounded_child::BoundedOutput;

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
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .bounded_output(Some(LONGEST));
    let (out, err) = (
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        output.status.success() && out.contains("1 passed"),
        "{:?}: {out}\n{err}",
        output.status
    );
    // What it measured.
    eprint!("{err}");
    true
}
