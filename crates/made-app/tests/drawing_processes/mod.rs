//! The drawing processes a test process has.

#![cfg(unix)]

use std::process::Command;
use std::time::{Duration, Instant};

/// The processes this one started and that still exist.
#[cfg(unix)]
pub fn children() -> Vec<u32> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,command="])
        .output()
        .unwrap();
    let own = std::process::id().to_string();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (id, parent) = (fields.next()?, fields.next()?);
            let drawing = line.contains("--render-child");
            (parent == own && drawing).then(|| id.parse().unwrap())
        })
        .collect()
}

/// Waits until `done` of them exist.
#[cfg(unix)]
pub fn wait_for_children(within: Duration, done: impl Fn(usize) -> bool) {
    let started = Instant::now();
    while !done(children().len()) {
        assert!(started.elapsed() < within, "{:?}", children());
        std::thread::sleep(Duration::from_millis(10));
    }
}
