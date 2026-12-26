//! In a process of its own: it takes over every orphan below it.
#![cfg(target_os = "linux")]

use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn parent(pid: &str) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1).map(str::to_owned)
}

#[test]
fn an_orphan_is_collected_and_a_slow_waiter_keeps_its_result() {
    made_platform::orphans::collect_orphans();
    let own = std::process::id();
    let output = Command::new("sh")
        .args(["-c", "sleep 1 >/dev/null & echo $!"])
        .stderr(Stdio::null())
        .output()
        .unwrap();
    let orphan = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    assert_eq!(parent(&orphan), Some(own.to_string()));

    let mut child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(child.wait().unwrap().code(), Some(3));

    let deadline = Instant::now() + Duration::from_secs(30);
    while parent(&orphan).is_some() {
        assert!(Instant::now() < deadline, "it was left");
        std::thread::sleep(Duration::from_millis(100));
    }

    let mut child = Command::new("true").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    made_platform::orphans::collect_dead_children();
    assert!(parent(&child.id().to_string()).is_none());
    let _ = child.wait();
}
