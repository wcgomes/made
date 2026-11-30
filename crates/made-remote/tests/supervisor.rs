//! Native supervisor tests. tmux is absent from the owner and from these cases.
//! The PTY spawn case is Unix-only; Windows remotes are unsupported and that
//! test is not treated as a pass there.
#[cfg(unix)]
use made_platform::PtySize;
#[cfg(unix)]
use made_remote::supervisor::NativeSession;
use made_remote::{
    protocol::*,
    supervisor::{
        generation_exempt, live_terminal_output, next_snapshot_frame, reply_frame,
        transport_matches, writer_loop, Lease, VtState, SCROLLBACK_LINES,
    },
};
#[cfg(unix)]
use made_terminal::PtyOptions;
use made_terminal::{MouseMode, TerminalCore, TerminalSize};
use std::io::Read;
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn resnapshot_ends_with_one_done_before_live_output() {
    let mut rest = b"abcdef".repeat(20_000);
    let mut frames = Vec::new();
    let mut completed = false;
    while let Some((operation, consumed, closed)) = next_snapshot_frame(&rest, completed) {
        match &operation {
            Operation::TerminalOutput { data, done } => {
                if !closed {
                    assert!(!*done);
                    assert!(!data.as_bytes().is_empty());
                } else {
                    assert!(*done);
                }
            }
            other => panic!("unexpected {other:?}"),
        }
        frames.push(operation);
        rest.drain(..consumed);
        completed = closed;
    }
    assert!(completed);
    assert!(frames.len() >= 2);
    assert!(frames[..frames.len() - 1]
        .iter()
        .all(|frame| matches!(frame, Operation::TerminalOutput { done: false, .. })));
    assert!(matches!(
        frames.last(),
        Some(Operation::TerminalOutput { done: true, .. })
    ));
    assert!(next_snapshot_frame(&[], true).is_none());
    let live = live_terminal_output(b"after").unwrap();
    assert!(matches!(
        live,
        Operation::TerminalOutput { done: false, .. }
    ));
    assert!(live_terminal_output(b"").is_none());
    let (only, _, closed) = next_snapshot_frame(b"", false).unwrap();
    assert!(closed);
    assert!(matches!(
        only,
        Operation::TerminalOutput {
            done: true,
            ..
        } if only_empty(&only)
    ));
}

fn only_empty(operation: &Operation) -> bool {
    matches!(operation, Operation::TerminalOutput { data, done: true } if data.as_bytes().is_empty())
}

fn repeated_claude_session_id() -> Operation {
    let session = ClaudeSessionInfo {
        session_id: "twin".into(),
        pid: 20,
        cwd: None,
        activity: ClaudeActivity::Idle,
        title: String::new(),
        recency: 1,
        nested: false,
    };
    Operation::ClaudeEvent {
        snapshot: ClaudeSessionSnapshot {
            revision: 1,
            hooks_available: true,
            sessions: vec![session.clone(), session],
        },
    }
}

fn test_identity() -> Identity {
    Identity {
        authority: AuthorityId([3; 16]),
        tab: TabCapability::random().unwrap(),
        epoch: 1,
        generation: 1,
    }
}

#[test]
fn a_frame_the_wire_refuses_is_skipped_and_the_attachment_keeps_writing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let (control_tx, control_rx) = mpsc::sync_channel(8);
    let (data_tx, data_rx) = mpsc::sync_channel(8);
    let writer = thread::spawn(move || writer_loop(server, control_rx, data_rx));
    let identity = test_identity();
    for (id, operation) in [
        (1, Operation::Ack),
        (2, repeated_claude_session_id()),
        (3, Operation::Ack),
    ] {
        control_tx
            .send(WireEnvelope::new(identity.clone(), id, operation))
            .unwrap();
    }
    let mut decoder = FrameDecoder::new();
    let mut seen = Vec::new();
    let mut buffer = [0; 4096];
    while seen.len() < 2 {
        let read = peer
            .read(&mut buffer)
            .expect("the attachment ended after one refused frame");
        assert!(read > 0, "the attachment ended after one refused frame");
        let mut offset = 0;
        while offset < read {
            let (used, frame) = decoder.push(&buffer[offset..read]).unwrap();
            offset += used;
            seen.extend(frame.map(|frame| frame.request_id));
        }
    }
    assert_eq!(seen, [1, 3]);
    assert!(!writer.is_finished());
    drop((control_tx, data_tx));
    writer.join().unwrap();
}

#[test]
fn a_reply_the_wire_refuses_becomes_an_error_for_its_request() {
    let identity = test_identity();
    let request = WireEnvelope::new(identity.clone(), 9, Operation::ClaudeState);
    let (frame, as_given) = reply_frame(&request, Operation::Ack);
    assert!(as_given);
    assert_eq!(frame.operation, Operation::Ack);
    let (frame, as_given) = reply_frame(&request, repeated_claude_session_id());
    assert!(!as_given);
    assert_eq!(frame.request_id, 9);
    assert_eq!(
        frame.operation,
        Operation::Error {
            code: ErrorCode::Io
        }
    );
    frame
        .validate_reply(&request)
        .expect("the client accepts the Error as the reply");
    encode(&frame).expect("and it is a frame the wire carries");
}

#[test]
fn lease_uses_authenticated_heartbeat_time_and_exact_24_hours() {
    let now = Instant::now();
    let mut lease = Lease::new(now);
    assert!(!lease.expired(now + DETACHED_LEASE - Duration::from_secs(1)));
    assert!(lease.expired(now + DETACHED_LEASE));
    lease.renew(now + HEARTBEAT_INTERVAL);
    assert!(!lease.expired(now + DETACHED_LEASE));
}

#[test]
fn capabilities_field_is_not_a_tmux_gate_and_generation_does_not_block_heartbeat() {
    assert!(generation_exempt(&Operation::Heartbeat));
    assert!(generation_exempt(&Operation::TerminalInput {
        data: Chunk::new(b"x".to_vec()).unwrap(),
    }));
    assert!(!generation_exempt(&Operation::List {
        path: RemotePath::new(b"/project".to_vec()).unwrap(),
    }));
    let mut current = Identity {
        authority: AuthorityId([1; 16]),
        tab: TabCapability::random().unwrap(),
        epoch: 2,
        generation: 4,
    };
    let mut heartbeat = current.clone();
    heartbeat.generation = 1;
    assert!(transport_matches(&heartbeat, &current));
    current.epoch = 3;
    assert!(!transport_matches(&heartbeat, &current));
}

#[test]
fn resnapshot_restores_modes_mouse_alternate_screen_and_primary_without_replay() {
    let mut owner = VtState::new(8, 40);
    owner.feed(b"PRIMARY\r\n");
    owner.feed(b"\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1h");
    owner.feed(b"\x1b[?1049hALT\x1b]999;do-not-replay\x07");
    assert!(owner.alternate_screen());
    let snapshot = owner.resnapshot();
    assert!(
        !snapshot
            .windows(b"do-not-replay".len())
            .any(|window| window == b"do-not-replay"),
        "historical PTY bytes must not be replayed"
    );
    assert!(snapshot.len() < SCROLLBACK_LINES * 64);

    let mut restored =
        TerminalCore::with_size(TerminalSize { rows: 8, cols: 40 }, SCROLLBACK_LINES);
    restored.feed(&snapshot);
    assert!(restored.alternate_screen());
    assert!(restored.screen_text().contains("ALT"));
    let modes = restored.input_modes();
    assert_eq!(modes.mouse_mode, MouseMode::Click);
    assert!(modes.sgr_mouse);
    assert!(modes.bracketed_paste);
    assert!(modes.app_cursor);
    restored.feed(b"\x1b[?1049l");
    assert!(!restored.alternate_screen());
    assert!(
        restored.screen_text().contains("PRIMARY"),
        "leaving alternate screen must show the retained primary screen, got {:?}",
        restored.screen_text()
    );
}

