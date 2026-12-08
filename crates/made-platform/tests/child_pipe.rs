//! `ChildPipe` reads a child's output without waiting for the end of file.
//!
//! The children are POSIX shells; other targets await the end of file and are
//! covered by the git runner tests.
#![cfg(unix)]

use made_platform::ChildPipe;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(30);

fn spawn(script: &str) -> Child {
    Command::new("sh")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn sh")
}

fn take(pipe: &mut ChildPipe) -> Vec<u8> {
    let mut bytes = Vec::new();
    pipe.read_available(|chunk| {
        bytes.extend_from_slice(chunk);
        Ok::<_, std::io::Error>(())
    })
    .expect("read");
    bytes
}

#[test]
fn an_idle_pipe_has_not_ended_and_the_end_of_file_ends_it() {
    let mut child = spawn("read line; echo hi");
    let mut pipe = ChildPipe::stdout(child.stdout.take().unwrap()).unwrap();

    assert!(take(&mut pipe).is_empty());
    assert!(!pipe.ended(), "no data yet is not an end of file");

    writeln!(child.stdin.take().unwrap()).unwrap();
    let mut bytes = Vec::new();
    while !pipe.ended() {
        ChildPipe::wait_readable(&[&pipe], LONG);
        bytes.extend(take(&mut pipe));
    }
    assert_eq!(bytes, b"hi\n");
    child.wait().unwrap();
}

#[test]
fn output_is_drained_at_exit_while_another_process_holds_the_pipe() {
    // The background `cat` keeps the write end open until our stdin closes.
    let mut child = spawn("exec 3<&0; cat <&3 & echo out");
    let mut pipe = ChildPipe::stdout(child.stdout.take().unwrap()).unwrap();
    // `wait` closes a stdin it still holds, which would end the holder.
    let stdin = child.stdin.take();
    child.wait().unwrap();

    assert_eq!(take(&mut pipe), b"out\n");
    assert!(!pipe.ended(), "the holder keeps the pipe open");
    assert!(
        pipe.settled(),
        "the output is complete once the child exited"
    );

    drop(stdin);
    while !pipe.ended() {
        ChildPipe::wait_readable(&[&pipe], LONG);
        take(&mut pipe);
    }
}

#[test]
fn ended_pipes_are_not_polled() {
    let mut ended = spawn("true");
    let mut ended_pipe = ChildPipe::stdout(ended.stdout.take().unwrap()).unwrap();
    ended.wait().unwrap();
    take(&mut ended_pipe);
    assert!(ended_pipe.ended());

    let mut idle = spawn("read line");
    let idle_pipe = ChildPipe::stdout(idle.stdout.take().unwrap()).unwrap();
    // A hung-up pipe would report readiness at once instead of timing out.
    let timeout = Duration::from_millis(100);
    let started = Instant::now();
    ChildPipe::wait_readable(&[&ended_pipe, &idle_pipe], timeout);
    assert!(started.elapsed() >= timeout);

    drop(idle.stdin.take());
    idle.wait().unwrap();
}
