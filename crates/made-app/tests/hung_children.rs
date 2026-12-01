//! A child of a test that hangs, or leaves a process that holds its output, is
//! ended and reported; one that ends by itself is as it always was.

mod bounded_child;

use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bounded_child::BoundedOutput;

/// What the child is to do.
const ROLE: &str = "MADE_HUNG_CHILD_ROLE";

/// This program in the part of `role`.
fn child(role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "child_entry", "--nocapture"])
        .env(ROLE, role);
    command
}

/// Not a test: what the children do.
#[test]
fn child_entry() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let grandchild = || {
        let mut started = child("sleep").stdin(Stdio::null()).spawn().unwrap();
        println!("<grandchild {}>", started.id());
        std::thread::spawn(move || started.wait());
        std::io::stdout().flush().unwrap();
    };
    match role.as_str() {
        "sleep" => std::thread::sleep(Duration::from_secs(60)),
        "write" => {
            let line = "x".repeat(1023);
            for _ in 0..1024 {
                println!("{line}");
                eprintln!("{line}");
            }
        }
        "hang" => {
            println!("said before it hung <child {}>", std::process::id());
            eprintln!("and complained");
            grandchild();
            std::thread::sleep(Duration::from_secs(60));
        }
        "leave" => {
            println!("said before it ended");
            grandchild();
        }
        "fail" => panic!("the child fails"),
        other => panic!("{other}"),
    }
}

/// The report about a child in the part of `role`, and the id of the process
/// it started. It ends long before the child would.
fn report(role: &str) -> (String, u32) {
    let started = Instant::now();
    let panic = catch_unwind(AssertUnwindSafe(|| {
        child(role).bounded_output(Some(Duration::from_secs(5)))
    }))
    .expect_err("it is reported");
    assert!(started.elapsed() < Duration::from_secs(45));
    let report = panic.downcast_ref::<String>().expect("a report").clone();
    let grandchild = id_in(&report, "<grandchild ");
    (report, grandchild)
}

fn id_in(report: &str, marker: &str) -> u32 {
    let (_, id) = report.split_once(marker).expect(report);
    id.split('>').next().unwrap().parse().unwrap()
}

fn lives(id: u32) -> bool {
    made_platform::process_parent(id).is_some()
}

#[track_caller]
fn assert_ends(id: u32) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while lives(id) {
        assert!(Instant::now() < deadline, "process {id} was not stopped");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_child_that_hangs_is_ended_with_its_descendants_and_reported() {
    let (report, grandchild) = report("hang");
    assert!(report.contains("was still running after 5s"), "{report}");
    assert!(report.contains("said before it hung"), "{report}");
    assert!(report.contains("and complained"), "{report}");
    // The processes are told: the child and the one it started.
    let processes = report.split("--- stdout").next().unwrap();
    let child = id_in(&report, "<child ");
    for id in [child, grandchild] {
        assert!(processes.contains(&id.to_string()), "{report}");
        assert_ends(id);
    }
}

#[test]
fn a_child_that_leaves_a_process_holding_its_output_is_reported() {
    let (report, grandchild) = report("leave");
    assert!(
        report.contains("a process it left holds its output open"),
        "{report}"
    );
    assert!(report.contains("said before it ended"), "{report}");
    if cfg!(windows) {
        // It keeps its parent's id there, so it is found.
        let processes = report.split("--- stdout").next().unwrap();
        assert!(processes.contains(&grandchild.to_string()), "{report}");
        assert_ends(grandchild);
    } else {
        // Nothing but this test knows it, and it ends by itself.
        let _ = Command::new("kill")
            .args(["-9", &grandchild.to_string()])
            .status();
    }
}

#[test]
fn a_child_that_ends_is_reported_whole_whatever_it_writes() {
    let output = child("write").bounded_output(None);
    assert!(output.status.success());
    for text in [&output.stdout, &output.stderr] {
        let lines = text
            .split(|&byte| byte == b'\n')
            .filter(|line| line.starts_with(b"xxxx"));
        assert_eq!(lines.count(), 1024);
    }
    let failed = child("fail").bounded_output(None);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("the child fails"));
}