#[test]
fn primary_scrollback_survives_alternate_screen_resnapshot() {
    let mut owner = VtState::new(4, 20);
    owner.feed(b"line-0\r\nline-1\r\nline-2\r\nline-3\r\nline-4\r\n");
    owner.feed(b"\x1b[?1049h");
    let snapshot = owner.resnapshot();
    let mut restored =
        TerminalCore::with_size(TerminalSize { rows: 4, cols: 20 }, SCROLLBACK_LINES);
    restored.feed(&snapshot);
    restored.feed(b"\x1b[?1049l");
    let history = restored
        .history(SCROLLBACK_LINES)
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>();
    assert!(
        history.iter().any(|line| line.contains("line-0"))
            || restored.screen_text().contains("line-0"),
        "primary scrollback missing after resnapshot: screen {:?} history {history:?}",
        restored.screen_text()
    );
}

// The terminal core enters the alternate screen on `?1049` only; `?47` and
// `?1047` are ignored by it, so only `?1049` sequences are asserted to enter.
// `the_primary_is_kept_for_every_mode_the_core_enters_the_alternate_screen_on`
// compares the retention with the core itself, so a core that starts to honour
// another mode fails there.

/// What a client that applied `owner`'s resnapshot shows once the program
/// leaves the alternate screen again: its primary screen and scrollback.
fn primary_after_leaving(owner: &VtState) -> (String, Vec<String>) {
    let mut restored =
        TerminalCore::with_size(TerminalSize { rows: 4, cols: 20 }, SCROLLBACK_LINES);
    restored.feed(&owner.resnapshot());
    assert!(
        restored.alternate_screen(),
        "the resnapshot must still be on the alternate screen"
    );
    restored.feed(b"\x1b[?1049l");
    assert!(!restored.alternate_screen());
    let history = restored
        .history(SCROLLBACK_LINES)
        .into_iter()
        .map(|line| line.text)
        .collect();
    (restored.screen_text(), history)
}

fn assert_primary_kept(owner: &VtState, context: &str) {
    assert!(
        owner.alternate_screen(),
        "{context}: the sequence must enter the alternate screen"
    );
    let (screen, history) = primary_after_leaving(owner);
    assert!(
        screen.contains("line-5") && history.iter().any(|line| line.contains("line-0")),
        "{context}: primary lost, screen {screen:?} history {history:?}"
    );
}

const PRIMARY_TEXT: &[u8] = b"line-0\r\nline-1\r\nline-2\r\nline-3\r\nline-4\r\nline-5";

#[test]
fn every_sequence_that_enters_the_alternate_screen_keeps_the_primary() {
    for sequence in [
        &b"\x1b[?1049h"[..],
        b"\x1b[?1;1049h",
        b"\x1b[?1049;1h",
        b"\x1b[?47;1049h",
        b"\x1b[?1047;1049;1h",
        b"\x1b[?1000;1006;1049h",
        b"\x1b[?001049h",
        // CAN aborts the first sequence; the second one starts afresh.
        b"\x1b[?25\x18\x1b[?1049h",
        // A C0 control runs inside a sequence without ending it.
        b"\x1b[?10\x0749h",
    ] {
        let mut owner = VtState::new(4, 20);
        owner.feed(PRIMARY_TEXT);
        owner.feed(sequence);
        owner.feed(b"ALT");
        assert_primary_kept(&owner, &format!("{sequence:?}"));
    }
}

#[test]
fn the_primary_is_kept_for_every_mode_the_core_enters_the_alternate_screen_on() {
    let mut entering = Vec::new();
    for mode in 0..=2100u32 {
        for sequence in [
            format!("\x1b[?{mode}h"),
            format!("\x1b[?1;{mode}h"),
            format!("\x1b[?{mode};25h"),
        ] {
            let mut core =
                TerminalCore::with_size(TerminalSize { rows: 4, cols: 20 }, SCROLLBACK_LINES);
            core.feed(PRIMARY_TEXT);
            core.feed(sequence.as_bytes());
            let mut owner = VtState::new(4, 20);
            owner.feed(PRIMARY_TEXT);
            owner.feed(sequence.as_bytes());
            assert_eq!(owner.alternate_screen(), core.alternate_screen());
            if core.alternate_screen() {
                entering.push(mode);
                assert_primary_kept(&owner, &sequence);
            }
        }
    }
    entering.dedup();
    assert!(entering.contains(&1049), "{entering:?}");
}

#[test]
fn a_sequence_split_at_every_byte_still_keeps_the_primary() {
    for sequence in [
        &b"\x1b[?1049h"[..],
        b"\x1b[?1;1049h",
        b"\x1b[?25;47;1049;1h",
    ] {
        for split in 0..=sequence.len() {
            let mut owner = VtState::new(4, 20);
            owner.feed(PRIMARY_TEXT);
            owner.feed(&sequence[..split]);
            owner.feed(&sequence[split..]);
            owner.feed(b"ALT");
            assert_primary_kept(&owner, &format!("{sequence:?} split at {split}"));
        }
        // One byte per read, as a slow pipe delivers it.
        let mut owner = VtState::new(4, 20);
        owner.feed(PRIMARY_TEXT);
        for byte in sequence {
            owner.feed(&[*byte]);
        }
        assert_primary_kept(&owner, &format!("{sequence:?} byte by byte"));
    }
}

#[test]
fn several_enter_and_exit_pairs_in_one_buffer_keep_the_primary_of_the_last_entry() {
    let mut owner = VtState::new(4, 20);
    let mut buffer = Vec::new();
    buffer.extend_from_slice(b"first-0\r\nfirst-1\r\nfirst-2\r\n");
    buffer.extend_from_slice(b"\x1b[?1049hALT-ONE\x1b[?1049l");
    buffer.extend_from_slice(b"second-0\r\nsecond-1\r\n");
    buffer.extend_from_slice(b"\x1b[?1;1049hALT-TWO\x1b[?1049l");
    buffer.extend_from_slice(b"line-0\r\nline-1\r\nline-2\r\nline-3\r\nline-4\r\nline-5");
    buffer.extend_from_slice(b"\x1b[?1;1049hALT-THREE");
    owner.feed(&buffer);
    assert_primary_kept(&owner, "last of three pairs");
    let (screen, history) = primary_after_leaving(&owner);
    assert!(
        !screen.contains("ALT") && !history.iter().any(|line| line.contains("ALT")),
        "alternate-screen content must not reach the primary: {screen:?} {history:?}"
    );
    assert!(
        history.iter().any(|line| line.contains("first-0")),
        "output from before the earlier pairs stays in the scrollback: {history:?}"
    );
}

#[test]
fn resnapshot_on_the_primary_screen_holds_what_was_printed_since_the_last_escape() {
    let mut owner = VtState::new(4, 20);
    owner.feed(b"\x1b[1mhead\x1b[0m\r\n");
    owner.feed(b"plain tail without any escape");
    let mut restored =
        TerminalCore::with_size(TerminalSize { rows: 4, cols: 20 }, SCROLLBACK_LINES);
    restored.feed(&owner.resnapshot());
    assert!(!restored.alternate_screen());
    let screen = restored.screen_text();
    assert!(
        screen.contains("head") && screen.contains("plain tail"),
        "got {screen:?}"
    );
}

/// One 64 KiB read of syntax-highlighted output holds thousands of escape
/// sequences. Each used to copy the whole scrollback, which held the single
/// supervisor loop for minutes while heartbeats and input waited.
#[test]
fn feeding_thousands_of_escapes_over_a_full_scrollback_does_not_stall() {
    let mut owner = VtState::new(40, 120);
    let mut history = Vec::new();
    for line in 0..12_000 {
        history.extend_from_slice(
            format!("conversation line {line} with some words in it\r\n").as_bytes(),
        );
    }
    owner.feed(&history);
    let mut read = Vec::new();
    for word in 0..2_000 {
        read.extend_from_slice(
            format!("\x1b[38;5;{}mword{word}\x1b[39m ", 16 + word % 200).as_bytes(),
        );
    }
    // Timed on a thread so a regression fails after 5 s instead of minutes.
    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        owner.feed(&read);
        let _ = done.send(());
    });
    finished
        .recv_timeout(Duration::from_secs(5))
        .expect("feeding 4,000 escape sequences stalled for over 5 s");
}

#[test]
fn a_fresh_resnapshot_leaves_no_blank_scrollback_line_to_surface_when_the_pane_grows() {
    let mut owner = VtState::new(36, 120);
    owner.feed(b"vscode > ");
    let mut restored = TerminalCore::with_size(
        TerminalSize {
            rows: 36,
            cols: 120,
        },
        SCROLLBACK_LINES,
    );
    restored.feed(&owner.resnapshot());
    assert!(
        restored.history(SCROLLBACK_LINES).is_empty(),
        "the snapshot must not push a blank line into scrollback"
    );
    // The real pane is taller than the attach size.
    restored.resize(50, 200);
    assert_eq!(
        restored.screen_text().lines().next().map(str::trim_end),
        Some("vscode >"),
        "the prompt stays on the first row, got {:?}",
        restored.screen_text()
    );
}

#[test]
fn resnapshot_with_history_does_not_duplicate_scrollback_lines() {
    let mut owner = VtState::new(4, 20);
    for n in 0..10 {
        owner.feed(format!("line-{n}\r\n").as_bytes());
    }
    let mut restored =
        TerminalCore::with_size(TerminalSize { rows: 4, cols: 20 }, SCROLLBACK_LINES);
    restored.feed(&owner.resnapshot());
    let mut all = restored
        .history(SCROLLBACK_LINES)
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>();
    all.extend(restored.screen_text().lines().map(str::to_owned));
    for n in 0..10 {
        let needle = format!("line-{n}");
        let count = all.iter().filter(|line| line.trim_end() == needle).count();
        assert_eq!(count, 1, "{needle} must appear exactly once in {all:?}");
    }
}

#[test]
#[cfg(unix)]
fn same_child_pid_and_session_survive_frontend_drop_without_tmux() {
    let platform = made_platform::host_platform();
    let temp = tempfile::tempdir().unwrap();
    let session = NativeSession::spawn(
        &platform,
        PtyOptions::new(temp.path())
            .with_shell("/bin/sh")
            .with_args(["-c", "sleep 30"])
            .with_size(PtySize { rows: 24, cols: 80 }),
    )
    .expect("spawn native pty");
    let pid = session.pid().expect("child pid");
    let before = process_session(pid);
    let attachment = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    drop(attachment);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(session.pid(), Some(pid));
    assert!(process_alive(pid), "frontend drop killed the PTY child");
    assert_eq!(process_session(pid), before);
    drop(session);
    thread::sleep(Duration::from_millis(50));
    assert!(
        !process_alive(pid),
        "scoped close must terminate the owned child"
    );
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    Command::new("ps")
        .args(["-p", &pid.to_string()])
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(unix)]
fn process_session(pid: u32) -> Option<String> {
    let output = Command::new("ps")
        .args(["-o", "sess=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|value| !value.is_empty())
}

#[test]
#[cfg(unix)]
fn attached_reader_survives_idle_reads_and_close_confirms_over_a_real_socket() {
    use made_remote::supervisor::{
        capability_bytes, read_envelope, write_envelope, ChildLaunch, Endpoint, Supervisor,
    };
    use std::io::{ErrorKind, Write};
    use std::net::TcpStream;

    // Regression for two macOS-only stalls that the loopback harness exposed:
    // BSD accepted sockets inherit the listener's O_NONBLOCK, so an idle
    // attachment read fails read_exact with EAGAIN and silently kills the
    // reader (set_read_timeout(None) does not clear the flag); and a session
    // runtime path past the kernel AF_UNIX budget must not prevent the cwd
    // sink from binding. Both fixes are exercised through a real socket.
    let temp = tempfile::tempdir().unwrap();
    let deep = temp.path().join("h".repeat(72));
    let runtime = deep.join("remote/runtime/sha256-0123456789abcdef");
    // The frontend creates the private runtime base before the per-session
    // leaf; mirror that here.
    made_platform::ensure_private_directory(&runtime).unwrap();
    let over_limit = runtime.join("cwd-1-0/report.sock").as_os_str().len();
    assert!(over_limit > 103, "fixture must exceed the AF_UNIX budget");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let identity = Identity {
        authority: AuthorityId::random().unwrap(),
        tab: TabCapability::random().unwrap(),
        epoch: 1,
        generation: 1,
    };
    let first = WireEnvelope::new(
        identity.clone(),
        1,
        Operation::Open {
            directory: RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec()).unwrap(),
            target: LaunchTarget::Shell,
            rows: 24,
            cols: 80,
        },
    );
    let supervisor = Supervisor::create(
        &first,
        runtime.clone(),
        temp.path(),
        std::path::Path::new("/bin/sh"),
        ChildLaunch {
            program: workspace.clone(),
            args: Vec::new(),
            cwd: workspace.clone(),
            env: Vec::new(),
        },
        None,
    )
    .expect("supervisor create with a long runtime path");
    let runner = thread::spawn(move || supervisor.run());

    let deadline = Instant::now() + Duration::from_secs(15);
    let endpoint: Endpoint = loop {
        assert!(
            Instant::now() < deadline,
            "endpoint.json was never published"
        );
        if let Ok(bytes) = std::fs::read(runtime.join("endpoint.json")) {
            break serde_json::from_slice(&bytes).expect("endpoint");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let mut stream = TcpStream::connect(endpoint.addr).expect("connect");
    stream.set_nodelay(true).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let capability = capability_bytes(&identity).expect("capability");
    stream.write_all(&capability).unwrap();
    stream.write_all(&identity.authority.0).unwrap();
    stream.write_all(&identity.epoch.to_be_bytes()).unwrap();
    write_envelope(&mut stream, &first).expect("write open");
    fn read_until(
        stream: &mut TcpStream,
        deadline: Instant,
        want: impl Fn(&Operation) -> bool,
    ) -> WireEnvelope {
        loop {
            assert!(Instant::now() < deadline, "deadline waiting for a frame");
            match read_envelope(stream) {
                Ok(frame) if want(&frame.operation) => return frame,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(error) => panic!("attachment socket failed: {error}"),
            }
        }
    }
    read_until(&mut stream, deadline, |operation| {
        matches!(operation, Operation::Attached)
    });
    // The idle window: a nonblocking reader dies here before any byte arrives.
    thread::sleep(Duration::from_millis(400));
    write_envelope(
        &mut stream,
        &WireEnvelope::new(identity.clone(), 2, Operation::Close),
    )
    .expect("write close");
    let closed = read_until(&mut stream, deadline, |operation| {
        matches!(operation, Operation::Closed { .. })
    });
    let Operation::Closed { confirmed } = closed.operation else {
        panic!("expected Closed")
    };
    assert!(confirmed, "close was not confirmed");
    drop(stream);
    assert!(runner.join().expect("run thread").is_ok());
    // The runtime directory is removed by the supervisor after Close.
    let removed = Instant::now() + Duration::from_secs(5);
    while Instant::now() < removed && runtime.exists() {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!runtime.exists(), "runtime directory survived Close");
}

#[cfg(unix)]
mod live {
    //! Real supervisor, real PTY child and the real `made-remote` companion
    //! over a loopback socket, which is the transport the SSH frontend relays.
    use super::*;
    use made_remote::supervisor::{
        capability_bytes, read_envelope, write_envelope, ChildLaunch, Endpoint, Supervisor,
    };
    use std::ffi::OsString;
    use std::io::{ErrorKind, Write};
    use std::net::TcpStream;
    use std::path::{Path, PathBuf};

    pub struct Session {
        pub workspace: PathBuf,
        pub runtime: PathBuf,
        _temp: tempfile::TempDir,
        identity: Identity,
        endpoint: Endpoint,
        runner: Option<thread::JoinHandle<Result<(), ErrorCode>>>,
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(15)
    }

    impl Session {
        /// Starts the supervisor with `args` for `/bin/bash` and an environment
        /// that, like a non-interactive SSH exec session, has no locale.
        pub fn start(args: &[&str]) -> (Self, TcpStream) {
            Self::start_with(args, false, |_| {})
        }

        /// Like [`Self::start`]; `claude_spool` binds the tab's Claude Code
        /// spool the way the companion's launch composition does, and `plant`
        /// prepares the runtime root before the supervisor starts.
        pub fn start_with(
            args: &[&str],
            claude_spool: bool,
            plant: impl FnOnce(&Path),
        ) -> (Self, TcpStream) {
            Self::start_with_env(args, claude_spool, plant, &[])
        }

        /// Like [`Self::start_with`], with `extra` added to the child launch
        /// environment the companion composes.
        pub fn start_with_env(
            args: &[&str],
            claude_spool: bool,
            plant: impl FnOnce(&Path),
            extra: &[(&str, &str)],
        ) -> (Self, TcpStream) {
            let temp = tempfile::tempdir().unwrap();
            let workspace = std::fs::canonicalize(temp.path()).unwrap().join("work");
            std::fs::create_dir_all(&workspace).unwrap();
            let runtime = temp.path().join("remote/runtime/sha256-0123456789abcdef");
            made_platform::ensure_private_directory(&runtime).unwrap();
            plant(runtime.parent().unwrap());
            let identity = Identity {
                authority: AuthorityId::random().unwrap(),
                tab: TabCapability::random().unwrap(),
                epoch: 1,
                generation: 1,
            };
            let first = WireEnvelope::new(
                identity.clone(),
                1,
                Operation::Open {
                    directory: RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec())
                        .unwrap(),
                    target: LaunchTarget::Shell,
                    rows: 24,
                    cols: 80,
                },
            );
            let env: Vec<(OsString, OsString)> = vec![
                ("HOME".into(), temp.path().into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("TERM".into(), "xterm-256color".into()),
                ("PS1".into(), "$ ".into()),
            ]
            .into_iter()
            .chain(claude_spool.then(|| {
                (
                    made_remote::claude::CLAUDE_SPOOL_ENV.into(),
                    made_remote::claude::spool_path(&runtime).into(),
                )
            }))
            .chain(extra.iter().map(|(k, v)| ((*k).into(), (*v).into())))
            .collect();
            let supervisor = Supervisor::create(
                &first,
                runtime.clone(),
                temp.path(),
                Path::new(env!("CARGO_BIN_EXE_made-remote")),
                ChildLaunch {
                    program: "/bin/bash".into(),
                    args: args.iter().map(OsString::from).collect(),
                    cwd: workspace.clone(),
                    env,
                },
                None,
            )
            .expect("supervisor create");
            let runner = thread::spawn(move || supervisor.run());
            let limit = deadline();
            let endpoint: Endpoint = loop {
                assert!(Instant::now() < limit, "endpoint.json was never published");
                if let Ok(bytes) = std::fs::read(runtime.join("endpoint.json")) {
                    break serde_json::from_slice(&bytes).expect("endpoint");
                }
                thread::sleep(Duration::from_millis(20));
            };
            let session = Self {
                workspace,
                runtime,
                _temp: temp,
                identity,
                endpoint,
                runner: Some(runner),
            };
            let stream = session.connect(first);
            (session, stream)
        }

        fn connect(&self, first: WireEnvelope) -> TcpStream {
            let mut stream = TcpStream::connect(self.endpoint.addr).expect("connect");
            stream.set_nodelay(true).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            stream
                .write_all(&capability_bytes(&first.identity).unwrap())
                .unwrap();
            stream.write_all(&first.identity.authority.0).unwrap();
            stream
                .write_all(&first.identity.epoch.to_be_bytes())
                .unwrap();
            write_envelope(&mut stream, &first).expect("write first frame");
            stream
        }

        /// Reattach as a new transport epoch, like the client does after a drop.
        pub fn reattach(&mut self, epoch: u64, rows: u16, cols: u16) -> TcpStream {
            self.identity.epoch = epoch;
            self.connect(WireEnvelope::new(
                self.identity.clone(),
                1,
                Operation::Attach { rows, cols },
            ))
        }

        pub fn request(&self, stream: &mut TcpStream, request: u64, operation: Operation) {
            write_envelope(
                stream,
                &WireEnvelope::new(self.identity.clone(), request, operation),
            )
            .expect("send request");
        }

        pub fn type_text(&self, stream: &mut TcpStream, request: u64, text: &str) {
            write_envelope(
                stream,
                &WireEnvelope::new(
                    self.identity.clone(),
                    request,
                    Operation::TerminalInput {
                        data: Chunk::new(text.as_bytes().to_vec()).unwrap(),
                    },
                ),
            )
            .expect("send input");
        }

        pub fn close(mut self, mut stream: TcpStream) {
            write_envelope(
                &mut stream,
                &WireEnvelope::new(self.identity.clone(), 9_999, Operation::Close),
            )
            .expect("send close");
            frames_until(&mut stream, |operation| {
                matches!(operation, Operation::Closed { .. }).then_some(())
            });
            drop(stream);
            if let Some(runner) = self.runner.take() {
                let _ = runner.join();
            }
        }
    }

    /// Reads frames until `want` returns a value; panics at the deadline.
    pub fn frames_until<T>(
        stream: &mut TcpStream,
        mut want: impl FnMut(&Operation) -> Option<T>,
    ) -> T {
        let limit = deadline();
        let mut trail: Vec<String> = Vec::new();
        loop {
            assert!(
                Instant::now() < limit,
                "deadline waiting for a frame; frames seen: {trail:?}"
            );
            match read_envelope(stream) {
                Ok(frame) => {
                    trail.push(match &frame.operation {
                        Operation::TerminalOutput { data, done } => {
                            format!(
                                "output(done={done}) {:?}",
                                String::from_utf8_lossy(data.as_bytes())
                            )
                        }
                        Operation::ShellCwd { path } => {
                            format!("cwd {:?}", String::from_utf8_lossy(path.as_bytes()))
                        }
                        _ => "other".into(),
                    });
                    if let Some(found) = want(&frame.operation) {
                        return found;
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(error) => panic!("attachment socket failed: {error}"),
            }
        }
    }

    /// Waits for an interactive bash prompt. `PS1` from the environment is not
    /// authoritative: Debian's bash reads `/etc/bash.bashrc`, which replaces it
    /// with `user@host:dir$ ` (`# ` for root, as in the glibc 2.31 container).
    pub fn prompt_until(stream: &mut TcpStream, collected: &mut Vec<u8>) {
        frames_until(stream, |operation| {
            if let Operation::TerminalOutput { data, .. } = operation {
                collected.extend_from_slice(data.as_bytes());
            }
            collected
                .windows(2)
                .any(|window| window == b"$ " || window == b"# ")
                .then_some(())
        });
    }

    /// Collects terminal output until it contains `needle`.
    pub fn output_until(stream: &mut TcpStream, collected: &mut Vec<u8>, needle: &str) {
        let needle = needle.as_bytes();
        frames_until(stream, |operation| {
            if let Operation::TerminalOutput { data, .. } = operation {
                collected.extend_from_slice(data.as_bytes());
            }
            collected
                .windows(needle.len())
                .any(|window| window == needle)
                .then_some(())
        });
    }
}

#[test]
#[cfg(unix)]
fn shell_cwd_follows_cd_into_a_path_with_spaces_and_non_ascii() {
    let (session, mut stream) = live::Session::start(&["--noprofile", "--norc"]);
    let target = session.workspace.join("dir com espaço").join("ação 日本");
    std::fs::create_dir_all(&target).unwrap();
    let mut wire = Vec::new();
    live::prompt_until(&mut stream, &mut wire);
    session.type_text(
        &mut stream,
        2,
        &format!("cd '{}'\n", target.to_str().unwrap()),
    );
    let expected = target.as_os_str().as_encoded_bytes().to_vec();
    let reported = live::frames_until(&mut stream, |operation| match operation {
        Operation::ShellCwd { path } if path.as_bytes() == expected => Some(path.clone()),
        _ => None,
    });
    assert_eq!(reported.as_bytes(), expected);
    session.close(stream);
}

#[test]
#[cfg(unix)]
fn non_ascii_input_reaches_a_remote_shell_that_started_without_a_locale() {
    let installed = made_remote::supervisor::installed_locales();
    if !installed.iter().any(|name| {
        let name = name.to_ascii_lowercase();
        name.contains("utf-8") || name.contains("utf8")
    }) {
        eprintln!("no UTF-8 locale installed on this host; nothing to select");
        return;
    }
    let (session, mut stream) = live::Session::start(&["--noprofile", "--norc"]);
    let mut wire = Vec::new();
    live::prompt_until(&mut stream, &mut wire);
    // Bash counts characters only in a UTF-8 locale; under `C` this is 12.
    session.type_text(&mut stream, 2, "x='ação ç ã'; echo \"LEN=${#x}\"\n");
    live::output_until(&mut stream, &mut wire, "LEN=8\r\n");
    let text = String::from_utf8_lossy(&wire);
    assert!(
        text.contains("x='ação ç ã'"),
        "readline must echo the accented text, not octal escapes: {text:?}"
    );
    session.close(stream);
}

#[test]
#[cfg(unix)]
fn reattach_makes_a_full_screen_child_repaint() {
    let script = "printf '\\033[?1049h\\033[31mred\\033[0m'; \
                  trap 'echo \"WINCH $(stty size)\"' WINCH; echo ready; \
                  while :; do sleep 0.02; done";
    let (mut session, mut stream) = live::Session::start(&["-c", script]);
    let mut first = Vec::new();
    live::output_until(&mut stream, &mut first, "ready");
    // The connection drops; the same child keeps running under the supervisor.
    drop(stream);
    thread::sleep(Duration::from_millis(100));

    // Same size as before: without a nudge the child would never be signalled.
    let mut stream = session.reattach(2, 24, 80);
    let mut snapshot = Vec::new();
    let mut done = false;
    live::frames_until(&mut stream, |operation| {
        if let Operation::TerminalOutput { data, done: last } = operation {
            if !done {
                snapshot.extend_from_slice(data.as_bytes());
                done = *last;
            }
        }
        done.then_some(())
    });
    let mut restored =
        TerminalCore::with_size(TerminalSize { rows: 24, cols: 80 }, SCROLLBACK_LINES);
    restored.feed(&snapshot);
    assert!(restored.alternate_screen());
    let red = &restored.snapshot().cells[0];
    assert_eq!(red.ch, 'r');
    assert_ne!(
        red.fg,
        made_terminal::TerminalColor::Default,
        "the snapshot must carry colors, not only text"
    );

    // The child must be signalled although the size never changed for it, and
    // end at the real size. Whether it also observes the 23-row step depends on
    // how fast it runs its trap (a slow macOS runner coalesces both SIGWINCH
    // into one handler run that already sees 24 rows), so that is not asserted.
    let mut output = Vec::new();
    live::output_until(&mut stream, &mut output, "WINCH 24 80");
    session.close(stream);
}

#[test]
fn resnapshot_keeps_cell_colors_and_attributes() {
    let bytes = b"\x1b[1;31mred\x1b[0m \x1b[48;2;1;2;3;4mtrue\x1b[0m \x1b[38;5;200;7mx\x1b[0m";
    let size = TerminalSize { rows: 4, cols: 40 };
    let mut owner = VtState::new(4, 40);
    owner.feed(bytes);
    let mut restored = TerminalCore::with_size(size, SCROLLBACK_LINES);
    restored.feed(&owner.resnapshot());
    let mut reference = TerminalCore::with_size(size, SCROLLBACK_LINES);
    reference.feed(bytes);
    let (restored, reference) = (restored.snapshot(), reference.snapshot());
    for (index, (got, want)) in restored.cells.iter().zip(&reference.cells).enumerate() {
        assert_eq!(
            (got.ch, got.fg, got.bg, got.attributes),
            (want.ch, want.fg, want.bg, want.attributes),
            "cell {index}"
        );
    }
}

#[test]
fn utf8_locale_selection_trusts_only_what_the_server_lists() {
    use made_remote::supervisor::ensure_utf8_locale;
    use std::ffi::OsString;
    let env = |pairs: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    };
    let ctype = |env: &[(OsString, OsString)]| {
        env.iter()
            .rev()
            .find(|(k, _)| k == "LC_CTYPE")
            .map(|(_, v)| v.to_string_lossy().into_owned())
    };
    // A forwarded plain `UTF-8` (macOS client) is not a glibc locale.
    let mut forwarded = env(&[("LC_CTYPE", "UTF-8")]);
    ensure_utf8_locale(&mut forwarded, || vec!["C".into(), "C.utf8".into()]);
    assert_eq!(ctype(&forwarded).as_deref(), Some("C.utf8"));
    // A forwarded locale the server lists is kept, whatever its spelling.
    let mut listed = env(&[("LANG", "en_US.UTF-8")]);
    ensure_utf8_locale(&mut listed, || vec!["en_US.utf8".into(), "C.utf8".into()]);
    assert_eq!(ctype(&listed), None);
    // LANG is not trusted by name alone either.
    let mut unlisted = env(&[("LANG", "pt_BR.UTF-8")]);
    ensure_utf8_locale(&mut unlisted, || vec!["C.utf8".into()]);
    assert_eq!(ctype(&unlisted).as_deref(), Some("C.utf8"));
    // No locale session, none installed: nothing is invented.
    let mut none = env(&[]);
    ensure_utf8_locale(&mut none, || vec!["C".into(), "POSIX".into()]);
    assert_eq!(ctype(&none), None);
    // A non-empty LC_ALL is the user's choice.
    let mut pinned = env(&[("LC_ALL", "C")]);
    ensure_utf8_locale(&mut pinned, || vec!["C.utf8".into()]);
    assert_eq!(ctype(&pinned), None);
}

#[test]
#[cfg(unix)]
fn reattach_restores_the_shell_cwd_the_client_forgot() {
    let (mut session, mut stream) = live::Session::start(&["--noprofile", "--norc"]);
    let target = session.workspace.join("depois do cd");
    std::fs::create_dir_all(&target).unwrap();
    let expected = target.as_os_str().as_encoded_bytes().to_vec();
    let mut wire = Vec::new();
    live::prompt_until(&mut stream, &mut wire);
    session.type_text(
        &mut stream,
        2,
        &format!("cd '{}'\n", target.to_str().unwrap()),
    );
    live::frames_until(&mut stream, |operation| match operation {
        Operation::ShellCwd { path } if path.as_bytes() == expected => Some(()),
        _ => None,
    });
    drop(stream);
    thread::sleep(Duration::from_millis(100));
    let mut stream = session.reattach(2, 24, 80);
    // The report is re-sent without another cd, after the attach reply.
    live::frames_until(&mut stream, |operation| match operation {
        Operation::ShellCwd { path } if path.as_bytes() == expected => Some(()),
        _ => None,
    });
    session.close(stream);
}

#[test]
#[cfg(unix)]
fn the_claude_spool_is_private_runtime_state_created_without_following_symlinks() {
    use made_remote::claude::{spool_path, ClaudeSpool};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let runtime = root.join("remote/runtime/tab");
    made_platform::ensure_private_directory(&runtime).unwrap();
    let spool = ClaudeSpool::create(&runtime).unwrap();
    assert_eq!(spool.path(), spool_path(&runtime));
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&runtime.join("claude")), 0o700);
    assert_eq!(mode(spool.path()), 0o600);
    // The shipped hook writes only to `<...>/claude/<pid>-<id>/<name>.jsonl`
    // with Made's `owner.lock` beside it, in a private directory.
    let parent = spool.path().parent().unwrap();
    let owner = parent.file_name().unwrap().to_str().unwrap();
    let (pid, id) = owner.split_once('-').expect("`<pid>-<id>` spool directory");
    assert!(!pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) && !id.is_empty());
    assert_eq!(parent.parent().unwrap(), runtime.join("claude"));
    assert!(spool.path().extension().is_some_and(|ext| ext == "jsonl"));
    assert!(std::fs::symlink_metadata(parent.join("owner.lock"))
        .unwrap()
        .is_file());
    assert_eq!(mode(parent), 0o700);
    assert!(ClaudeSpool::create(&runtime).is_err(), "never reused");
    drop(spool);
    assert!(
        !runtime.join("claude").exists(),
        "teardown removes the spool"
    );

    // A planted symlink is never followed.
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let other = root.join("remote/runtime/other");
    made_platform::ensure_private_directory(&other).unwrap();
    std::os::unix::fs::symlink(&elsewhere, other.join("claude")).unwrap();
    assert!(ClaudeSpool::create(&other).is_err());
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    assert!(std::fs::symlink_metadata(other.join("claude"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
#[cfg(unix)]
fn the_helper_start_sweep_removes_only_spools_whose_supervisor_is_gone() {
    use made_remote::claude::{sweep_stale_spools, ClaudeSpool};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("remote/runtime");
    let live = root.join("live");
    made_platform::ensure_private_directory(&live).unwrap();
    let spool = ClaudeSpool::create(&live).unwrap();
    // A supervisor that died: its lock file exists and nobody holds it.
    let dead = root.join("dead/claude/0-supervisor");
    made_platform::ensure_private_directory(&root.join("dead/claude")).unwrap();
    made_platform::ensure_private_directory(&dead).unwrap();
    std::fs::write(dead.join("owner.lock"), "").unwrap();
    std::fs::write(dead.join("spool.jsonl"), "{}\n").unwrap();
    // A supervisor still creating its spool has no lock file yet.
    let starting = root.join("starting/claude");
    made_platform::ensure_private_directory(&starting).unwrap();
    // A symlinked spool directory is not followed.
    let elsewhere = temp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("owner.lock"), "").unwrap();
    made_platform::ensure_private_directory(&root.join("linked")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("linked/claude")).unwrap();

    assert_eq!(sweep_stale_spools(&root), 1);
    assert!(!root.join("dead/claude").exists());
    assert!(spool.path().exists(), "a live supervisor's spool stays");
    assert!(starting.exists());
    assert!(elsewhere.join("owner.lock").exists());
}

#[test]
#[cfg(unix)]
fn a_bound_spool_lives_with_the_managed_session_and_goes_with_its_teardown() {
    let (session, mut stream) =
        live::Session::start_with(&["--noprofile", "--norc"], true, |runtime_root| {
            let stale = runtime_root.join("stale/claude/0-supervisor");
            made_platform::ensure_private_directory(&runtime_root.join("stale/claude")).unwrap();
            made_platform::ensure_private_directory(&stale).unwrap();
            std::fs::write(stale.join("owner.lock"), "").unwrap();
            std::fs::write(stale.join("spool.jsonl"), "").unwrap();
        });
    let runtime_root = session.runtime.parent().unwrap().to_path_buf();
    assert!(
        !runtime_root.join("stale/claude").exists(),
        "the helper-start sweep removed the dead supervisor's spool"
    );
    let spool = made_remote::claude::spool_path(&session.runtime);
    assert!(spool.is_file());
    let mut wire = Vec::new();
    live::prompt_until(&mut stream, &mut wire);
    // The binding reaches the shell, and a Claude Code session ending does
    // not remove the spool.
    session.type_text(
        &mut stream,
        2,
        "printf '%s\\n' \"spool=$MADE_CLAUDE_SPOOL\"; printf '{\"sessionId\":\"s\",\"status\":\"ended\",\"pids\":[]}\\n' >> \"$MADE_CLAUDE_SPOOL\"\n",
    );
    live::output_until(
        &mut stream,
        &mut wire,
        &format!("spool={}", spool.display()),
    );
    thread::sleep(Duration::from_millis(300));
    assert!(spool.is_file(), "kept when only a Claude Code session ends");
    let claude_dir = spool.parent().unwrap().parent().unwrap().to_path_buf();
    session.close(stream);
    assert!(
        !claude_dir.exists(),
        "owned-session teardown removes the spool"
    );
}

#[test]
#[cfg(unix)]
fn claude_state_follows_the_completing_resnapshot_and_reattach_gets_a_fresh_snapshot() {
    let (mut session, mut stream) =
        live::Session::start_with(&["--noprofile", "--norc"], true, |_| {});
    let mut wire = Vec::new();
    live::prompt_until(&mut stream, &mut wire);
    // Pushes start only once the client asks for Claude Code state.
    session.request(&mut stream, 4, Operation::ClaudeState);
    let initial = live::frames_until(&mut stream, |operation| match operation {
        Operation::ClaudeSnapshot { snapshot } => Some(snapshot.clone()),
        _ => None,
    });
    assert!(initial.hooks_available && initial.sessions.is_empty());
    // A Claude Code stand-in under the tab's shell fires one hook record with
    // content fields Made must never relay.
    session.type_text(&mut stream, 2, "set +H\n");
    session.type_text(
        &mut stream,
        3,
        "sleep 30 & printf '{\"sessionId\":\"s1\",\"cwd\":\"%s\",\"event\":\"SessionStart\",\"status\":\"idle\",\"pids\":[%s],\"prompt\":\"MARKER-PROMPT-s1\"}\\n' \"$PWD\" \"$!\" >> \"$MADE_CLAUDE_SPOOL\"\n",
    );
    let first = live::frames_until(&mut stream, |operation| match operation {
        Operation::ClaudeEvent { snapshot } if !snapshot.sessions.is_empty() => {
            Some(snapshot.clone())
        }
        _ => None,
    });
    assert!(first.hooks_available);
    assert_eq!(first.sessions[0].session_id, "s1");
    let expected_cwd = session.workspace.as_os_str().as_encoded_bytes().to_vec();
    assert_eq!(
        first.sessions[0].cwd.as_ref().unwrap().as_bytes(),
        expected_cwd
    );

    // Reattach: a state request sent at once is answered only after the
    // completing resnapshot frame, with a fresh snapshot of the live state.
    drop(stream);
    thread::sleep(Duration::from_millis(100));
    let mut stream = session.reattach(2, 24, 80);
    session.request(&mut stream, 5, Operation::ClaudeState);
    let mut done_seen = false;
    let fresh = live::frames_until(&mut stream, |operation| match operation {
        Operation::TerminalOutput { done: true, .. } => {
            done_seen = true;
            None
        }
        Operation::ClaudeEvent { snapshot } | Operation::ClaudeSnapshot { snapshot } => {
            assert!(
                done_seen,
                "Claude Code state before the completing resnapshot frame"
            );
            Some(snapshot.clone())
        }
        _ => None,
    });
    assert_eq!(
        fresh.revision, 1,
        "a new epoch starts a fresh revision sequence"
    );
    assert_eq!(fresh.sessions, first.sessions);
    let encoded = serde_json::to_string(&fresh).unwrap();
    assert!(!encoded.contains("MARKER"));
    // A trigger is acknowledged; no claude is on this PATH, so nothing runs.
    session.request(&mut stream, 6, Operation::ClaudeTrigger);
    live::frames_until(&mut stream, |operation| {
        matches!(operation, Operation::Ack).then_some(())
    });
    session.type_text(&mut stream, 7, "kill %1\n");
    session.close(stream);
}

#[test]
#[cfg(unix)]
fn browser_reaches_the_attached_client_and_is_dropped_while_detached() {
    use made_platform::open_url::{BROWSER_ENV, ORIGINAL_BROWSER_ENV, URL_SOCKET_ENV};
    let (mut session, mut stream) = live::Session::start_with_env(
        &["--noprofile", "--norc"],
        false,
        |_| {},
        &[(BROWSER_ENV, "firefox")],
    );
    let mut wire = Vec::new();
    live::prompt_until(&mut stream, &mut wire);
    session.type_text(
        &mut stream,
        2,
        &format!(
            "echo \"orig=${ORIGINAL_BROWSER_ENV} helper=${{BROWSER##*/}} sock=${{{URL_SOCKET_ENV}:+set}}\"\n"
        ),
    );
    live::output_until(
        &mut stream,
        &mut wire,
        "orig=firefox helper=made-open sock=set",
    );

    // Attached: the request reaches the client and the helper exits 0.
    session.type_text(
        &mut stream,
        3,
        "\"$BROWSER\" 'https://example.com/login?x=1'; echo \"rc=$?\"\n",
    );
    let url = live::frames_until(&mut stream, |operation| match operation {
        Operation::OpenUrlRequest { url } => Some(url.clone()),
        _ => None,
    });
    assert_eq!(url, "https://example.com/login?x=1");
    live::output_until(&mut stream, &mut wire, "rc=0");

    // A rejected URL never leaves the child.
    session.type_text(
        &mut stream,
        4,
        "\"$BROWSER\" 'file:///etc/passwd'; echo \"bad=$?\"\n",
    );
    live::output_until(&mut stream, &mut wire, "bad=1");

    // Detached: the request is refused (the child falls back) and dropped.
    let marker = session.workspace.join("detached-rc");
    session.type_text(
        &mut stream,
        5,
        &format!(
            "sleep 1.5; \"$BROWSER\" https://example.com/while-detached; echo $? > '{}'\n",
            marker.display()
        ),
    );
    thread::sleep(Duration::from_millis(200));
    drop(stream);
    let limit = Instant::now() + Duration::from_secs(10);
    let rc = loop {
        if let Ok(text) = std::fs::read_to_string(&marker) {
            if !text.is_empty() {
                break text;
            }
        }
        assert!(Instant::now() < limit, "the detached helper never finished");
        thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(rc.trim(), "1", "no client attached: the helper must fail");

    // Reattach: the resnapshot and what follows never replay a URL request.
    let mut stream = session.reattach(2, 24, 80);
    let quiet_until = Instant::now() + Duration::from_millis(1500);
    let mut resnapshot_done = false;
    while Instant::now() < quiet_until {
        match made_remote::supervisor::read_envelope(&mut stream) {
            Ok(frame) => {
                assert!(
                    !matches!(frame.operation, Operation::OpenUrlRequest { .. }),
                    "a dropped URL request was replayed"
                );
                resnapshot_done |= matches!(
                    frame.operation,
                    Operation::TerminalOutput { done: true, .. }
                );
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => panic!("attachment socket failed: {error}"),
        }
    }
    assert!(resnapshot_done, "the reattach resnapshot completed");
    session.close(stream);
}

#[cfg(unix)]
mod frontend_exit {
    //! The real `made-remote --stdio` frontend between a pipe pair (what sshd
    //! provides) and a real supervisor.
    use super::*;
    use made_remote::supervisor::{
        capability_bytes, read_envelope, runtime_directory, write_envelope, ChildLaunch, Endpoint,
        Supervisor,
    };
    use std::ffi::OsString;
    use std::path::Path;
    use std::process::{Child, ChildStdin, Stdio};
    use std::sync::{Arc, Mutex};

    struct Setup {
        _temp: tempfile::TempDir,
        identity: Identity,
        endpoint: Endpoint,
        runner: Option<thread::JoinHandle<Result<(), ErrorCode>>>,
        home: std::path::PathBuf,
    }

    struct Frontend {
        child: Child,
        stdin: Option<ChildStdin>,
        stdout: Arc<Mutex<Vec<u8>>>,
        reader: Option<thread::JoinHandle<()>>,
        stderr: std::path::PathBuf,
    }

    fn raw_attach(setup: &Setup, epoch: u64) -> TcpStreamGuard {
        use std::io::Write;
        let mut identity = setup.identity.clone();
        identity.epoch = epoch;
        let mut stream = std::net::TcpStream::connect(setup.endpoint.addr).unwrap();
        stream.set_nodelay(true).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .write_all(&capability_bytes(&identity).unwrap())
            .unwrap();
        stream.write_all(&identity.authority.0).unwrap();
        stream.write_all(&identity.epoch.to_be_bytes()).unwrap();
        let first = if epoch == 1 {
            Operation::Open {
                directory: RemotePath::new(
                    setup
                        .home
                        .join("work")
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec(),
                )
                .unwrap(),
                target: LaunchTarget::Shell,
                rows: 24,
                cols: 80,
            }
        } else {
            Operation::Attach { rows: 24, cols: 80 }
        };
        write_envelope(&mut stream, &WireEnvelope::new(identity, 1, first)).unwrap();
        loop {
            let frame = read_envelope(&mut stream).expect("attach reply");
            if matches!(frame.operation, Operation::Attached) {
                break;
            }
        }
        TcpStreamGuard(stream)
    }

    struct TcpStreamGuard(std::net::TcpStream);

    fn setup() -> Setup {
        let temp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(temp.path()).unwrap();
        let workspace = home.join("work");
        std::fs::create_dir_all(&workspace).unwrap();
        // The frontend resolves its data directory from this HOME alone.
        let mut inputs =
            made_platform::PathsInputs::from_env(made_platform::PlatformFamily::current());
        inputs.home = Some(home.clone());
        inputs.xdg_data_home = None;
        inputs.xdg_state_home = None;
        inputs.xdg_config_home = None;
        inputs.xdg_runtime_dir = None;
        let paths = made_platform::AppPaths::resolve(&inputs).unwrap();
        let identity = Identity {
            authority: AuthorityId::random().unwrap(),
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let runtime = runtime_directory(&paths.data_dir, &identity).unwrap();
        made_platform::ensure_private_directory(&runtime).unwrap();
        let first = WireEnvelope::new(
            identity.clone(),
            1,
            Operation::Open {
                directory: RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec())
                    .unwrap(),
                target: LaunchTarget::Shell,
                rows: 24,
                cols: 80,
            },
        );
        let env: Vec<(OsString, OsString)> = vec![
            ("HOME".into(), home.clone().into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("TERM".into(), "xterm-256color".into()),
        ];
        let supervisor = Supervisor::create(
            &first,
            runtime.clone(),
            &paths.data_dir,
            Path::new(env!("CARGO_BIN_EXE_made-remote")),
            ChildLaunch {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "printf LAST-BYTES; sleep 60".into()],
                cwd: workspace,
                env,
            },
            None,
        )
        .expect("supervisor create");
        let runner = thread::spawn(move || supervisor.run());
        let limit = Instant::now() + Duration::from_secs(15);
        let endpoint: Endpoint = loop {
            assert!(Instant::now() < limit, "endpoint.json was never published");
            if let Ok(bytes) = std::fs::read(runtime.join("endpoint.json")) {
                break serde_json::from_slice(&bytes).expect("endpoint");
            }
            thread::sleep(Duration::from_millis(20));
        };
        let setup = Setup {
            _temp: temp,
            identity,
            endpoint,
            runner: Some(runner),
            home,
        };
        // The first attachment Opens the session and then goes away.
        drop(raw_attach(&setup, 1));
        thread::sleep(Duration::from_millis(200));
        setup
    }

    impl Setup {
        /// Starts the real frontend and waits until it is attached.
        fn frontend(&self, epoch: u64) -> Frontend {
            let stderr = self.home.join(format!("frontend-{epoch}.err"));
            let mut child = Command::new(env!("CARGO_BIN_EXE_made-remote"))
                .arg("--stdio")
                .env_clear()
                .env("HOME", &self.home)
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(std::fs::File::create(&stderr).unwrap())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            let mut stdout = child.stdout.take().unwrap();
            let mut identity = self.identity.clone();
            identity.epoch = epoch;
            write_envelope(
                &mut stdin,
                &WireEnvelope::new(identity, 1, Operation::Attach { rows: 24, cols: 80 }),
            )
            .unwrap();
            let collected = Arc::new(Mutex::new(Vec::new()));
            let sink = collected.clone();
            let reader = thread::spawn(move || {
                use std::io::Read;
                let mut buffer = [0u8; 8192];
                while let Ok(read) = stdout.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    sink.lock().unwrap().extend_from_slice(&buffer[..read]);
                }
            });
            let frontend = Frontend {
                child,
                stdin: Some(stdin),
                stdout: collected,
                reader: Some(reader),
                stderr,
            };
            let limit = Instant::now() + Duration::from_secs(15);
            while !frontend.frames().iter().any(|frame| {
                matches!(
                    frame.operation,
                    Operation::TerminalOutput { done: true, .. }
                )
            }) {
                assert!(
                    Instant::now() < limit,
                    "the frontend never finished attaching"
                );
                thread::sleep(Duration::from_millis(20));
            }
            frontend
        }

        fn close(mut self, stream: TcpStreamGuard) {
            let mut stream = stream.0;
            let mut identity = self.identity.clone();
            identity.epoch = 3;
            let _ = write_envelope(
                &mut stream,
                &WireEnvelope::new(identity, 9_999, Operation::Close),
            );
            if let Some(runner) = self.runner.take() {
                let _ = runner.join();
            }
        }
    }

    impl Frontend {
        fn frames(&self) -> Vec<WireEnvelope> {
            let bytes = self.stdout.lock().unwrap().clone();
            let mut decoder = FrameDecoder::new();
            let mut frames = Vec::new();
            let mut offset = 0;
            while offset < bytes.len() {
                let Ok((used, frame)) = decoder.push(&bytes[offset..]) else {
                    break;
                };
                offset += used;
                frames.extend(frame);
            }
            frames
        }

        /// How the frontend ended within `within`, with whatever it wrote to
        /// stderr; `None` when it is still running.
        fn ended_within(&mut self, within: Duration) -> Option<(Option<i32>, String)> {
            let limit = Instant::now() + within;
            while Instant::now() < limit {
                if let Some(status) = self.child.try_wait().unwrap() {
                    let stderr = std::fs::read_to_string(&self.stderr).unwrap_or_default();
                    return Some((status.code(), stderr));
                }
                thread::sleep(Duration::from_millis(10));
            }
            None
        }

        fn finish(mut self) -> Vec<WireEnvelope> {
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
            self.frames()
        }
    }

    #[test]
    fn the_frontend_ends_promptly_when_the_supervisor_closes_the_socket() {
        let setup = setup();
        let mut frontend = setup.frontend(2);
        // A newer attachment replaces this one: the supervisor closes its
        // socket. The client writes nothing more and its stdin stays open.
        let newer = raw_attach(&setup, 3);
        let ended = frontend.ended_within(Duration::from_secs(1));
        let stdin_open = frontend.stdin.is_some();
        let frames = frontend.finish();
        let (code, stderr) = ended.expect("the frontend stayed up after the supervisor closed it");
        assert!(stdin_open);
        assert_eq!(code, Some(1));
        assert!(
            stderr.contains("attachment ended: supervisor closed, UnexpectedEof"),
            "{stderr:?}"
        );
        assert!(
            made_platform::ssh::classify_ssh_stderr(stderr.as_bytes()).kind()
                == made_platform::ssh::SshFailureKind::Io
        );
        // Everything sent before the close reached stdout.
        let output: Vec<u8> = frames
            .iter()
            .filter_map(|frame| match &frame.operation {
                Operation::TerminalOutput { data, .. } => Some(data.as_bytes().to_vec()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(output.windows(10).any(|window| window == b"LAST-BYTES"));
        setup.close(newer);
    }

    #[test]
    fn a_confirmed_close_ends_the_frontend_cleanly_without_a_client_write_after_it() {
        let setup = setup();
        let mut frontend = setup.frontend(2);
        let mut identity = setup.identity.clone();
        identity.epoch = 2;
        let mut stdin = frontend.stdin.take().unwrap();
        write_envelope(
            &mut stdin,
            &WireEnvelope::new(identity, 2, Operation::Close),
        )
        .unwrap();
        // stdin stays open: only the supervisor's end can finish the frontend.
        let ended = frontend.ended_within(Duration::from_secs(2));
        let frames = frontend.finish();
        drop(stdin);
        let (code, stderr) = ended.expect("the frontend stayed up after Closed");
        assert_eq!(code, Some(0), "{stderr:?}");
        assert_eq!(stderr, "");
        assert!(frames
            .iter()
            .any(|frame| matches!(frame.operation, Operation::Closed { confirmed: true })));
    }

    #[test]
    fn a_session_that_is_gone_ends_the_attach_with_its_own_exit_code_and_marker() {
        let home = tempfile::tempdir().unwrap();
        let identity = Identity {
            authority: AuthorityId::random().unwrap(),
            tab: TabCapability::random().unwrap(),
            epoch: 2,
            generation: 1,
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_made-remote"))
            .arg("--stdio")
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        write_envelope(
            &mut stdin,
            &WireEnvelope::new(identity, 1, Operation::Attach { rows: 24, cols: 80 }),
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(76));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(stderr.trim(), "MADE-SESSION-UNAVAILABLE");
        assert_eq!(
            made_platform::ssh::classify_ssh_stderr(stderr.as_bytes()).kind(),
            made_platform::ssh::SshFailureKind::SessionUnavailable
        );
    }

    #[test]
    fn only_a_missing_endpoint_of_an_attach_is_a_gone_session() {
        let home = tempfile::tempdir().unwrap();
        let home_path = std::fs::canonicalize(home.path()).unwrap();
        let mut inputs =
            made_platform::PathsInputs::from_env(made_platform::PlatformFamily::current());
        inputs.home = Some(home_path.clone());
        inputs.xdg_data_home = None;
        inputs.xdg_state_home = None;
        inputs.xdg_config_home = None;
        inputs.xdg_runtime_dir = None;
        let paths = made_platform::AppPaths::resolve(&inputs).unwrap();
        let identity = Identity {
            authority: AuthorityId::random().unwrap(),
            tab: TabCapability::random().unwrap(),
            epoch: 2,
            generation: 1,
        };
        // The endpoint is a symlink: the private reader refuses it, which is
        // an error and not an absent endpoint.
        let runtime = runtime_directory(&paths.data_dir, &identity).unwrap();
        made_platform::ensure_private_directory(&runtime).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", runtime.join("endpoint.json")).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_made-remote"))
            .arg("--stdio")
            .env_clear()
            .env("HOME", &home_path)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        write_envelope(
            &mut stdin,
            &WireEnvelope::new(identity, 1, Operation::Attach { rows: 24, cols: 80 }),
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("MADE-SESSION-UNAVAILABLE"));
    }

    #[test]
    fn the_client_ending_stdin_still_flushes_and_exits_cleanly() {
        let setup = setup();
        let mut frontend = setup.frontend(2);
        drop(frontend.stdin.take());
        let (code, stderr) = frontend
            .ended_within(Duration::from_secs(2))
            .expect("the frontend ignored the end of stdin");
        assert_eq!(code, Some(0), "{stderr:?}");
        assert_eq!(stderr, "");
        let frames = frontend.finish();
        assert!(frames
            .iter()
            .any(|frame| matches!(frame.operation, Operation::Attached)));
        let keeper = raw_attach(&setup, 3);
        setup.close(keeper);
    }
}
