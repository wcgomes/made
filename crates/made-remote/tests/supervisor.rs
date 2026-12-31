//! Native supervisor tests. tmux is absent from the owner and from these cases.
//! The PTY spawn case is Unix-only; Windows remotes are unsupported and that
//! test is not treated as a pass there.
#[cfg(unix)]
mod frames;
#[cfg(unix)]
#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

#[cfg(unix)]
use isolated_home::isolated;

#[cfg(unix)]
use made_platform::PtySize;
#[cfg(unix)]
use made_remote::supervisor::NativeSession;
use made_remote::{
    protocol::*,
    supervisor::{
        generation_exempt, live_terminal_output, next_snapshot_frame, reply_frame,
        transport_matches, writer_loop, Bell, Lease, VtState, WriterSignals, SCROLLBACK_LINES,
    },
};
#[cfg(unix)]
use made_terminal::PtyOptions;
use made_terminal::{MouseMode, TerminalCore, TerminalSize};
use std::io::Read;
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::process::Command;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc,
};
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
    let (queued, signals) = writer_signals();
    let writer = thread::spawn(move || {
        writer_loop(
            server,
            control_rx,
            data_rx,
            &AtomicUsize::new(0),
            &AtomicUsize::new(0),
            &signals,
        )
    });
    let identity = test_identity();
    for (id, operation) in [
        (1, Operation::Ack),
        (2, repeated_claude_session_id()),
        (3, Operation::Ack),
    ] {
        control_tx
            .send(WireEnvelope::new(identity.clone(), id, operation))
            .unwrap();
        queued.ring();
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
    queued.ring();
    writer.join().unwrap();
}

/// The writer's bell, and the signals of a writer that tells no loop.
fn writer_signals() -> (Arc<Bell>, WriterSignals) {
    let queued = Arc::new(Bell::default());
    let signals = WriterSignals {
        queued: Arc::clone(&queued),
        drained: None,
        passes: None,
    };
    (queued, signals)
}

/// A refused frame of a reply in parts gives its place back like a written
/// one: a place that stays taken would hold every later part.
#[test]
fn a_refused_frame_of_a_reply_in_parts_gives_its_place_back() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let (control_tx, control_rx) = mpsc::sync_channel(8);
    let (data_tx, data_rx) = mpsc::sync_channel(8);
    let places = Arc::new(AtomicUsize::new(1));
    let taken = Arc::clone(&places);
    let (queued, signals) = writer_signals();
    let writer = thread::spawn(move || {
        writer_loop(
            server,
            control_rx,
            data_rx,
            &taken,
            &AtomicUsize::new(usize::MAX),
            &signals,
        )
    });
    let refused = Operation::DocumentImageResult {
        document: RemotePath::new(b"/project/a.md".to_vec()).unwrap(),
        target: LinkBytes::new("a.png").unwrap(),
        state: MediaState::NotMedia,
        size: 0,
        offset: 0,
        data: Chunk::new(Vec::new()).unwrap(),
        done: true,
    };
    let identity = test_identity();
    for (id, operation) in [(1, refused), (2, Operation::Ack)] {
        let frame = WireEnvelope::new(identity.clone(), id, operation);
        assert_eq!(encode(&frame).is_err(), id == 1);
        control_tx.send(frame).unwrap();
        queued.ring();
    }
    // The frame behind it is there: the refused one is done with.
    let mut byte = [0; 1];
    peer.read_exact(&mut byte).unwrap();
    assert_eq!(places.load(Ordering::Relaxed), 0);
    drop((control_tx, data_tx));
    queued.ring();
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

/// What a fake git waits for until the test lets it go on. It ends with its
/// test, however that ends: a failing test opens it, and where the test was
/// killed the folder goes or the wait has its limit. Declared after what it
/// holds up, it is dropped first.
#[cfg(unix)]
struct Gate {
    open: std::path::PathBuf,
}

#[cfg(unix)]
impl Gate {
    /// The gate of the fake git that [`Self::wait`] in `base` is part of.
    fn of(base: &std::path::Path) -> Self {
        Self {
            open: base.join("gate-open"),
        }
    }

    /// Shell that waits for the gate in `base`, for five minutes at most.
    fn wait(base: &std::path::Path) -> String {
        format!(
            "n=0; while [ -d '{0}' ] && [ ! -e '{0}/gate-open' ] && [ $n -lt 3000 ]; do sleep 0.1; n=$((n+1)); done; [ -d '{0}' ] || exit 1",
            base.display()
        )
    }

    fn open(&self) {
        std::fs::write(&self.open, "").unwrap();
    }

    fn shut(&self) {
        std::fs::remove_file(&self.open).unwrap();
    }
}

#[cfg(unix)]
impl Drop for Gate {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.open, "");
    }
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
    if isolated("attached_reader_survives_idle_reads_and_close_confirms_over_a_real_socket") {
        return;
    }
    use crate::frames::read_envelope;
    use made_remote::supervisor::{
        capability_bytes, write_envelope, ChildLaunch, Endpoint, Supervisor,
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
            resume: None,
            directory: RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec()).unwrap(),
            target: LaunchTarget::Shell,
            rows: 24,
            cols: 80,
            chat: false,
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
    let Operation::Closed {
        confirmed,
        write_continues,
    } = closed.operation
    else {
        panic!("expected Closed")
    };
    assert!(confirmed, "close was not confirmed");
    assert!(!write_continues, "no branch write was running");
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
    use crate::frames::read_envelope;
    use made_remote::supervisor::{
        capability_bytes, write_envelope, ChildLaunch, Endpoint, Supervisor,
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
            Self::start_custom(args, claude_spool, plant, extra, |_| {}, None)
        }

        /// Like [`Self::start_with_env`], with `prepare` run on the workspace
        /// before the supervisor starts and `git` replacing the runner the
        /// supervisor uses for every read and write.
        pub fn start_custom(
            args: &[&str],
            claude_spool: bool,
            plant: impl FnOnce(&Path),
            extra: &[(&str, &str)],
            prepare: impl FnOnce(&Path),
            git: Option<made_remote::git::GitRunner>,
        ) -> (Self, TcpStream) {
            Self::start_tuned(
                args,
                claude_spool,
                plant,
                extra,
                prepare,
                |supervisor| match git {
                    Some(git) => supervisor.with_git_runner(git),
                    None => supervisor,
                },
            )
        }

        /// Like [`Self::start_custom`], with `tune` applied to the supervisor
        /// before it runs.
        pub fn start_tuned(
            args: &[&str],
            claude_spool: bool,
            plant: impl FnOnce(&Path),
            extra: &[(&str, &str)],
            prepare: impl FnOnce(&Path),
            tune: impl FnOnce(Supervisor) -> Supervisor,
        ) -> (Self, TcpStream) {
            let temp = tempfile::tempdir().unwrap();
            let workspace = std::fs::canonicalize(temp.path()).unwrap().join("work");
            std::fs::create_dir_all(&workspace).unwrap();
            prepare(&workspace);
            Self::start_in(temp, workspace, args, claude_spool, plant, extra, tune)
        }

        /// A session of its own in `workspace`, whatever ran there before;
        /// `temp` holds its runtime.
        pub fn start_in(
            temp: tempfile::TempDir,
            workspace: PathBuf,
            args: &[&str],
            claude_spool: bool,
            plant: impl FnOnce(&Path),
            extra: &[(&str, &str)],
            tune: impl FnOnce(Supervisor) -> Supervisor,
        ) -> (Self, TcpStream) {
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
                    resume: None,
                    directory: RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec())
                        .unwrap(),
                    target: LaunchTarget::Shell,
                    rows: 24,
                    cols: 80,
                    chat: false,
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
            let supervisor = tune(supervisor);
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

        pub fn identity(&self) -> Identity {
            self.identity.clone()
        }

        /// Send a request and return the frames that answer it.
        pub fn ask(&self, stream: &mut TcpStream, id: u64, operation: Operation) -> Vec<Operation> {
            self.request(stream, id, operation);
            reply_to(stream, id)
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

        pub fn close(self, stream: TcpStream) {
            self.close_reporting(stream);
        }

        /// Whether the supervisor has not ended.
        pub fn is_running(&self) -> bool {
            self.runner
                .as_ref()
                .is_some_and(|runner| !runner.is_finished())
        }

        /// Connect to the supervisor's listener and leave: the listener has
        /// something to accept, so the loop looks at it.
        pub fn knock(&self) {
            drop(TcpStream::connect(self.endpoint.addr).expect("knock"));
        }

        /// Wait for the supervisor to end by itself.
        pub fn ended(&mut self) {
            let _ = self.result();
        }

        /// What the supervisor ended with.
        pub fn result(&mut self) -> Option<Result<(), ErrorCode>> {
            self.runner.take().and_then(|runner| runner.join().ok())
        }

        /// Close the tab and return what the supervisor answered.
        pub fn close_reporting(mut self, stream: TcpStream) -> Operation {
            self.close_held(stream)
        }

        /// Like [`Self::close_reporting`], and the workspace stays.
        pub fn close_held(&mut self, stream: TcpStream) -> Operation {
            let closed = self.close_asked(stream);
            self.ended();
            closed
        }

        /// Like [`Self::close_held`], without waiting for the supervisor's end.
        pub fn close_asked(&mut self, mut stream: TcpStream) -> Operation {
            write_envelope(
                &mut stream,
                &WireEnvelope::new(self.identity.clone(), 9_999, Operation::Close),
            )
            .expect("send close");
            let closed = frames_until(&mut stream, |operation| {
                matches!(operation, Operation::Closed { .. }).then(|| operation.clone())
            });
            drop(stream);
            closed
        }
    }

    /// Every frame answering request `id`, up to and including the final one.
    /// Terminal output and other pushes in between are skipped.
    pub fn reply_to(stream: &mut TcpStream, id: u64) -> Vec<Operation> {
        let limit = Instant::now() + Duration::from_secs(30);
        let mut frames = Vec::new();
        loop {
            assert!(
                Instant::now() < limit,
                "deadline waiting for the reply to request {id}"
            );
            match read_envelope(stream) {
                Ok(frame) if frame.request_id == id => {
                    let last = match &frame.operation {
                        Operation::DocumentResult { done, .. }
                        | Operation::MediaResult { done, .. }
                        | Operation::DocumentImageResult { done, .. }
                        | Operation::DiffResult { done, .. }
                        | Operation::BranchListResult { done, .. } => *done,
                        _ => true,
                    };
                    frames.push(frame.operation);
                    if last {
                        return frames;
                    }
                }
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(error) => panic!("attachment socket failed: {error}"),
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
    if isolated("shell_cwd_follows_cd_into_a_path_with_spaces_and_non_ascii") {
        return;
    }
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
    if isolated("non_ascii_input_reaches_a_remote_shell_that_started_without_a_locale") {
        return;
    }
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
    if isolated("reattach_makes_a_full_screen_child_repaint") {
        return;
    }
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
    if isolated("reattach_restores_the_shell_cwd_the_client_forgot") {
        return;
    }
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
    if isolated("a_bound_spool_lives_with_the_managed_session_and_goes_with_its_teardown") {
        return;
    }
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
    if isolated("claude_state_follows_the_completing_resnapshot_and_reattach_gets_a_fresh_snapshot")
    {
        return;
    }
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
    if isolated("browser_reaches_the_attached_client_and_is_dropped_while_detached") {
        return;
    }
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
        match crate::frames::read_envelope(&mut stream) {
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

// ── Editing, media, file operations, diff and branches over the real supervisor (F3) ──

#[cfg(unix)]
mod editing {
    use super::*;
    use made_remote::{
        git::{GitLimits, GitRunner},
        git_branch::{BranchListRead, BranchOutcome, BranchWrite},
        git_diff::DiffSide,
        git_history::{HistoryQuery, HistoryRead},
    };
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        process::Command,
    };

    fn git(directory: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args([
                "-c",
                "user.name=Made Test",
                "-c",
                "user.email=made@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn head(directory: &Path) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(["symbolic-ref", "--short", "HEAD"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// A repository as the workspace itself, with hooks that would write
    /// `marker` if git ever ran them, installed after the setup commits.
    fn repository_with_hooks(workspace: &Path, marker: &Path) {
        git(workspace, &["init", "-q", "-b", "main"]);
        fs::write(workspace.join("a.txt"), "one\n").unwrap();
        fs::write(workspace.join("b.txt"), "two\n").unwrap();
        git(workspace, &["add", "-A"]);
        git(workspace, &["commit", "-q", "-m", "first"]);
        git(workspace, &["branch", "merged"]);
        git(workspace, &["switch", "-q", "-c", "unmerged"]);
        fs::write(workspace.join("b.txt"), "unmerged work\n").unwrap();
        git(workspace, &["commit", "-q", "-am", "unmerged"]);
        git(workspace, &["switch", "-q", "main"]);
        let hooks = workspace.join(".git/hooks");
        let outside_hooks = workspace.join(".git/elsewhere");
        fs::create_dir_all(&outside_hooks).unwrap();
        for directory in [&hooks, &outside_hooks] {
            for hook in [
                "post-checkout",
                "reference-transaction",
                "post-index-change",
                "pre-commit",
            ] {
                let path = directory.join(hook);
                fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        // Hooks git 2.54 and later read from configuration, which a hooks
        // directory or path override does not disable.
        let command = format!("touch '{}'", marker.display());
        git(workspace, &["config", "hook.mark.command", &command]);
        for event in [
            "reference-transaction",
            "post-checkout",
            "post-index-change",
        ] {
            git(workspace, &["config", "--add", "hook.mark.event", event]);
        }
        // A hooks path override that git would honor.
        git(
            workspace,
            &["config", "core.hooksPath", outside_hooks.to_str().unwrap()],
        );
    }

    fn marker_for(workspace: &Path) -> PathBuf {
        workspace.parent().unwrap().join("hook-marker")
    }

    fn path_in(session: &live::Session, relative: &str) -> RemotePath {
        let path = if relative.is_empty() {
            session.workspace.clone()
        } else {
            session.workspace.join(relative)
        };
        RemotePath::new(path.as_os_str().as_encoded_bytes().to_vec()).unwrap()
    }

    fn started(frames: &[Operation]) -> (u64, bool) {
        match frames {
            [Operation::BranchWriteStarted { write_id, fresh }] => (*write_id, *fresh),
            other => panic!("expected an acknowledgement: {other:?}"),
        }
    }

    fn status(
        session: &live::Session,
        stream: &mut std::net::TcpStream,
        id: u64,
        write: u64,
    ) -> WriteState {
        match session
            .ask(stream, id, Operation::BranchWriteStatus { write_id: write })
            .as_slice()
        {
            [Operation::BranchWriteState { write_id, state }] => {
                assert_eq!(*write_id, write);
                state.clone()
            }
            other => panic!("expected a status: {other:?}"),
        }
    }

    fn wait_finished(
        session: &live::Session,
        stream: &mut std::net::TcpStream,
        first_id: u64,
        write: u64,
        within: Duration,
    ) -> BranchOutcome {
        let limit = Instant::now() + within;
        let mut id = first_id;
        loop {
            match status(session, stream, id, write) {
                WriteState::Finished { outcome } => return outcome,
                WriteState::Running => {}
                WriteState::Unknown => panic!("a running write became unknown"),
            }
            assert!(Instant::now() < limit, "the write never finished");
            id += 1;
            thread::sleep(WRITE_POLL_INTERVAL / 4);
        }
    }

    #[test]
    fn the_new_operations_are_tab_and_generation_scoped_and_capabilities_advertise_them() {
        if crate::isolated_home::isolated("editing::the_new_operations_are_tab_and_generation_scoped_and_capabilities_advertise_them") {
            return;
        }
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| fs::write(workspace.join("a.txt"), "x").unwrap(),
            None,
        );
        let caps = session.ask(&mut stream, 2, Operation::Capabilities);
        let [Operation::CapabilitiesResult { capabilities }] = caps.as_slice() else {
            panic!("capabilities")
        };
        assert!(capabilities.editing && capabilities.media && capabilities.file_ops);
        assert!(capabilities.git_diff && capabilities.git_branches);
        assert!(capabilities.git_branch_delete);
        assert!(capabilities.git_history);
        assert!(capabilities.git_worktrees);
        assert!(capabilities.git_discard);
        assert_eq!(capabilities.helper_version, env!("CARGO_PKG_VERSION"));
        // Served for the current generation.
        let ok = session.ask(
            &mut stream,
            3,
            Operation::DocumentOpen {
                path: path_in(&session, "a.txt"),
                grant: None,
            },
        );
        assert!(matches!(
            ok.as_slice(),
            [Operation::DocumentResult {
                kind: PreviewKind::Text,
                ..
            }]
        ));
        // Another generation, tab or epoch is refused before any filesystem
        // access, for every operation that reads or writes.
        let mut stale = session.identity();
        stale.generation += 5;
        let mut foreign_tab = session.identity();
        foreign_tab.tab = TabCapability::random().unwrap();
        let mut foreign_epoch = session.identity();
        foreign_epoch.epoch += 1;
        for (index, (identity, operation)) in [
            (
                &stale,
                Operation::DocumentOpen {
                    path: path_in(&session, "a.txt"),
                    grant: None,
                },
            ),
            (
                &stale,
                Operation::FileCreate {
                    folder: path_in(&session, ""),
                    name: "created".into(),
                    directory: false,
                },
            ),
            (
                &stale,
                Operation::DeletePermanent {
                    path: path_in(&session, "a.txt"),
                    recheck: false,
                },
            ),
            (
                &foreign_tab,
                Operation::MediaRead {
                    path: path_in(&session, "a.png"),
                    grant: None,
                },
            ),
            (&foreign_epoch, Operation::BranchRead),
            (&stale, Operation::WorktreeCountsRead),
            (&foreign_tab, Operation::WorktreeCountsRead),
        ]
        .into_iter()
        .enumerate()
        {
            let id = 20 + index as u64;
            made_remote::supervisor::write_envelope(
                &mut stream,
                &WireEnvelope::new(identity.clone(), id, operation),
            )
            .unwrap();
            let reply = live::reply_to(&mut stream, id);
            assert_eq!(
                reply,
                vec![Operation::Error {
                    code: ErrorCode::Stale
                }],
                "request {index}"
            );
        }
        assert!(session.workspace.join("a.txt").exists());
        assert!(!session.workspace.join("created").exists());
        session.close(stream);
    }

    #[test]
    fn saves_and_file_operations_come_only_from_client_requests_and_are_never_replayed_after_reattach(
    ) {
        if crate::isolated_home::isolated("editing::saves_and_file_operations_come_only_from_client_requests_and_are_never_replayed_after_reattach") {
            return;
        }
        let (mut session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| fs::write(workspace.join("doc.txt"), "original\r\n").unwrap(),
            None,
        );
        let path = path_in(&session, "doc.txt");
        let Some(Operation::DocumentResult {
            version: Some(version),
            ..
        }) = session
            .ask(
                &mut stream,
                2,
                Operation::DocumentOpen {
                    path: path.clone(),
                    grant: None,
                },
            )
            .into_iter()
            .next()
        else {
            panic!("the document opens with a version")
        };
        // Opening and idling write nothing.
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            fs::read(session.workspace.join("doc.txt")).unwrap(),
            b"original\r\n"
        );

        // A chunked save over the socket is byte exact, CRLF kept.
        let edited: Vec<u8> = b"edited line\r\n".repeat(12_000);
        assert!(edited.len() > 2 * MAX_CHUNK_BYTES);
        let begin = |id, total: u64| Operation::SaveBegin {
            save_id: id,
            path: path.clone(),
            expected: version,
            overwrite: false,
            owner: None,
            total,
        };
        assert_eq!(
            session.ask(&mut stream, 3, begin(1, edited.len() as u64)),
            vec![Operation::Ack]
        );
        for (index, piece) in edited.chunks(MAX_CHUNK_BYTES).enumerate() {
            let reply = session.ask(
                &mut stream,
                10 + index as u64,
                Operation::SaveChunk {
                    save_id: 1,
                    offset: (index * MAX_CHUNK_BYTES) as u64,
                    data: Chunk::new(piece.to_vec()).unwrap(),
                },
            );
            assert_eq!(reply, vec![Operation::Ack]);
        }
        let reply = session.ask(&mut stream, 50, Operation::SaveCommit { save_id: 1 });
        let [Operation::SaveResult {
            outcome: SaveWire::Saved { version: saved, .. },
            ..
        }] = reply.as_slice()
        else {
            panic!("the save completes: {reply:?}")
        };
        let saved = *saved;
        assert_eq!(fs::read(session.workspace.join("doc.txt")).unwrap(), edited);

        // A save the dropped connection began is never completed by the next
        // one, and nothing reaches the file without a fresh client request.
        assert_eq!(
            session.ask(&mut stream, 60, {
                Operation::SaveBegin {
                    save_id: 2,
                    path: path.clone(),
                    expected: saved,
                    overwrite: true,
                    owner: None,
                    total: 5,
                }
            }),
            vec![Operation::Ack]
        );
        assert_eq!(
            session.ask(
                &mut stream,
                61,
                Operation::SaveChunk {
                    save_id: 2,
                    offset: 0,
                    data: Chunk::new(b"ghost".to_vec()).unwrap(),
                },
            ),
            vec![Operation::Ack]
        );
        drop(stream);
        thread::sleep(Duration::from_millis(300));
        let mut stream = session.reattach(2, 24, 80);
        live::frames_until(&mut stream, |op| {
            matches!(op, Operation::Attached).then_some(())
        });
        // The replay attempt: only the commit, as a replayed client would send.
        assert_eq!(
            session.ask(&mut stream, 62, Operation::SaveCommit { save_id: 2 }),
            vec![Operation::Error {
                code: ErrorCode::InvalidRequest
            }]
        );
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            fs::read(session.workspace.join("doc.txt")).unwrap(),
            edited,
            "nothing was written after the reattach"
        );
        // A fresh save then succeeds, or reports a conflict.
        assert_eq!(
            session.ask(&mut stream, 63, begin(3, 3)),
            vec![Operation::Ack]
        );
        // `version` is the stale basis: the file was saved since.
        assert_eq!(
            session.ask(
                &mut stream,
                64,
                Operation::SaveChunk {
                    save_id: 3,
                    offset: 0,
                    data: Chunk::new(b"new".to_vec()).unwrap(),
                },
            ),
            vec![Operation::Ack]
        );
        let reply = session.ask(&mut stream, 65, Operation::SaveCommit { save_id: 3 });
        assert!(
            matches!(
                reply.as_slice(),
                [Operation::SaveResult {
                    outcome: SaveWire::Conflict { .. },
                    ..
                }]
            ),
            "{reply:?}"
        );
        assert_eq!(fs::read(session.workspace.join("doc.txt")).unwrap(), edited);
        // File operations run on request.
        let reply = session.ask(
            &mut stream,
            70,
            Operation::FileCreate {
                folder: path_in(&session, ""),
                name: "made.txt".into(),
                directory: false,
            },
        );
        assert!(matches!(
            reply.as_slice(),
            [Operation::FileOpResult {
                reply: FileOpReply::Done {
                    done: FileOpWire::Created { .. }
                }
            }]
        ));
        assert!(session.workspace.join("made.txt").is_file());
        session.close(stream);
    }

    #[test]
    fn large_media_reads_stream_in_order_under_backpressure_and_over_cap_files_send_no_bytes() {
        if crate::isolated_home::isolated("editing::large_media_reads_stream_in_order_under_backpressure_and_over_cap_files_send_no_bytes") {
            return;
        }
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
                png.resize(MAX_MEDIA_BYTES as usize, 9);
                fs::write(workspace.join("big.png"), png).unwrap();
                let huge = fs::File::create(workspace.join("huge.png")).unwrap();
                huge.set_len(20 * 1024 * 1024).unwrap();
            },
            None,
        );
        let frames = session.ask(
            &mut stream,
            2,
            Operation::MediaRead {
                path: path_in(&session, "big.png"),
                grant: None,
            },
        );
        assert_eq!(
            frames.len() as u64,
            MAX_MEDIA_BYTES.div_ceil(MAX_CHUNK_BYTES as u64),
            "every frame of a 16 MiB read arrives"
        );
        let mut next = 0u64;
        for frame in &frames {
            let Operation::MediaResult {
                state: MediaState::Loaded,
                size,
                offset,
                data,
                ..
            } = frame
            else {
                panic!("MediaResult")
            };
            assert_eq!((*size, *offset), (MAX_MEDIA_BYTES, next));
            next += data.as_bytes().len() as u64;
        }
        assert_eq!(next, MAX_MEDIA_BYTES);
        let frames = session.ask(
            &mut stream,
            3,
            Operation::MediaRead {
                path: path_in(&session, "huge.png"),
                grant: None,
            },
        );
        assert!(matches!(
            frames.as_slice(),
            [Operation::MediaResult {
                state: MediaState::TooLarge,
                size,
                data,
                ..
            }] if *size == 20 * 1024 * 1024 && data.as_bytes().is_empty()
        ));
        session.close(stream);
    }

    /// Terminal output fills the queue of a client that reads slowly. What the
    /// browsers have to say waits then, and the connection stays. It waits
    /// behind little: on a slow connection that is what a Ctrl-C waits for too.
    #[test]
    fn a_browser_message_waits_behind_a_flood_of_output() {
        if crate::isolated_home::isolated(
            "editing::a_browser_message_waits_behind_a_flood_of_output",
        ) {
            return;
        }
        let folder = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        let places = made_remote::browser_host::Places {
            data: folder.path().join("data"),
            run: folder.path().join("run"),
            former_run: folder.path().join("former"),
            chrome: || None,
            home: folder.path().join("home"),
        };
        let host = made_remote::browser_host::BrowserHost::start(places, None).unwrap();
        let (session, mut stream) = live::Session::start_tuned(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |_| {},
            |supervisor| supervisor.with_browser(Some(host)),
        );
        session.type_text(&mut stream, 2, "yes 'a line of a flood of output'\n");
        thread::sleep(Duration::from_secs(3));
        let hello = made_remote::browser_link::ToHost::Hello {
            density: 1.0,
            offered: String::new(),
            shown: Vec::new(),
            nameless: None,
        };
        let mut message = serde_json::to_vec(&hello).unwrap();
        message.push(0);
        let mut data = u32::try_from(message.len()).unwrap().to_be_bytes().to_vec();
        data.extend(message);
        let data = Chunk::new(data).unwrap();
        session.request(&mut stream, 3, Operation::BrowserLink { credit: 0, data });
        thread::sleep(Duration::from_secs(1));

        let limit = Instant::now() + Duration::from_secs(30);
        let mut before = 0;
        let answer = loop {
            assert!(Instant::now() < limit, "the browsers said nothing");
            match crate::frames::read_envelope(&mut stream) {
                Ok(frame) => match frame.operation {
                    Operation::BrowserLink { data, .. } => break data,
                    Operation::TerminalOutput { data, .. } => before += data.as_bytes().len(),
                    _ => {}
                },
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => panic!("the connection ended: {error:?}"),
            }
        };
        let answer = String::from_utf8_lossy(answer.as_bytes()).into_owned();
        assert!(answer.contains("\"chrome\":{\"Missing"), "{answer}");
        assert!(
            before < 2 * 1024 * 1024,
            "{before} bytes of output came first"
        );
        session.type_text(&mut stream, 4, "\x03");
        session.close(stream);
    }

    #[test]
    fn diff_branch_and_recoverability_run_hardened_on_the_server_and_no_hook_marker_is_written() {
        if crate::isolated_home::isolated("editing::diff_branch_and_recoverability_run_hardened_on_the_server_and_no_hook_marker_is_written") {
            return;
        }
        let marker_slot = std::sync::Arc::new(std::sync::Mutex::new(PathBuf::new()));
        let slot = std::sync::Arc::clone(&marker_slot);
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            move |workspace| {
                let marker = marker_for(workspace);
                *slot.lock().unwrap() = marker.clone();
                repository_with_hooks(workspace, &marker);
                fs::write(workspace.join("a.txt"), "one\nchanged\n").unwrap();
            },
            Some(GitRunner::with_limits("git", GitLimits::BOUNDED)),
        );
        let marker = marker_slot.lock().unwrap().clone();
        assert!(!marker.exists());
        let workspace = session.workspace.clone();

        // The diff, the branch list and the recoverability determination.
        let diff = session.ask(
            &mut stream,
            2,
            Operation::DiffRead {
                side: DiffSide::WorkingTree,
                path: path_in(&session, "a.txt"),
                original: None,
            },
        );
        let mut text = Vec::new();
        for frame in &diff {
            let Operation::DiffResult { state, data, .. } = frame else {
                panic!("DiffResult")
            };
            assert_eq!(*state, DiffState::Text);
            text.extend_from_slice(data.as_bytes());
        }
        assert!(String::from_utf8(text).unwrap().contains("+changed"));
        let list = session.ask(&mut stream, 3, Operation::BranchRead);
        let mut bytes = Vec::new();
        for frame in &list {
            if let Operation::BranchListResult { data, .. } = frame {
                bytes.extend_from_slice(data.as_bytes());
            }
        }
        let BranchListRead::Ready(branches) =
            decode_structured::<BranchListRead>(&bytes, MAX_BRANCH_WIRE_BYTES).unwrap()
        else {
            panic!("branches")
        };
        assert_eq!(branches.current.as_deref(), Some("main"));

        // The commit list, a commit's files and their diffs.
        let history = |stream: &mut std::net::TcpStream, id, query| {
            let mut bytes = Vec::new();
            for frame in session.ask(stream, id, Operation::HistoryRead { query }) {
                let Operation::HistoryResult { data, .. } = frame else {
                    panic!("HistoryResult")
                };
                bytes.extend_from_slice(data.as_bytes());
            }
            decode_structured::<HistoryRead>(&bytes, MAX_HISTORY_WIRE_BYTES).unwrap()
        };
        let HistoryRead::Log(log) = history(
            &mut stream,
            20,
            HistoryQuery::Log {
                limit: 200,
                known: None,
            },
        ) else {
            panic!("commits")
        };
        let root = log.commits.iter().find(|c| c.parents.is_empty()).unwrap();
        let HistoryRead::Files(files) = history(
            &mut stream,
            21,
            HistoryQuery::Files {
                commit: root.id,
                parent: None,
            },
        ) else {
            panic!("files")
        };
        assert!(files.files.iter().any(|f| f.path.as_bytes() == b"a.txt"));
        for (id, side) in [
            (22, DiffSide::CommitContent { commit: root.id }),
            (23, DiffSide::CommitToWorkingTree { commit: root.id }),
        ] {
            let frames = session.ask(
                &mut stream,
                id,
                Operation::DiffRead {
                    side,
                    path: path_in(&session, "a.txt"),
                    original: None,
                },
            );
            assert!(matches!(
                &frames[0],
                Operation::DiffResult { state: DiffState::Text, data, .. } if !data.as_bytes().is_empty()
            ));
        }
        let check = session.ask(
            &mut stream,
            4,
            Operation::DeleteCheck {
                path: path_in(&session, "b.txt"),
            },
        );
        assert_eq!(
            check,
            vec![Operation::DeleteChecked {
                path: path_in(&session, "b.txt"),
                recoverable: true
            }]
        );
        let check = session.ask(
            &mut stream,
            5,
            Operation::DeleteCheck {
                path: path_in(&session, "a.txt"),
            },
        );
        assert!(matches!(
            check.as_slice(),
            [Operation::DeleteChecked {
                recoverable: false,
                ..
            }]
        ));
        assert!(!marker.exists(), "no read ran a hook");

        // The writes: create, switch, an unmerged delete git refuses, a merged
        // delete, with no hook running for any of them.
        let run = |session: &live::Session,
                   stream: &mut std::net::TcpStream,
                   id: u64,
                   write: BranchWrite| {
            let (write_id, fresh) =
                started(&session.ask(stream, id, Operation::BranchWriteStart { write }));
            assert!(fresh);
            wait_finished(session, stream, id + 1, write_id, Duration::from_secs(30))
        };
        assert_eq!(
            run(
                &session,
                &mut stream,
                10,
                BranchWrite::Create {
                    name: "made".into()
                }
            ),
            BranchOutcome::Done
        );
        assert_eq!(head(&workspace), "made");
        assert_eq!(
            run(
                &session,
                &mut stream,
                100,
                BranchWrite::Switch {
                    name: "main".into()
                }
            ),
            BranchOutcome::Done
        );
        assert!(matches!(
            run(
                &session,
                &mut stream,
                200,
                BranchWrite::Delete {
                    name: "unmerged".into()
                }
            ),
            BranchOutcome::Refused { .. }
        ));
        assert_eq!(
            run(
                &session,
                &mut stream,
                300,
                BranchWrite::Delete {
                    name: "merged".into()
                }
            ),
            BranchOutcome::Done
        );
        assert!(
            !marker.exists(),
            "directory and path-overridden hooks never ran"
        );
        // A hostile name is data, refused or answered by git; nothing runs.
        let outcome = run(
            &session,
            &mut stream,
            400,
            BranchWrite::Switch {
                name: "--orphan=evil; touch pwned".into(),
            },
        );
        assert!(
            matches!(outcome, BranchOutcome::Invalid { .. }),
            "{outcome:?}"
        );
        assert!(!workspace.join("pwned").exists());
        session.close(stream);
    }

    /// `git` wrapper that waits for the gate in `base` before the commands
    /// matching `pattern`.
    fn gated_git(base: &Path, pattern: &str) -> GitRunner {
        let script = base.join("gated-git.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in {pattern}) {} ;; esac\nexec git \"$@\"\n",
                Gate::wait(base)
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        GitRunner::with_limits(script, GitLimits::BOUNDED)
    }

    #[test]
    fn a_slow_branch_write_is_never_killed_outlasts_the_git_deadline_and_completes_to_the_client() {
        if crate::isolated_home::isolated("editing::a_slow_branch_write_is_never_killed_outlasts_the_git_deadline_and_completes_to_the_client") {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let runner = gated_git(base.path(), "*' switch '*");
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                repository_with_hooks(workspace, &marker_for(workspace));
            },
            Some(runner),
        );
        let workspace = session.workspace.clone();
        let gate = Gate::of(base.path());
        let began = Instant::now();
        let (write_id, fresh) = started(&session.ask(
            &mut stream,
            2,
            Operation::BranchWriteStart {
                write: BranchWrite::Switch {
                    name: "unmerged".into(),
                },
            },
        ));
        assert!(fresh);
        assert!(
            began.elapsed() < RPC_BOUND,
            "the start request is acknowledged within the RPC bound"
        );
        // A second write while one runs starts nothing.
        let (running, fresh) = started(&session.ask(
            &mut stream,
            3,
            Operation::BranchWriteStart {
                write: BranchWrite::Create {
                    name: "second".into(),
                },
            },
        ));
        assert_eq!((running, fresh), (write_id, false));
        // Past the companion's 9 s git deadline and the 10 s RPC bound the
        // write is still running: neither killed nor failed nor unknown.
        thread::sleep(Duration::from_millis(10_300).saturating_sub(began.elapsed()));
        assert_eq!(
            status(&session, &mut stream, 4, write_id),
            WriteState::Running
        );
        assert_eq!(
            head(&workspace),
            "main",
            "git has not finished the checkout"
        );
        gate.open();
        // Its completion is delivered to the attached client afterwards.
        let outcome = wait_finished(&session, &mut stream, 5, write_id, Duration::from_secs(20));
        assert_eq!(outcome, BranchOutcome::Done);
        assert!(began.elapsed() > RPC_BOUND);
        assert_eq!(head(&workspace), "unmerged");
        // An id the server never issued is unknown, never running.
        assert_eq!(
            status(&session, &mut stream, 900, write_id + 40),
            WriteState::Unknown
        );
        assert!(!marker_for(&workspace).exists());
        session.close(stream);
    }

    /// `git` wrapper that sleeps before the commands matching `pattern`.
    fn slow_git(base: &Path, pattern: &str, seconds: u32) -> GitRunner {
        let script = base.join("slow-read-git.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in {pattern}) sleep {seconds} ;; esac\nexec git \"$@\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        GitRunner::with_limits(script, GitLimits::BOUNDED)
    }

    #[test]
    fn slow_diff_branch_and_delete_reads_never_stall_the_supervisor_loop() {
        if crate::isolated_home::isolated(
            "editing::slow_diff_branch_and_delete_reads_never_stall_the_supervisor_loop",
        ) {
            return;
        }
        type Make = fn(&live::Session) -> Operation;
        let cases: [(&str, Make); 3] = [
            ("*' diff '*", |session| Operation::DiffRead {
                side: DiffSide::WorkingTree,
                path: path_in(session, "a.txt"),
                original: None,
            }),
            ("*for-each-ref*", |_| Operation::BranchRead),
            ("*ls-files*", |session| Operation::DeleteCheck {
                path: path_in(session, "b.txt"),
            }),
        ];
        for (pattern, operation) in cases {
            let base = tempfile::tempdir().unwrap();
            let runner = slow_git(base.path(), pattern, 3);
            let (session, mut stream) = live::Session::start_custom(
                &["--noprofile", "--norc"],
                false,
                |_| {},
                &[],
                |workspace| {
                    repository_with_hooks(workspace, &marker_for(workspace));
                    fs::write(workspace.join("a.txt"), "one\nchanged\n").unwrap();
                },
                Some(runner),
            );
            let began = Instant::now();
            let slow = operation(&session);
            session.request(&mut stream, 2, slow);
            // While git runs for seconds the supervisor still answers.
            let reply = session.ask(&mut stream, 3, Operation::Heartbeat);
            assert_eq!(reply, vec![Operation::Ack], "{pattern}");
            assert!(
                began.elapsed() < Duration::from_millis(2_000),
                "{pattern}: the heartbeat waited {:?} behind a git read",
                began.elapsed()
            );
            // The slow read's own answer still arrives.
            let frames = live::reply_to(&mut stream, 2);
            assert!(
                !matches!(frames.as_slice(), [Operation::Error { .. }]),
                "{pattern}: {frames:?}"
            );
            assert!(began.elapsed() >= Duration::from_secs(3), "{pattern}");
            session.close(stream);
        }
    }

    fn diff_of(session: &live::Session, name: &str) -> Operation {
        Operation::DiffRead {
            side: DiffSide::WorkingTree,
            path: path_in(session, name),
            original: None,
        }
    }

    #[test]
    fn repeated_diff_reads_of_one_file_do_not_crowd_out_a_delete_check() {
        if crate::isolated_home::isolated(
            "editing::repeated_diff_reads_of_one_file_do_not_crowd_out_a_delete_check",
        ) {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let runner = gated_git(base.path(), "*' diff '*");
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                repository_with_hooks(workspace, &marker_for(workspace));
                fs::write(workspace.join("a.txt"), "one\nchanged\n").unwrap();
            },
            Some(runner),
        );
        let gate = Gate::of(base.path());
        // One diff runs while the same file is re-read twenty times
        // (every status change asks again).
        for id in 2..=22 {
            let read = diff_of(&session, "a.txt");
            session.request(&mut stream, id, read);
        }
        session.request(
            &mut stream,
            30,
            Operation::DeleteCheck {
                path: path_in(&session, "b.txt"),
            },
        );
        // Answered once the supervisor has seen all of them.
        session.request(&mut stream, 31, Operation::Heartbeat);
        // Collect every answer until the delete check's arrives.
        let limit = Instant::now() + Duration::from_secs(30);
        let mut answers: std::collections::HashMap<u64, Vec<Operation>> = Default::default();
        while !answers.contains_key(&30) {
            assert!(Instant::now() < limit, "no answer to the delete check");
            match crate::frames::read_envelope(&mut stream) {
                Ok(frame) => {
                    if frame.request_id == 31 {
                        gate.open();
                    }
                    answers
                        .entry(frame.request_id)
                        .or_default()
                        .push(frame.operation);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => panic!("{error}"),
            }
        }
        assert!(
            matches!(answers[&30].as_slice(), [Operation::DeleteChecked { .. }]),
            "the delete check was refused: {:?}",
            answers[&30]
        );
        // The newest re-read is the one answered with the diff; the ones it
        // replaced are told they are stale rather than left waiting.
        assert!(
            matches!(answers[&22].first(), Some(Operation::DiffResult { .. })),
            "{:?}",
            answers.get(&22)
        );
        for id in 3..22 {
            assert_eq!(
                answers[&id],
                vec![Operation::Error {
                    code: ErrorCode::Stale
                }],
                "request {id}"
            );
        }
        session.close(stream);
    }

    #[test]
    fn a_cancelled_request_still_queued_is_never_run_or_answered() {
        if crate::isolated_home::isolated(
            "editing::a_cancelled_request_still_queued_is_never_run_or_answered",
        ) {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let runner = gated_git(base.path(), "*ls-files*");
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| repository_with_hooks(workspace, &marker_for(workspace)),
            Some(runner),
        );
        let gate = Gate::of(base.path());
        session.request(
            &mut stream,
            2,
            Operation::DeleteCheck {
                path: path_in(&session, "b.txt"),
            },
        );
        session.request(&mut stream, 5, Operation::BranchRead);
        let ack = session.ask(&mut stream, 6, Operation::Cancel { request_id: 5 });
        assert_eq!(ack, vec![Operation::Ack]);
        gate.open();
        let first = live::reply_to(&mut stream, 2);
        assert!(matches!(
            first.as_slice(),
            [Operation::DeleteChecked { .. }]
        ));
        // Nothing for the cancelled request ever arrives.
        let until = Instant::now() + Duration::from_millis(1_500);
        while Instant::now() < until {
            match crate::frames::read_envelope(&mut stream) {
                Ok(frame) => assert_ne!(frame.request_id, 5, "{:?}", frame.operation),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => panic!("{error}"),
            }
        }
        session.close(stream);
    }

    #[test]
    fn closing_the_tab_leaves_a_running_branch_write_to_finish_under_the_lease() {
        if crate::isolated_home::isolated(
            "editing::closing_the_tab_leaves_a_running_branch_write_to_finish_under_the_lease",
        ) {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        // A switch that waits and records how git ended.
        let finished = base.path().join("git-finished");
        let script = base.path().join("recording-git.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in *' switch '*) {} ;; esac\n\
                 git \"$@\"\nstatus=$?\ncase \"$*\" in *' switch '*) echo $status > '{}' ;; esac\n\
                 exit $status\n",
                Gate::wait(base.path()),
                finished.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (mut session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| repository_with_hooks(workspace, &marker_for(workspace)),
            Some(GitRunner::with_limits(script, GitLimits::BOUNDED)),
        );
        let workspace = session.workspace.clone();
        let gate = Gate::of(base.path());
        let (_, fresh) = started(&session.ask(
            &mut stream,
            2,
            Operation::BranchWriteStart {
                write: BranchWrite::Switch {
                    name: "unmerged".into(),
                },
            },
        ));
        assert!(fresh);
        // The real Close path, while git is still running. The harness joins
        // the supervisor, which therefore lives until git is done.
        let began = Instant::now();
        let runtime = session.runtime.clone();
        let closed = session.close_asked(stream);
        assert!(
            matches!(
                closed,
                Operation::Closed {
                    confirmed: true,
                    write_continues: true
                }
            ),
            "the reply says the write continues under the lease: {closed:?}"
        );
        thread::sleep(Duration::from_secs(2).saturating_sub(began.elapsed()));
        let running = session.is_running();
        gate.open();
        session.ended();
        assert!(
            running && began.elapsed() >= Duration::from_secs(2),
            "Close ended the supervisor under a running write"
        );
        assert_eq!(
            fs::read_to_string(&finished).unwrap_or_default().trim(),
            "0",
            "git must be left to finish, not killed by Close"
        );
        assert!(!runtime.exists(), "the runtime directory is removed after");
        assert!(!marker_for(&workspace).exists());
    }

    #[test]
    fn a_repository_conversion_never_runs_for_a_remote_diff_read() {
        if crate::isolated_home::isolated(
            "editing::a_repository_conversion_never_runs_for_a_remote_diff_read",
        ) {
            return;
        }
        let marker_slot = std::sync::Arc::new(std::sync::Mutex::new(PathBuf::new()));
        let slot = std::sync::Arc::clone(&marker_slot);
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            move |workspace| {
                let marker = marker_for(workspace);
                *slot.lock().unwrap() = marker.clone();
                git(workspace, &["init", "-q", "-b", "main"]);
                fs::write(workspace.join("conv.txt"), "one\n").unwrap();
                fs::write(
                    workspace.join(".gitattributes"),
                    "*.txt diff=evil filter=evil\n",
                )
                .unwrap();
                git(workspace, &["add", "-A"]);
                git(workspace, &["commit", "-q", "-m", "first"]);
                let touch = format!("touch '{}'", marker.display());
                for (key, value) in [
                    ("diff.evil.textconv", format!("sh -c '{touch}; cat' --")),
                    ("diff.external", format!("sh -c '{touch}' --")),
                    ("diff.evil.command", format!("sh -c '{touch}' --")),
                    ("filter.evil.clean", format!("sh -c '{touch}; cat' --")),
                    ("filter.evil.smudge", format!("sh -c '{touch}; cat' --")),
                    ("filter.evil.process", format!("sh -c '{touch}' --")),
                    ("core.fsmonitor", format!("sh -c '{touch}' --")),
                    ("core.pager", format!("sh -c '{touch}' --")),
                ] {
                    git(workspace, &["config", key, &value]);
                }
                fs::write(workspace.join("conv.txt"), "one\nchanged\n").unwrap();
                fs::write(workspace.join("fresh.txt"), "fresh\n").unwrap();
            },
            Some(GitRunner::with_limits("git", GitLimits::BOUNDED)),
        );
        let marker = marker_slot.lock().unwrap().clone();
        for (id, (side, name, needle)) in [
            (DiffSide::WorkingTree, "conv.txt", "+changed"),
            (DiffSide::Untracked, "fresh.txt", "+fresh"),
        ]
        .into_iter()
        .enumerate()
        {
            let frames = session.ask(
                &mut stream,
                10 + id as u64,
                Operation::DiffRead {
                    side,
                    path: path_in(&session, name),
                    original: None,
                },
            );
            let mut text = Vec::new();
            for frame in &frames {
                if let Operation::DiffResult { data, .. } = frame {
                    text.extend_from_slice(data.as_bytes());
                }
            }
            assert!(
                String::from_utf8_lossy(&text).contains(needle),
                "{name}: {frames:?}"
            );
            assert!(!marker.exists(), "a repository conversion ran for {name}");
        }
        session.close(stream);
    }

    #[test]
    fn a_branch_write_keeps_running_when_the_client_detaches_and_its_outcome_is_there_at_the_next_attach(
    ) {
        if crate::isolated_home::isolated("editing::a_branch_write_keeps_running_when_the_client_detaches_and_its_outcome_is_there_at_the_next_attach") {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let runner = gated_git(base.path(), "*' switch '*");
        let (mut session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| repository_with_hooks(workspace, &marker_for(workspace)),
            Some(runner),
        );
        let workspace = session.workspace.clone();
        let gate = Gate::of(base.path());
        let (write_id, _) = started(&session.ask(
            &mut stream,
            2,
            Operation::BranchWriteStart {
                write: BranchWrite::Switch {
                    name: "unmerged".into(),
                },
            },
        ));
        // The client quits mid-write.
        drop(stream);
        assert_eq!(head(&workspace), "main");
        gate.open();
        let limit = Instant::now() + Duration::from_secs(20);
        while head(&workspace) != "unmerged" {
            assert!(
                Instant::now() < limit,
                "the detached write must finish on its own"
            );
            thread::sleep(Duration::from_millis(100));
        }
        // The next attach reads the branch from the server and the write's
        // result, and nothing is retried.
        let mut stream = session.reattach(2, 24, 80);
        live::frames_until(&mut stream, |op| {
            matches!(op, Operation::Attached).then_some(())
        });
        // Git moves `HEAD` before it ends, so the write may still run here.
        assert_eq!(
            wait_finished(&session, &mut stream, 2, write_id, Duration::from_secs(20)),
            BranchOutcome::Done
        );
        let list = session.ask(&mut stream, 1000, Operation::BranchRead);
        let mut bytes = Vec::new();
        for frame in &list {
            if let Operation::BranchListResult { data, .. } = frame {
                bytes.extend_from_slice(data.as_bytes());
            }
        }
        let BranchListRead::Ready(branches) =
            decode_structured::<BranchListRead>(&bytes, MAX_BRANCH_WIRE_BYTES).unwrap()
        else {
            panic!("branches")
        };
        assert_eq!(branches.current.as_deref(), Some("unmerged"));
        assert_eq!(head(&workspace), "unmerged");
        session.close(stream);
    }

    #[test]
    fn worktree_counts_read_returns_exact_counts_and_confines_strictly_to_current_repo_worktrees() {
        if crate::isolated_home::isolated(
            "editing::worktree_counts_read_returns_exact_counts_and_confines_strictly_to_current_repo_worktrees",
        ) {
            return;
        }
        use made_remote::git::ChangeCounts;

        let sibling_root = tempfile::tempdir().unwrap();
        let sibling_base = fs::canonicalize(sibling_root.path()).unwrap();
        let wt_dirty = sibling_base.join("wt-dirty");
        let wt_clean = sibling_base.join("wt-clean");
        let wt_missing = sibling_base.join("wt-missing");
        let unrelated_repo = sibling_base.join("unrelated-repo");
        fs::create_dir_all(&unrelated_repo).unwrap();
        git(&unrelated_repo, &["init", "-q", "-b", "main"]);
        fs::write(unrelated_repo.join("secret.txt"), "secret\n").unwrap();
        git(&unrelated_repo, &["add", "-A"]);
        git(&unrelated_repo, &["commit", "-q", "-m", "init"]);
        fs::write(unrelated_repo.join("dirty.txt"), "leaked\n").unwrap();

        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                git(workspace, &["init", "-q", "-b", "main"]);
                fs::write(workspace.join("a.txt"), "one\n").unwrap();
                fs::write(workspace.join("b.txt"), "two\n").unwrap();
                git(workspace, &["add", "-A"]);
                git(workspace, &["commit", "-q", "-m", "first"]);

                // Linked dirty worktree: 2 untracked.
                git(
                    workspace,
                    &[
                        "worktree",
                        "add",
                        "-q",
                        "-b",
                        "wt-dirty",
                        wt_dirty.to_str().unwrap(),
                    ],
                );
                fs::write(wt_dirty.join("u1.txt"), "1\n").unwrap();
                fs::write(wt_dirty.join("u2.txt"), "2\n").unwrap();

                // Linked clean worktree.
                git(
                    workspace,
                    &[
                        "worktree",
                        "add",
                        "-q",
                        "-b",
                        "wt-clean",
                        wt_clean.to_str().unwrap(),
                    ],
                );

                // Linked missing worktree (directory deleted after creation).
                git(
                    workspace,
                    &[
                        "worktree",
                        "add",
                        "-q",
                        "-b",
                        "wt-missing",
                        wt_missing.to_str().unwrap(),
                    ],
                );
                fs::remove_dir_all(&wt_missing).unwrap();

                // Main worktree: 1 staged, 1 modified, 1 untracked.
                fs::write(workspace.join("staged.txt"), "staged\n").unwrap();
                git(workspace, &["add", "staged.txt"]);
                fs::write(workspace.join("a.txt"), "modified\n").unwrap();
                fs::write(workspace.join("untracked.txt"), "new\n").unwrap();

                // Install hooks after setup so any hook execution during
                // WorktreeCountsRead would create the marker file.
                let marker = marker_for(workspace);
                let hooks = workspace.join(".git/hooks");
                for hook in [
                    "post-checkout",
                    "reference-transaction",
                    "post-index-change",
                ] {
                    let path = hooks.join(hook);
                    fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
                }
                git(
                    workspace,
                    &[
                        "config",
                        "hook.mark.command",
                        &format!("touch '{}'", marker.display()),
                    ],
                );
                git(
                    workspace,
                    &[
                        "config",
                        "--add",
                        "hook.mark.event",
                        "reference-transaction",
                    ],
                );

                // Hostile spoofed worktree metadata pointing at an unrelated repo.
                let spoof = workspace.join(".git/worktrees/spoof");
                fs::create_dir_all(&spoof).unwrap();
                fs::write(
                    spoof.join("gitdir"),
                    format!("{}\n", unrelated_repo.join(".git").display()),
                )
                .unwrap();
                fs::write(spoof.join("HEAD"), "ref: refs/heads/main\n").unwrap();
                fs::write(spoof.join("commondir"), "../..\n").unwrap();
            },
            None,
        );

        let reply = session.ask(&mut stream, 2, Operation::WorktreeCountsRead);
        let [Operation::WorktreeCountsResult { entries, truncated }] = reply.as_slice() else {
            panic!("expected WorktreeCountsResult, got {reply:?}");
        };
        assert!(!truncated);

        let main_path = RemotePath::new(
            made_platform::remote_path_bytes(&fs::canonicalize(&session.workspace).unwrap())
                .unwrap(),
        )
        .unwrap();
        let dirty_path = RemotePath::new(
            made_platform::remote_path_bytes(&fs::canonicalize(&wt_dirty).unwrap()).unwrap(),
        )
        .unwrap();
        let clean_path = RemotePath::new(
            made_platform::remote_path_bytes(&fs::canonicalize(&wt_clean).unwrap()).unwrap(),
        )
        .unwrap();
        let unrelated_path = RemotePath::new(
            made_platform::remote_path_bytes(&fs::canonicalize(&unrelated_repo).unwrap()).unwrap(),
        )
        .unwrap();

        let by_path: std::collections::HashMap<&RemotePath, Option<ChangeCounts>> = entries
            .iter()
            .map(|entry| (&entry.path, entry.counts))
            .collect();
        assert_eq!(
            by_path.len(),
            3,
            "only resolved current-repo worktrees: {entries:?}"
        );
        assert_eq!(
            by_path.get(&main_path).copied().flatten(),
            Some(ChangeCounts {
                conflicted: 0,
                staged: 1,
                modified: 1,
                untracked: 1,
            })
        );
        assert_eq!(
            by_path.get(&dirty_path).copied().flatten(),
            Some(ChangeCounts {
                conflicted: 0,
                staged: 0,
                modified: 0,
                untracked: 2,
            })
        );
        assert_eq!(
            by_path.get(&clean_path).copied().flatten(),
            Some(ChangeCounts::default())
        );
        assert!(!by_path.contains_key(&unrelated_path));
        // Repository hooks must never execute during read-only worktree counts.
        assert!(!marker_for(&session.workspace).exists());
        session.close(stream);

        // Non-git root returns Unavailable cleanly.
        let (plain, mut plain_stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| fs::write(workspace.join("plain.txt"), "hello\n").unwrap(),
            None,
        );
        let err = plain.ask(&mut plain_stream, 2, Operation::WorktreeCountsRead);
        assert_eq!(
            err,
            vec![Operation::Error {
                code: ErrorCode::Unavailable
            }]
        );
        plain.close(plain_stream);
    }

    #[test]
    fn worktree_counts_read_caps_at_max_worktree_counts_and_sets_truncated() {
        if crate::isolated_home::isolated(
            "editing::worktree_counts_read_caps_at_max_worktree_counts_and_sets_truncated",
        ) {
            return;
        }
        let sibling_root = tempfile::tempdir().unwrap();
        let sibling_base = fs::canonicalize(sibling_root.path()).unwrap();
        let (session, mut stream) = live::Session::start_tuned(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                git(workspace, &["init", "-q", "-b", "main"]);
                fs::write(workspace.join("a.txt"), "one\n").unwrap();
                git(workspace, &["add", "-A"]);
                git(workspace, &["commit", "-q", "-m", "first"]);
                // Main + 65 linked = 66 non-bare worktrees (> MAX_WORKTREE_COUNTS = 64).
                for i in 0..(MAX_WORKTREE_COUNTS + 1) {
                    let wt = sibling_base.join(format!("wt-{i:03}"));
                    git(
                        workspace,
                        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
                    );
                }
            },
            // The cap is under test, not how fast this machine reads 64 of them.
            |supervisor| {
                supervisor.with_worktree_counts_limits(
                    Duration::from_secs(25),
                    MAX_WORKTREE_COUNTS_PAYLOAD_BYTES,
                )
            },
        );

        let reply = session.ask(&mut stream, 2, Operation::WorktreeCountsRead);
        let [Operation::WorktreeCountsResult { entries, truncated }] = reply.as_slice() else {
            panic!("expected WorktreeCountsResult, got {reply:?}");
        };
        assert_eq!(entries.len(), MAX_WORKTREE_COUNTS);
        assert!(truncated);
        session.close(stream);
    }

    #[test]
    fn worktree_counts_read_stops_before_frame_size_limit_and_sets_truncated() {
        if crate::isolated_home::isolated(
            "editing::worktree_counts_read_stops_before_frame_size_limit_and_sets_truncated",
        ) {
            return;
        }
        let sibling_root = tempfile::tempdir().unwrap();
        let sibling_base = fs::canonicalize(sibling_root.path()).unwrap();
        let mut wt_paths = Vec::new();
        for i in 0..4 {
            wt_paths.push(sibling_base.join(format!("frame-guard-worktree-{i}")));
        }

        // Compute an exact payload cap that fits two entries (main + wt 0) and
        // rejects the third, verifying the supervisor stops before exceeding
        // the frame budget and marks `truncated = true`.
        let sample_entry_bytes = serde_json::to_vec(&WorktreeCountEntry {
            path: RemotePath::new(made_platform::remote_path_bytes(&wt_paths[0]).unwrap()).unwrap(),
            counts: Some(made_remote::git::ChangeCounts {
                conflicted: usize::MAX,
                staged: usize::MAX,
                modified: usize::MAX,
                untracked: usize::MAX,
            }),
        })
        .unwrap()
        .len();
        let cap_for_two = sample_entry_bytes * 2 + 128;

        let (session, mut stream) = live::Session::start_tuned(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                git(workspace, &["init", "-q", "-b", "main"]);
                fs::write(workspace.join("a.txt"), "one\n").unwrap();
                git(workspace, &["add", "-A"]);
                git(workspace, &["commit", "-q", "-m", "first"]);
                for wt in &wt_paths {
                    git(
                        workspace,
                        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
                    );
                }
            },
            |supervisor| {
                supervisor.with_worktree_counts_limits(WORKTREE_COUNTS_BUDGET, cap_for_two)
            },
        );

        let reply = session.ask(&mut stream, 2, Operation::WorktreeCountsRead);
        let [Operation::WorktreeCountsResult { entries, truncated }] = reply.as_slice() else {
            panic!("expected WorktreeCountsResult, got {reply:?}");
        };
        assert!(*truncated);
        assert!(
            !entries.is_empty() && entries.len() < 5,
            "expected partial prefix under frame guard, got {}",
            entries.len()
        );
        session.close(stream);
    }

    #[test]
    fn worktree_counts_read_stops_at_wall_clock_budget_with_partial_truncated_result() {
        if crate::isolated_home::isolated(
            "editing::worktree_counts_read_stops_at_wall_clock_budget_with_partial_truncated_result",
        ) {
            return;
        }
        let sibling_root = tempfile::tempdir().unwrap();
        let sibling_base = fs::canonicalize(sibling_root.path()).unwrap();
        let runner = slow_git(sibling_root.path(), "*' status '*", 1);
        let (session, mut stream) = live::Session::start_tuned(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                git(workspace, &["init", "-q", "-b", "main"]);
                fs::write(workspace.join("a.txt"), "one\n").unwrap();
                git(workspace, &["add", "-A"]);
                git(workspace, &["commit", "-q", "-m", "first"]);
                for i in 0..4 {
                    let wt = sibling_base.join(format!("slow-wt-{i}"));
                    git(
                        workspace,
                        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
                    );
                }
            },
            |supervisor| {
                supervisor
                    .with_git_runner(runner)
                    .with_worktree_counts_limits(
                        Duration::from_millis(2_400),
                        MAX_WORKTREE_COUNTS_PAYLOAD_BYTES,
                    )
            },
        );

        let began = Instant::now();
        let reply = session.ask(&mut stream, 2, Operation::WorktreeCountsRead);
        let elapsed = began.elapsed();
        let [Operation::WorktreeCountsResult { entries, truncated }] = reply.as_slice() else {
            panic!("expected WorktreeCountsResult, got {reply:?}");
        };
        assert!(
            *truncated,
            "exhausted budget must return partial truncated result"
        );
        assert!(
            !entries.is_empty() && entries.len() < 5,
            "expected partial completion within budget, got {} entries",
            entries.len()
        );
        assert!(
            elapsed < RPC_BOUND,
            "budgeted read took {elapsed:?}, must finish well inside RPC_BOUND"
        );
        session.close(stream);
    }

    #[test]
    fn slow_worktree_counts_read_runs_off_dispatch_loop_and_never_stalls_terminal_or_rpcs() {
        if crate::isolated_home::isolated(
            "editing::slow_worktree_counts_read_runs_off_dispatch_loop_and_never_stalls_terminal_or_rpcs",
        ) {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let wt = fs::canonicalize(base.path()).unwrap().join("linked-wt");
        let runner = slow_git(base.path(), "*' status '*", 3);
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                repository_with_hooks(workspace, &marker_for(workspace));
                git(
                    workspace,
                    &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
                );
            },
            Some(runner),
        );

        let began = Instant::now();
        session.request(&mut stream, 2, Operation::WorktreeCountsRead);

        // While WorktreeCountsRead is running on its worker thread, both
        // Heartbeat and TerminalInput are answered without waiting for git.
        let heartbeat = session.ask(&mut stream, 3, Operation::Heartbeat);
        assert_eq!(heartbeat, vec![Operation::Ack]);
        let input = session.ask(
            &mut stream,
            4,
            Operation::TerminalInput {
                data: Chunk::new(b"echo WORKTREE_UNBLOCKED\n".to_vec()).unwrap(),
            },
        );
        assert_eq!(input, vec![Operation::Ack]);
        assert!(
            began.elapsed() < Duration::from_millis(2_000),
            "terminal/heartbeat waited {:?} behind WorktreeCountsRead",
            began.elapsed()
        );

        // The offloaded WorktreeCountsRead still finishes cleanly.
        let frames = live::reply_to(&mut stream, 2);
        assert!(
            matches!(
                frames.as_slice(),
                [Operation::WorktreeCountsResult { entries, .. }] if !entries.is_empty()
            ),
            "unexpected WorktreeCountsRead reply: {frames:?}"
        );
        assert!(began.elapsed() >= Duration::from_secs(3));
        session.close(stream);
    }

    /// A repository with `siblings` linked worktrees whose `git status` notes
    /// its start in the returned log, then takes `seconds`.
    fn slow_counts_session(
        base: &Path,
        siblings: usize,
        seconds: u32,
    ) -> (live::Session, std::net::TcpStream, PathBuf) {
        let base = fs::canonicalize(base).unwrap();
        let log = base.join("status.log");
        let script = base.join("slow-status-git.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in *' status '*) echo started >> '{}'; sleep {seconds} ;; esac\nexec git \"$@\"\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (session, stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| {
                repository_with_hooks(workspace, &marker_for(workspace));
                for i in 0..siblings {
                    let wt = base.join(format!("wt-{i}"));
                    git(
                        workspace,
                        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
                    );
                }
            },
            Some(GitRunner::with_limits(script, GitLimits::BOUNDED)),
        );
        (session, stream, log)
    }

    fn statuses_started(log: &Path) -> usize {
        fs::read_to_string(log).map_or(0, |text| text.lines().count())
    }

    fn wait_for_first_status(log: &Path) {
        let limit = Instant::now() + Duration::from_secs(10);
        while statuses_started(log) == 0 {
            assert!(Instant::now() < limit, "the counts never started");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_diff_is_answered_while_slow_worktree_counts_run() {
        if crate::isolated_home::isolated(
            "editing::a_diff_is_answered_while_slow_worktree_counts_run",
        ) {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let (session, mut stream, log) = slow_counts_session(base.path(), 1, 3);
        let began = Instant::now();
        session.request(&mut stream, 2, Operation::WorktreeCountsRead);
        wait_for_first_status(&log);
        let diff = session.ask(
            &mut stream,
            3,
            Operation::DiffRead {
                side: DiffSide::WorkingTree,
                path: path_in(&session, "a.txt"),
                original: None,
            },
        );
        assert!(
            matches!(diff.as_slice(), [Operation::DiffResult { .. }, ..]),
            "{diff:?}"
        );
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "the diff waited {:?} for the counts",
            began.elapsed()
        );
        let counts = live::reply_to(&mut stream, 2);
        assert!(
            matches!(counts.as_slice(), [Operation::WorktreeCountsResult { entries, .. }] if entries.len() == 2),
            "{counts:?}"
        );
        session.close(stream);
    }

    #[test]
    fn worktree_counts_stop_once_cancelled_or_under_another_root() {
        if crate::isolated_home::isolated(
            "editing::worktree_counts_stop_once_cancelled_or_under_another_root",
        ) {
            return;
        }
        for select in [false, true] {
            let base = tempfile::tempdir().unwrap();
            let (session, mut stream, log) = slow_counts_session(base.path(), 3, 1);
            session.request(&mut stream, 2, Operation::WorktreeCountsRead);
            wait_for_first_status(&log);
            let operation = if select {
                Operation::RootSelect {
                    path: path_in(&session, ""),
                }
            } else {
                Operation::Cancel { request_id: 2 }
            };
            session.ask(&mut stream, 3, operation);
            // Long enough for two more of the four worktrees.
            std::thread::sleep(Duration::from_millis(2_500));
            assert_eq!(statuses_started(&log), 1, "select: {select}");
            session.close(stream);
        }
    }
}

#[cfg(unix)]
mod discard {
    //! Discards on the server, end to end over a real socket.
    use super::*;
    use made_remote::{
        discard_server::WorkPoint,
        git::{GitLimits, GitRunner},
        git_branch::{BranchWrite, WriteControl},
        git_discard::DiscardOutcome,
        supervisor::{write_envelope, Supervisor},
    };
    use std::{
        ffi::OsStr,
        fs,
        net::TcpStream,
        os::unix::{ffi::OsStrExt, fs::PermissionsExt, net::UnixListener},
        path::{Path, PathBuf},
        process::Command,
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        },
    };

    const FRESH: bool = true;

    fn run(directory: &Path, args: &[&str]) -> Vec<u8> {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args([
                "-c",
                "user.name=Made Test",
                "-c",
                "user.email=made@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn status(directory: &Path) -> String {
        String::from_utf8_lossy(&run(
            directory,
            &["status", "--porcelain", "-z", "--untracked-files=all"],
        ))
        .replace('\0', "\n")
    }

    /// A repository with `files` committed, each holding its own name.
    fn repository(directory: &Path, files: &[&str]) {
        fs::create_dir_all(directory).unwrap();
        run(directory, &["init", "-q", "-b", "main"]);
        for file in files {
            write(directory, file, &format!("{file}\n"));
        }
        run(directory, &["add", "-A"]);
        run(directory, &["commit", "-q", "--allow-empty", "-m", "first"]);
    }

    fn write(directory: &Path, file: &str, content: &str) {
        let path = directory.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(directory: &Path, file: &str) -> String {
        fs::read_to_string(directory.join(file)).unwrap()
    }

    /// A `git` that runs `before` (shell, with the arguments in `$*`) first.
    fn wrapped(base: &Path, before: &str) -> GitRunner {
        let script = base.join("wrapped-git.sh");
        fs::write(&script, format!("#!/bin/sh\n{before}\nexec git \"$@\"\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        GitRunner::with_limits(script, GitLimits::BOUNDED)
    }

    /// A `git` whose commands that match `pattern` first leave `started` behind
    /// and then wait for the gate in `base`.
    fn gated(base: &Path, pattern: &str) -> GitRunner {
        wrapped(
            base,
            &format!(
                "case \"$*\" in {pattern}) touch '{}'; {} ;; esac",
                base.join("started").display(),
                Gate::wait(base)
            ),
        )
    }

    /// A `git` whose writes match `pattern` first leave `started` behind and
    /// then take `seconds`.
    fn slow(base: &Path, pattern: &str, seconds: u32) -> GitRunner {
        wrapped(
            base,
            &format!(
                "case \"$*\" in {pattern}) touch '{}'; sleep {seconds} ;; esac",
                base.join("started").display()
            ),
        )
    }

    const RESTORE: &str = "*' restore --worktree '*";
    const UNSTAGE: &str = "*' restore --staged '*";

    fn until(what: &str, mut condition: impl FnMut() -> bool) {
        let limit = Instant::now() + Duration::from_secs(30);
        while !condition() {
            assert!(Instant::now() < limit, "timed out: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wire(path: &Path) -> RemotePath {
        RemotePath::new(path.as_os_str().as_bytes()).unwrap()
    }

    fn git_path(path: impl AsRef<[u8]>) -> GitPath {
        GitPath::new(path.as_ref()).unwrap()
    }

    fn paths<P: AsRef<[u8]>>(paths: &[P]) -> DiscardItems {
        DiscardItems(
            paths
                .iter()
                .map(|path| DiscardItem::path(git_path(path)))
                .collect(),
        )
    }

    fn lettered(rows: &[(&str, char)]) -> DiscardItems {
        DiscardItems(
            rows.iter()
                .map(|(path, letter)| DiscardItem {
                    letter: Some(*letter),
                    ..DiscardItem::path(git_path(path))
                })
                .collect(),
        )
    }

    /// One tab of a client: a real supervisor, and what the client sends.
    struct Peer {
        session: live::Session,
        stream: TcpStream,
        next: u64,
        root: PathBuf,
        toplevel: PathBuf,
        generation: u64,
        epoch: u64,
        _base: tempfile::TempDir,
    }

    impl Peer {
        fn start(
            prepare: impl FnOnce(&Path),
            tune: impl FnOnce(&Path, Supervisor) -> Supervisor,
        ) -> Self {
            let base = tempfile::tempdir().unwrap();
            let (session, stream) = live::Session::start_tuned(
                &["--noprofile", "--norc"],
                false,
                |_| {},
                &[],
                prepare,
                |supervisor| tune(base.path(), supervisor),
            );
            Self {
                root: session.workspace.clone(),
                toplevel: session.workspace.clone(),
                generation: session.identity().generation,
                epoch: 1,
                session,
                stream,
                next: 10,
                _base: base,
            }
        }

        fn plain(prepare: impl FnOnce(&Path)) -> Self {
            Self::start(prepare, |_, supervisor| supervisor)
        }

        /// A new tab on the folder of one that ended.
        fn again(root: &Path) -> Self {
            let (session, stream) = live::Session::start_in(
                tempfile::tempdir().unwrap(),
                root.to_path_buf(),
                &["--noprofile", "--norc"],
                false,
                |_| {},
                &[],
                |supervisor| supervisor,
            );
            Self {
                root: root.to_path_buf(),
                toplevel: root.to_path_buf(),
                generation: session.identity().generation,
                epoch: 1,
                session,
                stream,
                next: 10,
                _base: tempfile::tempdir().unwrap(),
            }
        }

        /// The changes as the server reads them for the git view, without
        /// the sync counts that ride in front of them.
        fn listed(&mut self) -> String {
            let bytes = self.status_read();
            let start = bytes.iter().position(|b| *b == 0).map_or(0, |at| at + 1);
            let bytes = if bytes.starts_with(b"!! made-sync:") {
                bytes[start..].to_vec()
            } else {
                bytes
            };
            String::from_utf8(bytes).unwrap().replace('\0', "\n")
        }

        /// What the server answers a status read with, as sent.
        fn status_read(&mut self) -> Vec<u8> {
            let identity = self.identity();
            let id = self.send_as(
                identity,
                Operation::GitRead {
                    command: GitRead::Status,
                },
            );
            let mut bytes = Vec::new();
            for frame in live::reply_to(&mut self.stream, id) {
                let Operation::GitResult { data, .. } = frame else {
                    panic!("{frame:?}")
                };
                bytes.extend_from_slice(data.as_bytes());
            }
            bytes
        }

        fn base(&self) -> PathBuf {
            self._base.path().to_path_buf()
        }

        fn identity(&self) -> Identity {
            Identity {
                generation: self.generation,
                epoch: self.epoch,
                ..self.session.identity()
            }
        }

        fn send_as(&mut self, identity: Identity, operation: Operation) -> u64 {
            self.next += 1;
            write_envelope(
                &mut self.stream,
                &WireEnvelope::new(identity, self.next, operation),
            )
            .unwrap();
            self.next
        }

        fn ask(&mut self, operation: Operation) -> Operation {
            let identity = self.identity();
            let id = self.send_as(identity, operation);
            live::reply_to(&mut self.stream, id).pop().unwrap()
        }

        fn begin(
            &self,
            transfer_id: u64,
            verb: DiscardVerb,
            items: &DiscardItems,
            bytes: &[u8],
        ) -> Operation {
            discard_begin(
                transfer_id,
                verb,
                wire(&self.root),
                wire(&self.toplevel),
                items,
                bytes,
            )
            .unwrap()
        }

        /// Send a whole request; the reply to its start.
        fn submit(&mut self, verb: DiscardVerb, items: &DiscardItems) -> Operation {
            let bytes = items.encode(verb).unwrap();
            let transfer_id = self.next + 1000;
            let begin = self.begin(transfer_id, verb, items, &bytes);
            match self.ask(begin) {
                Operation::Ack => {}
                refused => return refused,
            }
            for part in 0..discard_parts(bytes.len() as u64) {
                let chunk = Operation::DiscardChunk {
                    transfer_id,
                    part,
                    data: discard_part(&bytes, part).unwrap(),
                };
                assert_eq!(self.ask(chunk), Operation::Ack);
            }
            self.ask(Operation::DiscardStart { transfer_id })
        }

        fn start_job(&mut self, verb: DiscardVerb, items: &DiscardItems) -> u64 {
            match self.submit(verb, items) {
                Operation::DiscardStarted {
                    job_id,
                    fresh: FRESH,
                } => job_id,
                other => panic!("not started: {other:?} {:?}", error_of(&other)),
            }
        }

        fn state(&mut self, job_id: u64) -> DiscardJobState {
            match self.ask(Operation::DiscardStatus { job_id }) {
                Operation::DiscardState { job_id: id, state } if id == job_id => state,
                other => panic!("{other:?}"),
            }
        }

        fn part(&mut self, job_id: u64, part: u32) -> Result<Chunk, ErrorCode> {
            match self.ask(Operation::DiscardRead { job_id, part }) {
                Operation::DiscardPart { data, .. } => Ok(data),
                Operation::Error { code } => Err(code),
                other => panic!("{other:?}"),
            }
        }

        fn wait(&mut self, job_id: u64) -> (u32, u64) {
            let limit = Instant::now() + Duration::from_secs(90);
            loop {
                match self.state(job_id) {
                    DiscardJobState::Finished { parts, total } => return (parts, total),
                    DiscardJobState::Running => {}
                    DiscardJobState::Unknown => panic!("a running job became unknown"),
                }
                assert!(Instant::now() < limit, "the job never finished");
                thread::sleep(Duration::from_millis(20));
            }
        }

        fn finish(
            &mut self,
            job_id: u64,
            verb: DiscardVerb,
            items: &DiscardItems,
        ) -> DiscardAnswer {
            let (parts, total) = self.wait(job_id);
            let mut progress =
                DiscardProgress::new(parts, total, MAX_DISCARD_ANSWER_BYTES).unwrap();
            for part in 0..parts {
                let data = self.part(job_id, part).unwrap();
                progress.append(part, &data).unwrap();
            }
            let answer = DiscardAnswer::decode(verb, items, &progress.finish().unwrap()).unwrap();
            assert_eq!(
                self.state(job_id),
                DiscardJobState::Unknown,
                "an answer is dropped once it was read whole"
            );
            answer
        }

        fn run(&mut self, verb: DiscardVerb, items: &DiscardItems) -> DiscardAnswer {
            let job = self.start_job(verb, items);
            self.finish(job, verb, items)
        }

        /// `items` with what the server records of each path now.
        fn recorded(&mut self, items: &DiscardItems) -> DiscardItems {
            let bare = DiscardItems(
                items
                    .0
                    .iter()
                    .map(|item| DiscardItem::path(item.path.clone()))
                    .collect(),
            );
            let DiscardAnswer::Recorded { records } = self.run(DiscardVerb::Record, &bare) else {
                panic!("not recorded")
            };
            DiscardItems(
                items
                    .0
                    .iter()
                    .zip(records)
                    .map(|(item, record)| DiscardItem {
                        record: Some(record),
                        ..item.clone()
                    })
                    .collect(),
            )
        }

        fn write(&mut self, verb: DiscardVerb, items: &DiscardItems) -> Vec<OutcomeWire> {
            match self.run(verb, items) {
                DiscardAnswer::Written { results, .. } => {
                    results.into_iter().map(|result| result.result).collect()
                }
                other => panic!("not written: {other:?}"),
            }
        }

        fn delete(&mut self, items: &DiscardItems) -> Vec<DeletedWire> {
            match self.run(DiscardVerb::Delete, items) {
                DiscardAnswer::Deleted { results } => {
                    results.into_iter().map(|result| result.result).collect()
                }
                other => panic!("not deleted: {other:?}"),
            }
        }

        fn running(&mut self) -> Option<RunningWrite> {
            match self.ask(Operation::WriteQuery) {
                Operation::WriteRunning { running } => running,
                other => panic!("{other:?}"),
            }
        }

        fn drop_connection(&mut self) {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }

        fn reattach(&mut self) {
            self.epoch += 1;
            self.stream = self.session.reattach(self.epoch, 24, 80);
            live::frames_until(&mut self.stream, |operation| {
                matches!(operation, Operation::Attached).then_some(())
            });
        }

        fn select(&mut self, root: &Path) {
            let selected = self.ask(Operation::RootSelect { path: wire(root) });
            let Operation::RootResult { generation, .. } = selected else {
                panic!("{selected:?}")
            };
            self.generation = generation;
            self.root = root.to_path_buf();
        }

        fn branch(&mut self, name: &str) -> (u64, bool) {
            match self.ask(Operation::BranchWriteStart {
                write: BranchWrite::Create { name: name.into() },
            }) {
                Operation::BranchWriteStarted { write_id, fresh } => (write_id, fresh),
                other => panic!("{other:?}"),
            }
        }

        fn close(&mut self) -> Operation {
            self.session.close_held(self.stream.try_clone().unwrap())
        }

        /// Like [`Self::close`], without waiting for the supervisor's end.
        fn close_asked(&mut self) -> Operation {
            self.session.close_asked(self.stream.try_clone().unwrap())
        }
    }

    fn error_of(operation: &Operation) -> Option<ErrorCode> {
        match operation {
            Operation::Error { code } => Some(*code),
            _ => None,
        }
    }

    fn invalid(answer: &DiscardAnswer) -> bool {
        matches!(
            answer,
            DiscardAnswer::Refused(DiscardRefusal::Invalid { .. })
        )
    }

    #[test]
    fn ten_thousand_paths_are_asked_and_answered_in_parts_while_the_terminal_answers() {
        if crate::isolated_home::isolated("discard::ten_thousand_paths_are_asked_and_answered_in_parts_while_the_terminal_answers") {
            return;
        }
        let names: Vec<String> = (0..10_000)
            .map(|n| format!("folder-{:02}/a file with a rather long name {n}", n % 40))
            .collect();
        let all = names.clone();
        let mut peer = Peer::plain(move |workspace| {
            repository(workspace, &["kept.txt"]);
            for name in &all {
                write(workspace, name, name);
            }
            run(workspace, &["add", "-A"]);
        });
        let items = peer.recorded(&paths(&names));
        assert!(items.0.iter().all(|item| item.record.is_some()));
        let mut rows = DiscardItems(
            names
                .iter()
                .map(|name| DiscardItem {
                    letter: Some('A'),
                    ..DiscardItem::path(git_path(name))
                })
                .collect(),
        );
        // One that is not as confirmed: its result says so, in its place.
        rows.0[777].letter = Some('M');
        assert!(rows.encode(DiscardVerb::Unstage).unwrap().len() > MAX_FRAME_BYTES);
        let (bytes, transfer_id) = (rows.encode(DiscardVerb::Unstage).unwrap(), 5);
        let begin = peer.begin(transfer_id, DiscardVerb::Unstage, &rows, &bytes);
        assert_eq!(peer.ask(begin), Operation::Ack);
        for part in 0..discard_parts(bytes.len() as u64) {
            let chunk = Operation::DiscardChunk {
                transfer_id,
                part,
                data: discard_part(&bytes, part).unwrap(),
            };
            assert_eq!(peer.ask(chunk), Operation::Ack);
        }
        let Operation::DiscardStarted { job_id, fresh } =
            peer.ask(Operation::DiscardStart { transfer_id })
        else {
            panic!("not started")
        };
        assert!(fresh);
        assert_eq!(peer.ask(Operation::Heartbeat), Operation::Ack);
        let DiscardAnswer::Written { results, .. } =
            peer.finish(job_id, DiscardVerb::Unstage, &rows)
        else {
            panic!("not written")
        };
        for (at, result) in results.iter().enumerate() {
            assert_eq!(result.path.as_bytes(), names[at].as_bytes());
            assert_eq!(
                result.result,
                if at == 777 {
                    OutcomeWire::Skipped(SkipWire::NoLongerAsConfirmed)
                } else {
                    OutcomeWire::Done
                }
            );
        }
        let staged = run(&peer.root, &["diff", "--cached", "--name-only", "-z"]);
        assert_eq!(staged, format!("{}\0", names[777]).into_bytes());
        assert!(peer.root.join(&names[0]).exists());
        peer.close();
    }

    #[test]
    fn discards_run_on_the_server_per_section_with_hooks_off_and_filters_refused() {
        if crate::isolated_home::isolated(
            "discard::discards_run_on_the_server_per_section_with_hooks_off_and_filters_refused",
        ) {
            return;
        }
        let marker = tempfile::tempdir().unwrap();
        let hook = marker.path().join("ran");
        let hook_for = hook.clone();
        let mut peer = Peer::plain(move |workspace| {
            repository(workspace, &["m.txt", "p.txt", "old.txt", "second/f"]);
            write(workspace, "m.txt", "edited\n");
            write(workspace, "p.txt", "staged\n");
            run(workspace, &["add", "p.txt"]);
            write(workspace, "p.txt", "staged and edited\n");
            run(workspace, &["mv", "old.txt", "new.txt"]);
            write(workspace, "u.txt", "untracked\n");
            for hook in [
                "post-checkout",
                "post-index-change",
                "reference-transaction",
            ] {
                let path = workspace.join(".git/hooks").join(hook);
                fs::write(
                    &path,
                    format!("#!/bin/sh\ntouch '{}'\n", hook_for.display()),
                )
                .unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        });
        let root = peer.root.clone();
        let _ = fs::remove_file(&hook);
        assert_eq!(
            peer.run(DiscardVerb::Check, &DiscardItems::default()),
            DiscardAnswer::Allowed
        );
        let rows = peer.recorded(&lettered(&[("m.txt", 'M'), ("p.txt", 'M')]));
        assert_eq!(
            peer.write(DiscardVerb::Restore, &rows),
            [OutcomeWire::Done, OutcomeWire::Done]
        );
        assert_eq!(read(&root, "m.txt"), "m.txt\n");
        assert_eq!(read(&root, "p.txt"), "staged\n");
        let renamed = DiscardItem {
            original: Some(git_path("old.txt")),
            letter: Some('R'),
            ..DiscardItem::path(git_path("new.txt"))
        };
        let mut rows = lettered(&[("p.txt", 'M')]);
        rows.0.push(renamed);
        assert_eq!(
            peer.write(DiscardVerb::Unstage, &rows),
            [OutcomeWire::Done, OutcomeWire::Done]
        );
        assert_eq!(read(&root, "p.txt"), "staged\n");
        let rows = peer.recorded(&paths(&["u.txt"]));
        assert_eq!(peer.delete(&rows), [DeletedWire::Deleted]);
        assert!(!root.join("u.txt").exists());
        assert!(!hook.exists(), "a hook ran");
        let left = status(&root);
        assert_eq!(left, " D old.txt\n M p.txt\n?? new.txt\n");
        // A repository that defines its own filter refuses a restore whole.
        run(&root, &["config", "filter.own.smudge", "touch ran; cat"]);
        write(&root, "m.txt", "edited again\n");
        let rows = peer.recorded(&lettered(&[("m.txt", 'M')]));
        for verb in [DiscardVerb::Check, DiscardVerb::Restore] {
            let items = if verb == DiscardVerb::Check {
                DiscardItems::default()
            } else {
                rows.clone()
            };
            assert_eq!(
                peer.run(verb, &items),
                DiscardAnswer::Refused(DiscardRefusal::FileFilters)
            );
        }
        assert_eq!(read(&root, "m.txt"), "edited again\n");
        peer.close();
    }

    #[test]
    fn the_restore_refusal_and_the_submodules_are_the_cores_answers() {
        if crate::isolated_home::isolated(
            "discard::the_restore_refusal_and_the_submodules_are_the_cores_answers",
        ) {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            let other = workspace.parent().unwrap().join("other");
            repository(&other, &["x"]);
            repository(workspace, &["a.txt", "b/c.txt"]);
            run(
                workspace,
                &["submodule", "add", "-q", other.to_str().unwrap(), "b/sub"],
            );
        });
        let root = peer.root.clone();
        let core = GitRunner::new();
        let asked = paths(&["a.txt", "b/sub", "b/c.txt", "absent"]);
        let native: Vec<PathBuf> = ["a.txt", "b/sub", "b/c.txt", "absent"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let found = core.submodules_among(&root, &native).unwrap();
        assert_eq!(found, [PathBuf::from("b/sub")], "control");
        assert_eq!(
            peer.run(DiscardVerb::Submodules, &asked),
            DiscardAnswer::Submodules {
                paths: vec![git_path("b/sub")]
            }
        );
        let same = |peer: &mut Peer| {
            let answer = peer.run(DiscardVerb::Check, &DiscardItems::default());
            let control = WriteControl::default();
            match (core.restore_refusal(&root, &control), answer) {
                (None, DiscardAnswer::Allowed) => None,
                (Some(expected), DiscardAnswer::Refused(refusal)) => {
                    let got = DiscardOutcome::from(refusal);
                    assert_eq!(got, expected);
                    Some(got)
                }
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(same(&mut peer), None);
        run(&root, &["config", "filter.own.clean", "cat"]);
        assert_eq!(same(&mut peer), Some(DiscardOutcome::FileFilters));
        run(&root, &["config", "--unset", "filter.own.clean"]);
        run(&root, &["config", "hook.bad=name.command", "true"]);
        assert!(matches!(
            same(&mut peer),
            Some(DiscardOutcome::Refused { .. })
        ));
        peer.close();
    }

    #[test]
    fn recording_past_the_rpc_bound_is_polled_and_holds_up_nothing() {
        if crate::isolated_home::isolated(
            "discard::recording_past_the_rpc_bound_is_polled_and_holds_up_nothing",
        ) {
            return;
        }
        let slowed = Arc::new(AtomicBool::new(false));
        let probed = Arc::clone(&slowed);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "edited\n");
            },
            move |_, supervisor| {
                supervisor.with_work_probe(move |point| {
                    if point == WorkPoint::Recording && !probed.swap(true, Ordering::SeqCst) {
                        thread::sleep(RPC_BOUND + Duration::from_millis(500));
                    }
                })
            },
        );
        let items = paths(&["a.txt"]);
        let began = Instant::now();
        let job = peer.start_job(DiscardVerb::Record, &items);
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "acknowledged at once"
        );
        assert_eq!(peer.ask(Operation::Heartbeat), Operation::Ack);
        // A recording is no write: one starts and ends meanwhile.
        assert_eq!(peer.running(), None);
        assert!(peer.branch("meanwhile").1);
        until("the branch write", || peer.running().is_none());
        assert_eq!(peer.state(job), DiscardJobState::Running);
        assert!(began.elapsed() < RPC_BOUND);
        assert!(matches!(
            peer.finish(job, DiscardVerb::Record, &items),
            DiscardAnswer::Recorded { records } if records.len() == 1
        ));
        assert!(began.elapsed() > RPC_BOUND);
        peer.close();
    }

    #[test]
    fn a_write_past_every_deadline_and_a_reconnect_runs_on_is_reported_and_keeps_the_gate() {
        if crate::isolated_home::isolated("discard::a_write_past_every_deadline_and_a_reconnect_runs_on_is_reported_and_keeps_the_gate") {
            return;
        }
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt", "b.txt"]);
                write(workspace, "a.txt", "edited\n");
                write(workspace, "b.txt", "edited\n");
                run(workspace, &["branch", "other"]);
            },
            |base, supervisor| supervisor.with_git_runner(gated(base, RESTORE)),
        );
        let gate = Gate::of(&peer.base());
        let root = peer.root.clone();
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        let more = peer.recorded(&lettered(&[("b.txt", 'M')]));
        let began = Instant::now();
        let job = peer.start_job(DiscardVerb::Restore, &rows);
        assert!(began.elapsed() < Duration::from_secs(5));
        let started = peer.base().join("started");
        until("git's start", || started.exists());
        let running = Some(RunningWrite {
            write_id: job,
            kind: WriteKind::Restore,
        });
        assert_eq!(peer.running(), running);
        peer.drop_connection();
        thread::sleep(Duration::from_millis(300));
        peer.epoch += 1;
        peer.stream = peer.session.reattach(peer.epoch, 24, 80);
        // Everything up to the end of the resnapshot and what follows unasked:
        // nothing of the discard is pushed or replayed.
        let limit = Instant::now() + Duration::from_secs(2);
        let mut resnapshot = false;
        while Instant::now() < limit {
            let Ok(frame) = crate::frames::read_envelope(&mut peer.stream) else {
                continue;
            };
            assert!(
                !matches!(
                    frame.operation,
                    Operation::DiscardStarted { .. }
                        | Operation::DiscardState { .. }
                        | Operation::DiscardPart { .. }
                        | Operation::WriteRunning { .. }
                        | Operation::BranchWriteState { .. }
                ),
                "pushed unasked"
            );
            resnapshot |= matches!(
                frame.operation,
                Operation::TerminalOutput { done: true, .. }
            );
        }
        assert!(resnapshot);
        // The client asks, and the gate is kept for every write.
        assert_eq!(peer.running(), running);
        assert_eq!(
            peer.submit(DiscardVerb::Restore, &more),
            Operation::DiscardStarted {
                job_id: job,
                fresh: false
            }
        );
        assert_eq!(peer.branch("second"), (job, false));
        assert_eq!(peer.state(job), DiscardJobState::Running);
        assert_eq!(
            peer.ask(Operation::BranchWriteStatus { write_id: job }),
            Operation::BranchWriteState {
                write_id: job,
                state: WriteState::Running
            }
        );
        // Past the 9 s deadline of git's reads and the 10 s RPC bound.
        let past = RPC_BOUND + Duration::from_secs(1);
        thread::sleep(past.saturating_sub(began.elapsed()));
        assert_eq!(peer.state(job), DiscardJobState::Running);
        assert_eq!(read(&root, "a.txt"), "edited\n");
        gate.open();
        assert!(matches!(
            peer.finish(job, DiscardVerb::Restore, &rows),
            DiscardAnswer::Written { results, .. } if results[0].result == OutcomeWire::Done
        ));
        assert!(began.elapsed() > RPC_BOUND, "never killed");
        assert_eq!(read(&root, "a.txt"), "a.txt\n");
        assert_eq!(
            read(&root, "b.txt"),
            "edited\n",
            "nothing started meanwhile"
        );
        assert_eq!(peer.running(), None);
        // What the dropped connection recorded is still its own file's record:
        // it travels with the client, not with the connection.
        assert_eq!(peer.write(DiscardVerb::Restore, &more), [OutcomeWire::Done]);
        assert!(peer.branch("third").1);
        peer.close();
    }

    #[test]
    fn a_branch_write_and_a_discard_exclude_each_other_across_a_root_change() {
        if crate::isolated_home::isolated(
            "discard::a_branch_write_and_a_discard_exclude_each_other_across_a_root_change",
        ) {
            return;
        }
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt", "sub/b.txt"]);
                write(workspace, "a.txt", "edited\n");
                write(workspace, "sub/b.txt", "edited\n");
            },
            |base, supervisor| {
                supervisor.with_git_runner(gated(base, "*' switch '*|*' restore --worktree '*"))
            },
        );
        let gate = Gate::of(&peer.base());
        let root = peer.root.clone();
        let started = peer.base().join("started");
        let rows = peer.recorded(&lettered(&[("sub/b.txt", 'M')]));
        // A branch write runs: no discard starts, whatever the root.
        let (branch, fresh) = peer.branch("one");
        assert!(fresh);
        until("git's start", || started.exists());
        let busy = Operation::DiscardStarted {
            job_id: branch,
            fresh: false,
        };
        assert_eq!(peer.submit(DiscardVerb::Restore, &rows), busy);
        assert_eq!(peer.state(branch), DiscardJobState::Running);
        peer.select(&root.join("sub"));
        assert_eq!(peer.submit(DiscardVerb::Restore, &rows), busy);
        assert_eq!(
            peer.submit(DiscardVerb::Delete, &{
                let mut rows = rows.clone();
                rows.0[0].letter = None;
                rows
            }),
            busy
        );
        assert_eq!(read(&root, "sub/b.txt"), "edited\n");
        gate.open();
        until("the branch write", || peer.running().is_none());
        assert_eq!(peer.state(branch), DiscardJobState::Unknown);
        // A discard of this root runs: after another root change its write
        // still holds the tab, and its state is still known.
        fs::remove_file(&started).unwrap();
        gate.shut();
        let job = peer.start_job(DiscardVerb::Restore, &rows);
        until("git's start", || started.exists());
        peer.select(&root);
        assert_eq!(peer.branch("two"), (job, false));
        assert_eq!(peer.state(job), DiscardJobState::Running);
        gate.open();
        assert!(matches!(
            peer.finish(job, DiscardVerb::Restore, &rows),
            DiscardAnswer::Written { results, .. } if results[0].result == OutcomeWire::Done
        ));
        assert_eq!(read(&root, "sub/b.txt"), "sub/b.txt\n");
        assert_eq!(read(&root, "a.txt"), "edited\n");
        assert!(peer.branch("two").1);
        peer.close();
    }

    #[test]
    fn a_held_step_of_another_root_or_repository_is_refused() {
        if crate::isolated_home::isolated(
            "discard::a_held_step_of_another_root_or_repository_is_refused",
        ) {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            repository(workspace, &["a.txt", "sub/a.txt"]);
            write(workspace, "a.txt", "edited\n");
            write(workspace, "sub/a.txt", "edited\n");
        });
        let root = peer.root.clone();
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        // The tab moved on; the step still names the root it was confirmed for.
        peer.select(&root.join("sub"));
        peer.root = root.clone();
        assert_eq!(
            error_of(&peer.submit(DiscardVerb::Restore, &rows)),
            Some(ErrorCode::Stale)
        );
        // The same folder became another repository.
        peer.select(&root.join("sub"));
        run(&root.join("sub"), &["init", "-q"]);
        for verb in [DiscardVerb::Check, DiscardVerb::Record] {
            let items = if verb == DiscardVerb::Check {
                DiscardItems::default()
            } else {
                paths(&["sub/a.txt"])
            };
            assert!(invalid(&peer.run(verb, &items)), "{verb:?}");
        }
        assert!(invalid(
            &peer.run(DiscardVerb::Unstage, &lettered(&[("sub/a.txt", 'M')]))
        ));
        // A repository this tab never showed.
        peer.select(&root);
        peer.toplevel = root.parent().unwrap().to_path_buf();
        assert!(invalid(&peer.run(DiscardVerb::Restore, &rows)));
        assert_eq!(read(&root, "a.txt"), "edited\n");
        assert_eq!(read(&root, "sub/a.txt"), "edited\n");
        peer.close();
    }

    #[test]
    fn a_request_that_names_a_path_outside_the_root_is_refused_whole() {
        if crate::isolated_home::isolated(
            "discard::a_request_that_names_a_path_outside_the_root_is_refused_whole",
        ) {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            repository(workspace, &["out.txt", "sub/in.txt", "subway/x"]);
            write(workspace, "out.txt", "edited\n");
            write(workspace, "sub/in.txt", "edited\n");
            write(workspace, "subway/x", "edited\n");
            write(workspace, "new.txt", "new\n");
            write(workspace, "sub/new.txt", "new\n");
            std::os::unix::fs::symlink(workspace.join("subway"), workspace.join("sub/link"))
                .unwrap();
        });
        let root = peer.root.clone();
        // Recorded while it was inside, then the root narrowed.
        let restore = peer.recorded(&lettered(&[("sub/in.txt", 'M'), ("out.txt", 'M')]));
        let sibling = peer.recorded(&lettered(&[("subway/x", 'M')]));
        let delete = peer.recorded(&paths(&["sub/new.txt", "new.txt"]));
        let before = status(&root);
        peer.select(&root.join("sub"));
        for (verb, items) in [
            (DiscardVerb::Restore, restore.clone()),
            (DiscardVerb::Restore, sibling),
            (
                DiscardVerb::Unstage,
                lettered(&[("sub/in.txt", 'M'), ("out.txt", 'M')]),
            ),
            (DiscardVerb::Delete, delete.clone()),
            (DiscardVerb::Record, paths(&["sub/in.txt", "out.txt"])),
            (DiscardVerb::Submodules, paths(&["sub/in.txt", "out.txt"])),
            // A name that only begins like the root.
            (DiscardVerb::Record, paths(&["subway/x"])),
            (DiscardVerb::Submodules, paths(&["subway/x"])),
        ] {
            assert!(invalid(&peer.run(verb, &items)), "{verb:?}");
        }
        let renamed = DiscardItems(vec![DiscardItem {
            original: Some(git_path("out.txt")),
            letter: Some('R'),
            ..DiscardItem::path(git_path("sub/in.txt"))
        }]);
        assert!(invalid(&peer.run(DiscardVerb::Unstage, &renamed)));
        assert_eq!(status(&root), before, "nothing was written or deleted");
        assert_eq!(read(&root, "sub/in.txt"), "edited\n");
        assert!(root.join("sub/new.txt").exists());
        // A link inside the root that leads out of it is never read through.
        let through = peer.recorded(&lettered(&[("sub/link/x", 'M')]));
        assert_eq!(
            peer.write(DiscardVerb::Restore, &through),
            [OutcomeWire::Skipped(SkipWire::NoLongerAsConfirmed)]
        );
        // What lies inside is done, with the same records.
        let inside = DiscardItems(vec![restore.0[0].clone()]);
        assert_eq!(
            peer.write(DiscardVerb::Restore, &inside),
            [OutcomeWire::Done]
        );
        let inside = DiscardItems(vec![delete.0[0].clone()]);
        assert_eq!(peer.delete(&inside), [DeletedWire::Deleted]);
        assert_eq!(read(&root, "out.txt"), "edited\n");
        peer.close();
    }

    #[test]
    fn another_tab_epoch_or_generation_is_refused_for_every_discard_request() {
        if crate::isolated_home::isolated(
            "discard::another_tab_epoch_or_generation_is_refused_for_every_discard_request",
        ) {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            repository(workspace, &["a.txt"]);
            write(workspace, "a.txt", "edited\n");
        });
        let root = peer.root.clone();
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        let bytes = rows.encode(DiscardVerb::Restore).unwrap();
        let begin = peer.begin(1, DiscardVerb::Restore, &rows, &bytes);
        let chunk = Operation::DiscardChunk {
            transfer_id: 1,
            part: 0,
            data: discard_part(&bytes, 0).unwrap(),
        };
        let start = Operation::DiscardStart { transfer_id: 1 };
        let own = peer.identity();
        let foreign = [
            Identity {
                epoch: own.epoch + 1,
                ..own.clone()
            },
            Identity {
                tab: TabCapability::random().unwrap(),
                ..own.clone()
            },
            Identity {
                authority: AuthorityId([9; 16]),
                ..own.clone()
            },
        ];
        let later = Identity {
            generation: own.generation + 1,
            ..own.clone()
        };
        let stale = Operation::Error {
            code: ErrorCode::Stale,
        };
        let everything = [
            begin.clone(),
            chunk.clone(),
            start.clone(),
            Operation::DiscardAbort { transfer_id: 1 },
            Operation::DiscardStatus { job_id: 1 },
            Operation::DiscardRead { job_id: 1, part: 0 },
            Operation::DiscardCancel { job_id: 1 },
            Operation::WriteQuery,
        ];
        let mut refused = |identity: &Identity, operation: &Operation| {
            let id = peer.send_as(identity.clone(), operation.clone());
            assert_eq!(
                live::reply_to(&mut peer.stream, id),
                std::slice::from_ref(&stale)
            );
        };
        for operation in &everything {
            for identity in &foreign {
                refused(identity, operation);
            }
        }
        for operation in &everything[..3] {
            refused(&later, operation);
        }
        // A write belongs to the repository: its state is known under any root.
        for operation in &everything[3..] {
            let id = peer.send_as(later.clone(), operation.clone());
            assert_ne!(
                live::reply_to(&mut peer.stream, id),
                std::slice::from_ref(&stale)
            );
        }
        // A transfer begun under one root is not finished under the next.
        assert_eq!(peer.ask(begin), Operation::Ack);
        assert_eq!(peer.ask(chunk), Operation::Ack);
        let same = peer.root.clone();
        peer.select(&same);
        assert_eq!(error_of(&peer.ask(start)), Some(ErrorCode::InvalidRequest));
        assert_eq!(peer.running(), None);
        assert_eq!(read(&root, "a.txt"), "edited\n");
        peer.close();
    }

    #[test]
    fn an_unfinished_reordered_or_abandoned_transfer_starts_nothing() {
        if crate::isolated_home::isolated(
            "discard::an_unfinished_reordered_or_abandoned_transfer_starts_nothing",
        ) {
            return;
        }
        // Longer than a part takes on a slow host.
        let idle = Duration::from_secs(3);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt", "keep.txt"]);
                write(workspace, "a.txt", "edited\n");
                for n in 0..1500 {
                    write(workspace, &format!("untracked file number {n:05}"), "x");
                }
            },
            move |_, supervisor| supervisor.with_waits(DETACHED_LEASE, idle),
        );
        let root = peer.root.clone();
        let names: Vec<String> = (0..1500)
            .map(|n| format!("untracked file number {n:05}"))
            .collect();
        let items = peer.recorded(&paths(&names));
        let bytes = items.encode(DiscardVerb::Delete).unwrap();
        let parts = discard_parts(bytes.len() as u64);
        assert!(parts >= 3);
        let chunk = |transfer_id, part| Operation::DiscardChunk {
            transfer_id,
            part,
            data: discard_part(&bytes, part).unwrap(),
        };
        let start = |transfer_id| Operation::DiscardStart { transfer_id };
        let invalid = Some(ErrorCode::InvalidRequest);
        // Each way to send it wrong; none of them starts anything, and a wrong
        // part ends its transfer.
        let wrong: [&[u32]; 4] = [&[1], &[0, 0], &[0, 2], &[0, 1]];
        for (at, sent) in wrong.iter().enumerate() {
            let id = 10 + at as u64;
            let begin = peer.begin(id, DiscardVerb::Delete, &items, &bytes);
            assert_eq!(peer.ask(begin), Operation::Ack);
            let (last, before) = sent.split_last().unwrap();
            for part in before {
                assert_eq!(peer.ask(chunk(id, *part)), Operation::Ack);
            }
            let reply = peer.ask(chunk(id, *last));
            if at == 3 {
                // In order, but not whole.
                assert_eq!(reply, Operation::Ack);
            } else {
                assert_eq!(error_of(&reply), invalid, "{sent:?}");
                assert_eq!(error_of(&peer.ask(chunk(id, *last))), invalid);
            }
            assert_eq!(error_of(&peer.ask(start(id))), invalid, "{sent:?}");
        }
        // Oversized: more than it stated.
        let begin = discard_begin(
            20,
            DiscardVerb::Delete,
            wire(&root),
            wire(&root),
            &items,
            &bytes[..bytes.len() - 1],
        )
        .unwrap();
        assert_eq!(peer.ask(begin), Operation::Ack);
        for part in 0..parts - 1 {
            assert_eq!(peer.ask(chunk(20, part)), Operation::Ack);
        }
        assert_eq!(error_of(&peer.ask(chunk(20, parts - 1))), invalid);
        assert_eq!(error_of(&peer.ask(start(20))), invalid);
        // One unfinished transfer at a time; another id does not touch it.
        let begin = peer.begin(30, DiscardVerb::Delete, &items, &bytes);
        assert_eq!(peer.ask(begin), Operation::Ack);
        let second = peer.begin(31, DiscardVerb::Delete, &items, &bytes);
        assert_eq!(error_of(&peer.ask(second.clone())), Some(ErrorCode::Limit));
        assert_eq!(error_of(&peer.ask(chunk(31, 0))), invalid);
        assert_eq!(error_of(&peer.ask(start(31))), invalid);
        assert_eq!(
            peer.ask(Operation::DiscardAbort { transfer_id: 31 }),
            Operation::Ack
        );
        assert_eq!(peer.ask(chunk(30, 0)), Operation::Ack);
        assert_eq!(
            peer.ask(Operation::DiscardAbort { transfer_id: 30 }),
            Operation::Ack
        );
        assert_eq!(error_of(&peer.ask(chunk(30, 1))), invalid);
        // Without a part for too long.
        assert_eq!(peer.ask(second), Operation::Ack);
        assert_eq!(peer.ask(chunk(31, 0)), Operation::Ack);
        thread::sleep(idle + Duration::from_millis(300));
        assert_eq!(error_of(&peer.ask(chunk(31, 1))), invalid);
        assert_eq!(error_of(&peer.ask(start(31))), invalid);
        // Cut off with its connection, before its last part and after it.
        for sent in [parts - 1, parts] {
            let id = 40 + u64::from(sent);
            let begin = peer.begin(id, DiscardVerb::Delete, &items, &bytes);
            assert_eq!(peer.ask(begin), Operation::Ack);
            for part in 0..sent {
                assert_eq!(peer.ask(chunk(id, part)), Operation::Ack);
            }
            peer.drop_connection();
            peer.reattach();
            if sent < parts {
                assert_eq!(error_of(&peer.ask(chunk(id, sent))), invalid);
            }
            assert_eq!(error_of(&peer.ask(start(id))), invalid);
        }
        // Whole bytes that are not the request they say they are.
        for broken in [
            bytes[..bytes.len() - 1].to_vec(),
            b"[]".to_vec(),
            vec![b'['; 9],
        ] {
            let begin = discard_begin(
                50,
                DiscardVerb::Delete,
                wire(&root),
                wire(&root),
                &items,
                &broken,
            )
            .unwrap();
            assert_eq!(peer.ask(begin), Operation::Ack);
            for part in 0..discard_parts(broken.len() as u64) {
                let chunk = Operation::DiscardChunk {
                    transfer_id: 50,
                    part,
                    data: discard_part(&broken, part).unwrap(),
                };
                assert_eq!(peer.ask(chunk), Operation::Ack);
            }
            let Operation::DiscardStarted {
                job_id,
                fresh: FRESH,
            } = peer.ask(start(50))
            else {
                panic!("not acknowledged")
            };
            assert!(matches!(
                peer.finish(job_id, DiscardVerb::Delete, &items),
                DiscardAnswer::Refused(DiscardRefusal::Invalid { .. })
            ));
        }
        assert_eq!(peer.running(), None);
        for name in &names {
            assert!(root.join(name).exists(), "{name}");
        }
        assert_eq!(read(&root, "a.txt"), "edited\n");
        peer.close();
    }

    #[test]
    fn transfers_recordings_and_lookups_are_bounded_per_tab() {
        if crate::isolated_home::isolated(
            "discard::transfers_recordings_and_lookups_are_bounded_per_tab",
        ) {
            return;
        }
        let hold = Arc::new(AtomicBool::new(true));
        let held = Arc::clone(&hold);
        let reached = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&reached);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "edited\n");
            },
            move |base, supervisor| {
                supervisor
                    .with_git_runner(wrapped(
                        base,
                        &format!(
                            "case \"$*\" in *ls-files*) while [ -e '{}' ]; do sleep 0.05; done ;; esac",
                            base.join("hold").display()
                        ),
                    ))
                    .with_work_probe(move |point| {
                        if point == WorkPoint::Recording {
                            seen.fetch_add(1, Ordering::SeqCst);
                        }
                        while point == WorkPoint::Recording && held.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(5));
                        }
                    })
            },
        );
        let limit = Some(ErrorCode::Limit);
        let items = paths(&["a.txt"]);
        fs::write(peer.base().join("hold"), "").unwrap();
        let recordings: Vec<u64> = (0..MAX_DISCARD_RECORDINGS)
            .map(|_| peer.start_job(DiscardVerb::Record, &items))
            .collect();
        assert_eq!(error_of(&peer.submit(DiscardVerb::Record, &items)), limit);
        // Lookups and checks have a bound of their own.
        let lookups: Vec<u64> = (0..MAX_DISCARD_LOOKUPS)
            .map(|_| peer.start_job(DiscardVerb::Submodules, &items))
            .collect();
        assert_eq!(
            error_of(&peer.submit(DiscardVerb::Check, &DiscardItems::default())),
            limit
        );
        assert_eq!(peer.ask(Operation::Heartbeat), Operation::Ack);
        until("the recordings", || {
            reached.load(Ordering::SeqCst) == recordings.len()
        });
        // One that is no longer wanted makes room once its thread has ended.
        assert_eq!(
            peer.ask(Operation::DiscardCancel {
                job_id: recordings[0]
            }),
            Operation::Ack
        );
        assert_eq!(peer.state(recordings[0]), DiscardJobState::Unknown);
        assert_eq!(error_of(&peer.submit(DiscardVerb::Record, &items)), limit);
        hold.store(false, Ordering::SeqCst);
        let next = peer.start_job_when_free(DiscardVerb::Record, &items);
        fs::remove_file(peer.base().join("hold")).unwrap();
        for job in lookups {
            peer.finish(job, DiscardVerb::Submodules, &items);
        }
        // One answer is read at a time; another waits for its end.
        for job in [recordings[1], recordings[2], next] {
            peer.wait(job);
        }
        peer.finish(recordings[1], DiscardVerb::Record, &items);
        // A dropped connection takes every recording with it.
        peer.drop_connection();
        peer.reattach();
        for job in [recordings[2], recordings[3], next] {
            assert_eq!(peer.state(job), DiscardJobState::Unknown);
            assert_eq!(peer.part(job, 0), Err(ErrorCode::InvalidRequest));
        }
        // Everything buffered counts, the unfinished transfer included: two
        // thirds of the bound do not fit twice.
        let most = MAX_DISCARD_BYTES / 3 * 2;
        let begin = |transfer_id| Operation::DiscardBegin {
            transfer_id,
            verb: DiscardVerb::Record,
            root: wire(&peer.root),
            toplevel: wire(&peer.root),
            paths: 1,
            parts: MAX_DISCARD_PARTS,
            total: most,
        };
        let (first, second) = (begin(1), begin(2));
        assert_eq!(peer.ask(first), Operation::Ack);
        assert_eq!(error_of(&peer.ask(second.clone())), limit);
        assert_eq!(
            peer.ask(Operation::DiscardAbort { transfer_id: 1 }),
            Operation::Ack
        );
        assert_eq!(peer.ask(second), Operation::Ack);
        // A stated size no transfer has ends the connection that stated it.
        let over = WireEnvelope::new(
            peer.identity(),
            9000,
            Operation::DiscardBegin {
                transfer_id: 3,
                verb: DiscardVerb::Record,
                root: wire(&peer.root),
                toplevel: wire(&peer.root),
                paths: MAX_DISCARD_PATHS + 1,
                parts: 1,
                total: 10,
            },
        );
        assert!(write_envelope(&mut peer.stream, &over).is_err());
        let raw = serde_json::to_vec(&over).unwrap();
        use std::io::Write;
        peer.stream
            .write_all(&(raw.len() as u32).to_be_bytes())
            .unwrap();
        peer.stream.write_all(&raw).unwrap();
        peer.reattach();
        assert_eq!(peer.ask(Operation::Heartbeat), Operation::Ack);
        peer.close();
    }

    impl Peer {
        fn start_job_when_free(&mut self, verb: DiscardVerb, items: &DiscardItems) -> u64 {
            let limit = Instant::now() + Duration::from_secs(20);
            loop {
                match self.submit(verb, items) {
                    Operation::DiscardStarted { job_id, .. } => return job_id,
                    Operation::Error {
                        code: ErrorCode::Limit,
                    } if Instant::now() < limit => thread::sleep(Duration::from_millis(50)),
                    other => panic!("{:?}", error_of(&other)),
                }
            }
        }
    }

    #[test]
    fn an_answer_is_read_once_in_order_one_at_a_time_and_dropped_when_left() {
        if crate::isolated_home::isolated(
            "discard::an_answer_is_read_once_in_order_one_at_a_time_and_dropped_when_left",
        ) {
            return;
        }
        // Longer than an answer takes to make and to read on a slow host.
        let idle = Duration::from_secs(4);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                for n in 0..400 {
                    write(workspace, &format!("f{n}"), "x");
                }
            },
            move |_, supervisor| supervisor.with_waits(DETACHED_LEASE, idle),
        );
        let names: Vec<String> = (0..400).map(|n| format!("f{n}")).collect();
        let items = paths(&names);
        let invalid = Err(ErrorCode::InvalidRequest);
        let one = peer.start_job(DiscardVerb::Record, &items);
        assert!(peer.wait(one).0 >= 3);
        let two = peer.start_job(DiscardVerb::Record, &items);
        peer.wait(two);
        assert_eq!(peer.part(one, 1), invalid, "a gap");
        assert!(peer.part(one, 0).is_ok());
        assert_eq!(peer.part(two, 0), Err(ErrorCode::Limit), "one at a time");
        assert_eq!(peer.part(one, 0), invalid, "a repeat ends the transfer");
        // Begun again it is whole; so is the other.
        for job in [one, two] {
            assert!(matches!(
                peer.finish(job, DiscardVerb::Record, &items),
                DiscardAnswer::Recorded { records } if records.len() == 400
            ));
            assert_eq!(peer.part(job, 0), invalid, "read once");
        }
        // Left in the middle.
        let left = peer.start_job(DiscardVerb::Record, &items);
        peer.wait(left);
        assert!(peer.part(left, 0).is_ok());
        thread::sleep(idle + Duration::from_millis(300));
        assert_eq!(peer.part(left, 1), invalid);
        assert_eq!(peer.state(left), DiscardJobState::Unknown);
        // An answer that does not exist yet, or never will.
        assert_eq!(peer.part(987, 0), invalid);
        // A write is never cancelled.
        let rows = peer.recorded(&paths(&["f1"]));
        let job = peer.start_job(DiscardVerb::Delete, &rows);
        assert_eq!(
            error_of(&peer.ask(Operation::DiscardCancel { job_id: job })),
            Some(ErrorCode::InvalidRequest)
        );
        assert!(matches!(
            peer.finish(job, DiscardVerb::Delete, &rows),
            DiscardAnswer::Deleted { .. }
        ));
        peer.close();
    }

    #[test]
    fn recorded_states_are_made_and_checked_on_the_server_for_one_path_and_tab() {
        if crate::isolated_home::isolated(
            "discard::recorded_states_are_made_and_checked_on_the_server_for_one_path_and_tab",
        ) {
            return;
        }
        let prepare = |workspace: &Path| {
            repository(
                workspace,
                &["a.txt", "b.txt", "gone.txt", "gone2.txt", "mode.txt"],
            );
            for file in ["a.txt", "b.txt", "mode.txt"] {
                write(workspace, file, "edited\n");
            }
            for file in ["gone.txt", "gone2.txt"] {
                fs::remove_file(workspace.join(file)).unwrap();
            }
            write(workspace, "u1", "same");
            write(workspace, "u2", "same");
        };
        let mut peer = Peer::plain(prepare);
        let root = peer.root.clone();
        let changed = OutcomeWire::Skipped(SkipWire::ChangedSinceAsked);
        let rows = lettered(&[("a.txt", 'M'), ("b.txt", 'M')]);
        let good = peer.recorded(&rows);
        // Without a record the request is refused whole.
        for verb in [DiscardVerb::Restore, DiscardVerb::Delete] {
            let mut items = if verb == DiscardVerb::Restore {
                good.clone()
            } else {
                peer.recorded(&paths(&["u1", "u2"]))
            };
            items.0[1].record = None;
            assert!(items.encode(verb).is_err());
            let bytes = serde_json::to_vec(&items).unwrap();
            let begin = peer.begin(1, verb, &items, &bytes);
            assert_eq!(peer.ask(begin), Operation::Ack);
            let chunk = Operation::DiscardChunk {
                transfer_id: 1,
                part: 0,
                data: discard_part(&bytes, 0).unwrap(),
            };
            assert_eq!(peer.ask(chunk), Operation::Ack);
            let Operation::DiscardStarted { job_id, .. } =
                peer.ask(Operation::DiscardStart { transfer_id: 1 })
            else {
                panic!("not acknowledged")
            };
            let answer = peer.finish(job_id, verb, &items);
            assert!(invalid(&answer), "{answer:?}");
        }
        // The record of another path, also of one that is absent like it.
        let mut swapped = good.clone();
        swapped.0[0].record = good.0[1].record.clone();
        assert_eq!(
            peer.write(DiscardVerb::Restore, &swapped),
            [changed, OutcomeWire::Done]
        );
        assert_eq!(read(&root, "a.txt"), "edited\n");
        assert_eq!(read(&root, "b.txt"), "b.txt\n");
        let absent = peer.recorded(&lettered(&[("gone.txt", 'D'), ("gone2.txt", 'D')]));
        let mut swapped = absent.clone();
        swapped.0[0].record = absent.0[1].record.clone();
        assert_eq!(
            peer.write(
                DiscardVerb::Restore,
                &DiscardItems(vec![swapped.0[0].clone()])
            ),
            [changed]
        );
        assert!(!root.join("gone.txt").exists());
        assert_eq!(
            peer.write(
                DiscardVerb::Restore,
                &DiscardItems(vec![absent.0[0].clone()])
            ),
            [OutcomeWire::Done]
        );
        // A record that was altered.
        let json = serde_json::to_string(&DiscardItems(vec![good.0[0].clone()])).unwrap();
        let altered = json.replace("\"size\":7", "\"size\":8");
        assert_ne!(json, altered);
        let altered: DiscardItems = serde_json::from_str(&altered).unwrap();
        assert_eq!(peer.write(DiscardVerb::Restore, &altered), [changed]);
        // A record of another machine: another supervisor on the same files.
        let other = {
            let mut other = Peer::plain(|_| {});
            let (workspace, root) = (other.root.clone(), root.clone());
            other.select(&root);
            other.toplevel = root.clone();
            let items = other.recorded(&DiscardItems(vec![rows.0[0].clone()]));
            let files = other.recorded(&paths(&["u1"]));
            other.select(&workspace);
            other.close();
            (items, files)
        };
        assert_eq!(peer.write(DiscardVerb::Restore, &other.0), [changed]);
        assert_eq!(
            peer.delete(&other.1),
            [DeletedWire::Skipped(SkipWire::ChangedSinceAsked)]
        );
        assert_eq!(read(&root, "a.txt"), "edited\n");
        // A file rewritten, or whose permissions changed, since it was asked.
        let asked = peer.recorded(&lettered(&[("a.txt", 'M'), ("mode.txt", 'M')]));
        let files = peer.recorded(&paths(&["u1", "u2"]));
        write(&root, "a.txt", "EDITED\n");
        fs::set_permissions(root.join("mode.txt"), fs::Permissions::from_mode(0o600)).unwrap();
        write(&root, "u1", "SAME");
        assert_eq!(peer.write(DiscardVerb::Restore, &asked), [changed, changed]);
        assert_eq!(
            peer.delete(&files),
            [
                DeletedWire::Skipped(SkipWire::ChangedSinceAsked),
                DeletedWire::Deleted
            ]
        );
        assert_eq!(read(&root, "a.txt"), "EDITED\n");
        assert_eq!(read(&root, "u1"), "SAME");
        // Asked again, it acts on what is there now.
        let again = peer.recorded(&lettered(&[("a.txt", 'M')]));
        assert_eq!(
            peer.write(DiscardVerb::Restore, &again),
            [OutcomeWire::Done]
        );
        peer.close();
    }

    #[test]
    fn names_that_are_not_text_reach_git_byte_for_byte() {
        if crate::isolated_home::isolated(
            "discard::names_that_are_not_text_reach_git_byte_for_byte",
        ) {
            return;
        }
        let first: &[u8] = b"dir/same-\xff";
        let second: &[u8] = b"dir/same-\xfe";
        let mut peer = Peer::plain(move |workspace| {
            repository(workspace, &["a.txt"]);
            // Only in the index: not every filesystem holds such names.
            let id = run(workspace, &["rev-parse", "HEAD:a.txt"]);
            let id = String::from_utf8(id).unwrap();
            let mut list = Vec::new();
            for name in [first, second] {
                list.extend_from_slice(format!("100644 {}\t", id.trim()).as_bytes());
                list.extend_from_slice(name);
                list.push(0);
            }
            let input = workspace.parent().unwrap().join("index-info");
            fs::write(&input, &list).unwrap();
            assert!(Command::new("git")
                .arg("-C")
                .arg(workspace)
                .args(["update-index", "-z", "--index-info"])
                .stdin(fs::File::open(&input).unwrap())
                .status()
                .unwrap()
                .success());
        });
        let root = peer.root.clone();
        let rows = DiscardItems(vec![DiscardItem {
            letter: Some('A'),
            ..DiscardItem::path(git_path(first))
        }]);
        assert_eq!(peer.write(DiscardVerb::Unstage, &rows), [OutcomeWire::Done]);
        let staged = run(&root, &["diff", "--cached", "--name-only", "-z"]);
        assert_eq!(staged, [second, b"\0"].concat());
        peer.close();
    }

    #[test]
    fn untracked_deletions_are_permanent_link_safe_and_checked_right_before_each_file() {
        if crate::isolated_home::isolated("discard::untracked_deletions_are_permanent_link_safe_and_checked_right_before_each_file") {
            return;
        }
        let swap = Arc::new(std::sync::Mutex::new(None::<PathBuf>));
        let target = Arc::clone(&swap);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["tracked.txt"]);
                for file in [
                    "plain",
                    "folder/last",
                    "became-folder",
                    "became-repository",
                    "became-fifo",
                    "became-staged",
                    "became-ignored",
                    "swapped-late",
                ] {
                    write(workspace, file, "x");
                }
                let outside = workspace.parent().unwrap().join("outside");
                write(&outside, "kept", "kept");
                std::os::unix::fs::symlink(&outside, workspace.join("link")).unwrap();
            },
            move |_, supervisor| {
                supervisor.with_work_probe(move |point| {
                    // Right before the last file is reached a folder with
                    // content takes its place.
                    if point == WorkPoint::Deleting(8) {
                        if let Some(root) = target.lock().unwrap().as_ref() {
                            fs::remove_file(root.join("swapped-late")).unwrap();
                            write(root, "swapped-late/inner", "kept");
                        }
                    }
                })
            },
        );
        let root = peer.root.clone();
        *swap.lock().unwrap() = Some(root.clone());
        let items = peer.recorded(&paths(&[
            "plain",
            "folder/last",
            "became-folder",
            "became-repository",
            "became-fifo",
            "became-staged",
            "became-ignored",
            "link",
            "swapped-late",
        ]));
        for file in ["became-folder", "became-repository", "became-fifo"] {
            fs::remove_file(root.join(file)).unwrap();
        }
        write(&root, "became-folder/inner", "kept");
        repository(&root.join("became-repository"), &["inner"]);
        assert!(Command::new("mkfifo")
            .arg(root.join("became-fifo"))
            .status()
            .unwrap()
            .success());
        run(&root, &["add", "became-staged"]);
        fs::write(root.join(".git/info/exclude"), "became-ignored\n").unwrap();
        let results = peer.delete(&items);
        assert_eq!(results[0], DeletedWire::Deleted);
        assert_eq!(results[1], DeletedWire::Deleted);
        for (at, result) in results.iter().enumerate().take(7).skip(2) {
            assert!(
                matches!(result, DeletedWire::Skipped(_)),
                "{at}: {result:?}"
            );
        }
        assert_eq!(results[7], DeletedWire::Deleted);
        assert!(matches!(results[8], DeletedWire::Skipped(_)));
        assert!(!root.join("plain").exists());
        assert!(root.join("folder").is_dir(), "an emptied folder is kept");
        assert_eq!(read(&root, "became-folder/inner"), "kept");
        assert!(root.join("became-repository/.git").exists());
        assert!(root.join("became-fifo").symlink_metadata().is_ok());
        assert!(root.join("became-staged").exists());
        assert!(root.join("became-ignored").exists());
        assert_eq!(read(&root, "swapped-late/inner"), "kept");
        assert!(root.join("link").symlink_metadata().is_err());
        let outside = root.parent().unwrap().join("outside");
        assert_eq!(read(&outside, "kept"), "kept", "a link is the link");
        peer.close();
    }

    #[test]
    fn untracked_groups_are_read_once_again_when_they_expire_and_skipped_when_unread() {
        if crate::isolated_home::isolated("discard::untracked_groups_are_read_once_again_when_they_expire_and_skipped_when_unread") {
            return;
        }
        let names: Vec<String> = (0..150).map(|n| format!("u{n:03}")).collect();
        let all = names.clone();
        let place = Arc::new(std::sync::Mutex::new(None::<PathBuf>));
        let probe_place = Arc::clone(&place);
        let mut peer = Peer::start(
            move |workspace| {
                repository(workspace, &["a.txt"]);
                for name in &all {
                    write(workspace, name, "x");
                }
            },
            move |base, supervisor| {
                let log = base.join("reads");
                let fail = base.join("fail");
                supervisor
                    .with_git_runner(wrapped(
                        base,
                        &format!(
                            "case \"$*\" in *' status '*) echo status >> '{}'; [ -e '{}' ] && exit 3 ;; esac",
                            log.display(),
                            fail.display()
                        ),
                    ))
                    .with_work_probe(move |point| {
                        let place = probe_place.lock().unwrap();
                        let Some(root) = place.as_ref() else { return };
                        match point {
                            // After the second group was read, and then past its
                            // life: what is staged meanwhile is seen.
                            WorkPoint::Deleting(70) => {
                                thread::sleep(Duration::from_millis(3_200));
                                run(root, &["add", "u071"]);
                            }
                            WorkPoint::Deleting(128) => fs::write(&fail, "").unwrap(),
                            _ => {}
                        }
                    })
            },
        );
        let root = peer.root.clone();
        let items = peer.recorded(&paths(&names));
        *place.lock().unwrap() = Some(root.clone());
        let log = peer.base().join("reads");
        let _ = fs::remove_file(&log);
        let results = peer.delete(&items);
        for (at, result) in results.iter().enumerate() {
            let expected = match at {
                71 => DeletedWire::Skipped(SkipWire::NoLongerAsConfirmed),
                128.. => DeletedWire::Skipped(SkipWire::StateUnread),
                _ => DeletedWire::Deleted,
            };
            assert_eq!(*result, expected, "{at}");
            assert_eq!(
                root.join(&names[at]).exists(),
                expected != DeletedWire::Deleted
            );
        }
        // Once per group, once more for the expired one, and one failed read.
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 4);
        peer.close();
    }

    #[test]
    fn a_list_that_cannot_be_written_refuses_and_leftover_lists_go_at_the_start() {
        if crate::isolated_home::isolated(
            "discard::a_list_that_cannot_be_written_refuses_and_leftover_lists_go_at_the_start",
        ) {
            return;
        }
        let lists = made_platform::AppPaths::resolve(&made_platform::PathsInputs::from_env(
            made_platform::PlatformFamily::current(),
        ))
        .unwrap()
        .temp_dir
        .join("git-lists");
        fs::create_dir_all(&lists).unwrap();
        let leftover = lists.join(format!("made-input-{}", "0f".repeat(16)));
        fs::write(&leftover, "ab").unwrap();
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["abc", "ab/f"]);
                write(workspace, "abc", "edited\n");
                write(workspace, "ab/f", "edited\n");
            },
            |base, supervisor| {
                let file = base.join("not-a-folder");
                fs::write(&file, "").unwrap();
                supervisor.with_git_runner(slow(base, RESTORE, 0).with_list_directory(file))
            },
        );
        assert!(!leftover.exists(), "removed at companion start");
        let root = peer.root.clone();
        let rows = peer.recorded(&lettered(&[("abc", 'M')]));
        assert!(matches!(
            peer.run(DiscardVerb::Restore, &rows),
            DiscardAnswer::Refused(DiscardRefusal::Refused { .. })
        ));
        assert!(!peer.base().join("started").exists(), "git was not started");
        assert_eq!(read(&root, "abc"), "edited\n");
        assert_eq!(read(&root, "ab/f"), "edited\n");
        peer.close();
    }

    #[test]
    fn a_transport_the_repository_allows_never_runs_on_the_server() {
        if crate::isolated_home::isolated(
            "discard::a_transport_the_repository_allows_never_runs_on_the_server",
        ) {
            return;
        }
        let mut peer = Peer::start(
            |workspace| {
                // A partial clone that never fetched its contents. Not a real
                // clone: before git 2.34 writing its index fetches them again.
                repository(workspace, &["f", "h"]);
                for path in ["HEAD:f", "HEAD:h"] {
                    let id = run(workspace, &["rev-parse", path]);
                    let id = String::from_utf8(id).unwrap();
                    let (folder, file) = id.trim().split_at(2);
                    fs::remove_file(workspace.join(".git/objects").join(folder).join(file))
                        .unwrap();
                }
                write(workspace, "f", "edited\n");
                write(workspace, "h", "staged\n");
                run(workspace, &["add", "h"]);
                write(workspace, "h", "edited\n");
                for (key, value) in [
                    ("core.repositoryformatversion", "1"),
                    ("extensions.partialClone", "origin"),
                    ("remote.origin.promisor", "true"),
                    ("remote.origin.url", "x"),
                    ("remote.origin.vcs", "evil"),
                    ("protocol.evil.allow", "always"),
                ] {
                    run(workspace, &["config", key, value]);
                }
            },
            |base, supervisor| {
                let helper = base.join("git-remote-evil");
                fs::write(
                    &helper,
                    format!(
                        "#!/bin/sh\ntouch '{}'\nexit 1\n",
                        base.join("ran").display()
                    ),
                )
                .unwrap();
                fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
                // As a git before 2.45, which ignores the variable.
                supervisor.with_git_runner(wrapped(
                    base,
                    &format!(
                        "PATH='{}':\"$PATH\"; export PATH; unset GIT_NO_LAZY_FETCH",
                        base.display()
                    ),
                ))
            },
        );
        let root = peer.root.clone();
        // Control: the same git without Made's allowlist runs the helper.
        let ran = peer.base().join("ran");
        let _ = Command::new(peer.base().join("wrapped-git.sh"))
            .arg("-C")
            .arg(&root)
            .args(["-c", "protocol.allow=never", "cat-file", "-e", "HEAD:f"])
            .env_remove("GIT_ALLOW_PROTOCOL")
            .output()
            .unwrap();
        assert!(ran.exists(), "control: the helper runs");
        fs::remove_file(&ran).unwrap();
        let rows = peer.recorded(&lettered(&[("f", 'M'), ("h", 'M')]));
        let results = peer.write(DiscardVerb::Restore, &rows);
        assert!(matches!(
            results[0],
            OutcomeWire::Skipped(SkipWire::MissingContent | SkipWire::UnknownContent)
        ));
        assert_eq!(read(&root, "f"), "edited\n");
        peer.run(DiscardVerb::Unstage, &lettered(&[("h", 'M')]));
        assert!(!peer.base().join("ran").exists(), "a transport ran");
        peer.close();
    }

    #[test]
    fn closing_during_a_git_write_lets_it_finish_and_says_so() {
        if crate::isolated_home::isolated(
            "discard::closing_during_a_git_write_lets_it_finish_and_says_so",
        ) {
            return;
        }
        // More files than one git process restores.
        let names: Vec<String> = (0..150).map(|n| format!("f{n:03}")).collect();
        let all = names.clone();
        let mut peer = Peer::start(
            move |workspace| {
                let files: Vec<&str> = all.iter().map(String::as_str).collect();
                repository(workspace, &files);
                for file in files {
                    write(workspace, file, "edited\n");
                }
                write(workspace, "untracked", "kept");
            },
            |base, supervisor| supervisor.with_git_runner(gated(base, RESTORE)),
        );
        let gate = Gate::of(&peer.base());
        let (root, runtime) = (peer.root.clone(), peer.session.runtime.clone());
        let rows: Vec<(&str, char)> = names.iter().map(|name| (name.as_str(), 'M')).collect();
        let rows = peer.recorded(&lettered(&rows));
        peer.start_job(DiscardVerb::Restore, &rows);
        let started = peer.base().join("started");
        until("git's start", || started.exists());
        assert_eq!(
            peer.close_asked(),
            Operation::Closed {
                confirmed: true,
                write_continues: true
            }
        );
        gate.open();
        peer.session.ended();
        for name in &names {
            assert_eq!(read(&root, name), format!("{name}\n"));
        }
        // The later steps are the client's to start: none did.
        assert_eq!(read(&root, "untracked"), "kept");
        assert!(!runtime.exists());
    }

    #[test]
    fn closing_during_an_unstage_lets_it_finish_and_says_so() {
        if crate::isolated_home::isolated(
            "discard::closing_during_an_unstage_lets_it_finish_and_says_so",
        ) {
            return;
        }
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "staged\n");
                run(workspace, &["add", "a.txt"]);
            },
            |base, supervisor| supervisor.with_git_runner(gated(base, UNSTAGE)),
        );
        let gate = Gate::of(&peer.base());
        let root = peer.root.clone();
        peer.start_job(DiscardVerb::Unstage, &lettered(&[("a.txt", 'M')]));
        let started = peer.base().join("started");
        until("git's start", || started.exists());
        assert!(matches!(
            peer.close_asked(),
            Operation::Closed {
                write_continues: true,
                ..
            }
        ));
        gate.open();
        peer.session.ended();
        assert_eq!(status(&root), " M a.txt\n");
        assert_eq!(read(&root, "a.txt"), "staged\n");
    }

    #[test]
    fn closing_during_a_deletion_stops_it_between_two_files() {
        if crate::isolated_home::isolated(
            "discard::closing_during_a_deletion_stops_it_between_two_files",
        ) {
            return;
        }
        let names: Vec<String> = (0..100).map(|n| format!("u{n:03}")).collect();
        let all = names.clone();
        let reached = Arc::new(AtomicUsize::new(0));
        let go = Arc::new(AtomicBool::new(false));
        let (seen, gate) = (Arc::clone(&reached), Arc::clone(&go));
        let mut peer = Peer::start(
            move |workspace| {
                repository(workspace, &["a.txt"]);
                for name in &all {
                    write(workspace, name, name);
                }
            },
            move |_, supervisor| {
                supervisor.with_work_probe(move |point| {
                    if let WorkPoint::Deleting(at) = point {
                        seen.store(at, Ordering::SeqCst);
                        while at == 70 && !gate.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(5));
                        }
                    }
                })
            },
        );
        let (root, runtime) = (peer.root.clone(), peer.session.runtime.clone());
        let items = peer.recorded(&paths(&names));
        let job = peer.start_job(DiscardVerb::Delete, &items);
        until("the 70th file", || reached.load(Ordering::SeqCst) == 70);
        assert_eq!(
            peer.running(),
            Some(RunningWrite {
                write_id: job,
                kind: WriteKind::Delete
            })
        );
        // Released only once the close was answered: what answered it did not
        // wait for the file.
        assert_eq!(
            peer.close_asked(),
            Operation::Closed {
                confirmed: true,
                write_continues: false
            }
        );
        go.store(true, Ordering::SeqCst);
        peer.session.ended();
        for (at, name) in names.iter().enumerate() {
            assert_eq!(root.join(name).exists(), at >= 70, "{name}");
        }
        for name in &names[70..] {
            assert_eq!(read(&root, name), *name);
        }
        assert!(!runtime.exists());
    }

    #[test]
    fn closing_while_a_group_of_untracked_files_is_read_deletes_no_more() {
        if crate::isolated_home::isolated(
            "discard::closing_while_a_group_of_untracked_files_is_read_deletes_no_more",
        ) {
            return;
        }
        let names: Vec<String> = (0..10).map(|n| format!("u{n}")).collect();
        let all = names.clone();
        let mut peer = Peer::start(
            move |workspace| {
                repository(workspace, &["a.txt"]);
                for name in &all {
                    write(workspace, name, name);
                }
            },
            |base, supervisor| supervisor.with_git_runner(slow(base, "*' status '*", 6)),
        );
        let root = peer.root.clone();
        let items = peer.recorded(&paths(&names));
        peer.start_job(DiscardVerb::Delete, &items);
        let started = peer.base().join("started");
        until("git's start", || started.exists());
        let began = Instant::now();
        assert!(matches!(
            peer.close(),
            Operation::Closed {
                write_continues: false,
                ..
            }
        ));
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "the read is stopped with it"
        );
        for name in &names {
            assert!(root.join(name).exists());
        }
    }

    #[test]
    fn a_dropped_connection_leaves_a_deletion_running_under_the_lease() {
        if crate::isolated_home::isolated(
            "discard::a_dropped_connection_leaves_a_deletion_running_under_the_lease",
        ) {
            return;
        }
        let names: Vec<String> = (0..80).map(|n| format!("u{n:03}")).collect();
        let all = names.clone();
        let reached = Arc::new(AtomicUsize::new(0));
        let go = Arc::new(AtomicBool::new(false));
        let (seen, gate) = (Arc::clone(&reached), Arc::clone(&go));
        let mut peer = Peer::start(
            move |workspace| {
                repository(workspace, &["a.txt"]);
                for name in &all {
                    write(workspace, name, name);
                }
            },
            move |_, supervisor| {
                supervisor.with_work_probe(move |point| {
                    if let WorkPoint::Deleting(at) = point {
                        seen.store(at, Ordering::SeqCst);
                        while at == 40 && !gate.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(5));
                        }
                    }
                })
            },
        );
        let root = peer.root.clone();
        let items = peer.recorded(&paths(&names));
        let job = peer.start_job(DiscardVerb::Delete, &items);
        until("the 40th file", || reached.load(Ordering::SeqCst) == 40);
        peer.drop_connection();
        thread::sleep(Duration::from_millis(300));
        go.store(true, Ordering::SeqCst);
        until("the last file", || !root.join("u079").exists());
        peer.reattach();
        // Its result is still there, and nothing of it ran twice.
        let (parts, _) = peer.wait(job);
        assert_eq!(parts, 1);
        assert_eq!(peer.running(), None);
        for name in &names {
            assert!(!root.join(name).exists());
        }
        assert_eq!(read(&root, "a.txt"), "a.txt\n");
        peer.close();
    }

    #[test]
    fn a_status_read_carries_the_sync_counts_and_git_s_own_output_follows_unchanged() {
        if crate::isolated_home::isolated(
            "discard::a_status_read_carries_the_sync_counts_and_git_s_own_output_follows_unchanged",
        ) {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            repository(workspace, &["a.txt"]);
            write(workspace, "a.txt", "edited\n");
        });
        let bytes = peer.status_read();
        let info = made_remote::git::sync_of_status(&bytes).expect("the counts are in the read");
        assert!(info.branch.is_some(), "{info:?}");
        assert_eq!((info.ahead, info.behind), (0, 0));
        // Git's own records follow the counts, and only they do.
        let after = &bytes[bytes.iter().position(|b| *b == 0).unwrap() + 1..];
        assert_eq!(after, b" M a.txt\0");
        assert!(bytes.len() <= made_remote::protocol::MAX_GIT_BYTES as usize);
        peer.close();
    }

    #[test]
    fn the_lease_end_stops_git_and_its_children_and_no_later_group_starts() {
        if crate::isolated_home::isolated(
            "discard::the_lease_end_stops_git_and_its_children_and_no_later_group_starts",
        ) {
            return;
        }
        let names: Vec<String> = (0..130).map(|n| format!("f{n:03}")).collect();
        let all = names.clone();
        let mut peer = Peer::start(
            move |workspace| {
                let files: Vec<&str> = all.iter().map(String::as_str).collect();
                repository(workspace, &files);
                for file in files {
                    write(workspace, file, "edited\n");
                }
            },
            |base, supervisor| {
                // A git that waits behind a child of its own.
                let git = wrapped(
                    base,
                    &format!(
                        "case \"$*\" in {RESTORE}) echo $$ >> '{0}'; sleep 60 & echo $! >> '{0}'; wait ;; esac",
                        base.join("pids").display()
                    ),
                );
                supervisor
                    .with_git_runner(git)
                    .with_waits(Duration::from_secs(12), DISCARD_IDLE)
            },
        );
        let (root, runtime) = (peer.root.clone(), peer.session.runtime.clone());
        let rows: Vec<(&str, char)> = names.iter().map(|name| (name.as_str(), 'M')).collect();
        let rows = peer.recorded(&lettered(&rows));
        peer.start_job(DiscardVerb::Restore, &rows);
        let pids = peer.base().join("pids");
        let running = || -> Vec<u32> {
            fs::read_to_string(&pids)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.parse().ok())
                .collect()
        };
        until("git and its child", || running().len() == 2);
        peer.drop_connection();
        let began = Instant::now();
        peer.session.ended();
        assert!(began.elapsed() < Duration::from_secs(25));
        let found = running();
        assert_eq!(found.len(), 2, "no later group started");
        until("git's end", || {
            found.iter().all(|pid| !super::process_alive(*pid))
        });
        for name in &names {
            assert_eq!(read(&root, name), "edited\n");
        }
        assert!(!runtime.exists());
        assert!(!root.join(".git/index.lock").exists());

        // The next attach finds no session: it starts one, which shows what is
        // on the disk, runs nothing of the old one and can write again.
        let disk = status(&root);
        assert_eq!(disk.lines().count(), names.len(), "control");
        let mut again = Peer::again(&root);
        assert_eq!(again.running(), None);
        assert_eq!(again.listed(), disk);
        assert_eq!(running().len(), 2, "the old discard went on");
        let rows = again.recorded(&lettered(&[(names[0].as_str(), 'M')]));
        assert_eq!(
            again.write(DiscardVerb::Restore, &rows),
            [OutcomeWire::Done]
        );
        let disk = status(&root);
        assert_eq!(disk.lines().count(), names.len() - 1);
        assert_eq!(again.listed(), disk);
        again.close();
    }

    #[test]
    fn a_large_transfer_and_a_slow_write_delay_neither_keys_nor_output_nor_heartbeats() {
        if crate::isolated_home::isolated("discard::a_large_transfer_and_a_slow_write_delay_neither_keys_nor_output_nor_heartbeats") {
            return;
        }
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "edited\n");
            },
            |base, supervisor| supervisor.with_git_runner(gated(base, RESTORE)),
        );
        let gate = Gate::of(&peer.base());
        live::prompt_until(&mut peer.stream, &mut Vec::new());
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        let write_job = peer.start_job(DiscardVerb::Restore, &rows);
        // 40,000 paths, several megabytes each way.
        let names: Vec<String> = (0..40_000)
            .map(|n| format!("an/absent/folder/with a long enough name {n:07}"))
            .collect();
        let items = paths(&names);
        let bytes = items.encode(DiscardVerb::Record).unwrap();
        assert!(bytes.len() > 2 * 1024 * 1024);
        let begin = peer.begin(1, DiscardVerb::Record, &items, &bytes);
        assert_eq!(peer.ask(begin), Operation::Ack);
        let parts = discard_parts(bytes.len() as u64);
        let worst = std::cell::Cell::new(Duration::ZERO);
        let key = |peer: &mut Peer, n: u32| {
            let began = Instant::now();
            let identity = peer.identity();
            let text = format!("echo k$(({n}+1000000))\n");
            let data = Chunk::new(text.into_bytes()).unwrap();
            peer.send_as(identity, Operation::TerminalInput { data });
            live::output_until(
                &mut peer.stream,
                &mut Vec::new(),
                &format!("k{}", n + 1_000_000),
            );
            worst.set(worst.get().max(began.elapsed()));
        };
        for part in 0..parts {
            let chunk = Operation::DiscardChunk {
                transfer_id: 1,
                part,
                data: discard_part(&bytes, part).unwrap(),
            };
            assert_eq!(peer.ask(chunk), Operation::Ack);
            if part % 12 == 0 {
                key(&mut peer, part);
            }
        }
        let Operation::DiscardStarted { job_id, .. } =
            peer.ask(Operation::DiscardStart { transfer_id: 1 })
        else {
            panic!("not started")
        };
        while peer.state(job_id) == DiscardJobState::Running {
            key(&mut peer, 5000);
        }
        let (parts, total) = peer.wait(job_id);
        let mut progress = DiscardProgress::new(parts, total, MAX_DISCARD_ANSWER_BYTES).unwrap();
        for part in 0..parts {
            let data = peer.part(job_id, part).unwrap();
            progress.append(part, &data).unwrap();
            if part % 12 == 0 {
                key(&mut peer, 6000 + part);
                let began = Instant::now();
                assert_eq!(peer.ask(Operation::Heartbeat), Operation::Ack);
                worst.set(worst.get().max(began.elapsed()));
            }
        }
        assert!(matches!(
            DiscardAnswer::decode(DiscardVerb::Record, &items, &progress.finish().unwrap()),
            Ok(DiscardAnswer::Recorded { records }) if records.len() == 40_000
        ));
        assert_eq!(peer.state(write_job), DiscardJobState::Running);
        gate.open();
        assert!(
            worst.get() < Duration::from_millis(1_500),
            "a key waited {worst:?}"
        );
        peer.finish(write_job, DiscardVerb::Restore, &rows);
        peer.close();
    }

    #[test]
    fn a_worker_that_fails_releases_the_gate_and_reports_an_unknown_outcome() {
        if crate::isolated_home::isolated(
            "discard::a_worker_that_fails_releases_the_gate_and_reports_an_unknown_outcome",
        ) {
            return;
        }
        let failing = Arc::new(std::sync::Mutex::new(None::<WorkPoint>));
        let probe = Arc::clone(&failing);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt", "b.txt"]);
                write(workspace, "a.txt", "edited\n");
                write(workspace, "b.txt", "edited\n");
                write(workspace, "u", "x");
                write(workspace, "v", "x");
            },
            move |_, supervisor| {
                supervisor.with_work_probe(move |point| {
                    assert!(*probe.lock().unwrap_or_else(|p| p.into_inner()) != Some(point));
                })
            },
        );
        let root = peer.root.clone();
        let set = |point| *failing.lock().unwrap_or_else(|p| p.into_inner()) = point;
        let unknown = |answer: &DiscardAnswer| {
            matches!(
                answer,
                DiscardAnswer::Refused(DiscardRefusal::Unknown { .. })
            )
        };
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        let files = peer.recorded(&paths(&["u", "v"]));
        set(Some(WorkPoint::BeforeWrite(WriteKind::Restore)));
        assert!(unknown(&peer.run(DiscardVerb::Restore, &rows)));
        assert_eq!(peer.running(), None);
        assert_eq!(read(&root, "a.txt"), "edited\n");
        set(Some(WorkPoint::AfterWrite(WriteKind::Restore)));
        assert!(unknown(&peer.run(DiscardVerb::Restore, &rows)));
        assert_eq!(read(&root, "a.txt"), "a.txt\n", "what was written stays");
        set(Some(WorkPoint::Deleting(1)));
        assert!(unknown(&peer.run(DiscardVerb::Delete, &files)));
        assert!(!root.join("u").exists() && root.join("v").exists());
        set(Some(WorkPoint::Recording));
        assert!(unknown(&peer.run(DiscardVerb::Record, &paths(&["a.txt"]))));
        set(Some(WorkPoint::BeforeWrite(WriteKind::Branch)));
        let (branch, fresh) = peer.branch("one");
        assert!(fresh);
        until("the failed branch write", || peer.running().is_none());
        assert!(matches!(
            peer.ask(Operation::BranchWriteStatus { write_id: branch }),
            Operation::BranchWriteState {
                state: WriteState::Finished { .. },
                ..
            }
        ));
        // Afterwards both kinds of write start again.
        set(None);
        assert!(peer.branch("two").1);
        until("the branch write", || peer.running().is_none());
        let rows = peer.recorded(&lettered(&[("b.txt", 'M')]));
        assert_eq!(peer.write(DiscardVerb::Restore, &rows), [OutcomeWire::Done]);
        peer.close();
    }

    #[test]
    fn a_status_that_cannot_be_read_whole_refuses_every_discard_on_the_server() {
        if crate::isolated_home::isolated(
            "discard::a_status_that_cannot_be_read_whole_refuses_every_discard_on_the_server",
        ) {
            return;
        }
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "edited\n");
                write(workspace, "s.txt", "staged\n");
                run(workspace, &["add", "s.txt"]);
                write(workspace, "u", "x");
            },
            |base, supervisor| {
                supervisor.with_git_runner(wrapped(
                    base,
                    "case \"$*\" in *' status '*) printf 'M  cut'; exit 0 ;; esac",
                ))
            },
        );
        let root = peer.root.clone();
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        let files = peer.recorded(&paths(&["u"]));
        for (verb, items) in [
            (DiscardVerb::Restore, &rows),
            (DiscardVerb::Unstage, &lettered(&[("s.txt", 'A')])),
            (DiscardVerb::Check, &DiscardItems::default()),
        ] {
            assert!(
                matches!(
                    peer.run(verb, items),
                    DiscardAnswer::Refused(DiscardRefusal::Refused { .. })
                ),
                "{verb:?}"
            );
        }
        assert_eq!(
            peer.delete(&files),
            [DeletedWire::Skipped(SkipWire::StateUnread)]
        );
        assert_eq!(read(&root, "a.txt"), "edited\n");
        assert!(root.join("u").exists());
        assert!(status(&root).contains("A  s.txt"));
        peer.close();
    }

    #[test]
    fn a_restore_in_the_place_of_something_else_is_skipped_on_the_server() {
        if crate::isolated_home::isolated(
            "discard::a_restore_in_the_place_of_something_else_is_skipped_on_the_server",
        ) {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            repository(workspace, &["folder", "socket", "parent/f", "ok"]);
            for file in ["folder", "socket", "parent/f"] {
                fs::remove_file(workspace.join(file)).unwrap();
            }
            write(workspace, "folder/inner", "kept");
            fs::remove_dir(workspace.join("parent")).unwrap();
            let outside = workspace.parent().unwrap().join("outside");
            fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, workspace.join("parent")).unwrap();
            write(workspace, "ok", "edited\n");
        });
        let root = peer.root.clone();
        let _socket = std::env::set_current_dir(&root)
            .and_then(|()| UnixListener::bind("socket"))
            .unwrap();
        let rows = peer.recorded(&lettered(&[
            ("folder", 'D'),
            ("socket", 'D'),
            ("parent/f", 'D'),
            ("ok", 'M'),
        ]));
        let results = peer.write(DiscardVerb::Restore, &rows);
        for result in &results[..3] {
            assert!(matches!(result, OutcomeWire::Skipped(_)), "{results:?}");
        }
        assert_eq!(results[3], OutcomeWire::Done);
        assert_eq!(read(&root, "folder/inner"), "kept");
        assert!(!root.parent().unwrap().join("outside/f").exists());
        assert!(root.join("socket").symlink_metadata().is_ok());
        assert_eq!(
            fs::read_link(root.join("parent")).unwrap().file_name(),
            Some(OsStr::from_bytes(b"outside"))
        );
        peer.close();
    }

    #[test]
    fn a_seal_holds_for_one_state_and_one_working_tree() {
        if crate::isolated_home::isolated(
            "discard::a_seal_holds_for_one_state_and_one_working_tree",
        ) {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            for name in ["one", "two"] {
                let place = workspace.join(name);
                repository(&place, &["a.txt", "gone.txt"]);
                write(&place, "a.txt", "edited\n");
                fs::remove_file(place.join("gone.txt")).unwrap();
            }
        });
        let work = peer.root.clone();
        let changed = [OutcomeWire::Skipped(SkipWire::ChangedSinceAsked)];
        let show = |peer: &mut Peer, name: &str| {
            peer.select(&work.join(name));
            peer.toplevel = work.join(name);
        };
        show(&mut peer, "one");
        let root = peer.root.clone();
        // The state of the file as it is now, under the seal of what it was.
        let asked = peer.recorded(&lettered(&[("a.txt", 'M')]));
        write(&root, "a.txt", "written meanwhile\n");
        let now = peer.recorded(&lettered(&[("a.txt", 'M')]));
        let json = |items: &DiscardItems| serde_json::to_value(items).unwrap();
        let mut forged = json(&asked);
        forged[0]["r"]["s"] = json(&now)[0]["r"]["s"].clone();
        let forged: DiscardItems = serde_json::from_value(forged).unwrap();
        assert_eq!(peer.write(DiscardVerb::Restore, &forged), changed);
        assert_eq!(read(&root, "a.txt"), "written meanwhile\n");
        // A file that is absent under the same name in another working tree.
        let absent = peer.recorded(&lettered(&[("gone.txt", 'D')]));
        show(&mut peer, "two");
        assert_eq!(peer.write(DiscardVerb::Restore, &absent), changed);
        assert!(!work.join("two/gone.txt").exists());
        show(&mut peer, "one");
        assert_eq!(
            peer.write(DiscardVerb::Restore, &absent),
            [OutcomeWire::Done]
        );
        peer.close();
    }

    #[test]
    fn a_root_that_was_replaced_by_a_link_is_refused() {
        if crate::isolated_home::isolated("discard::a_root_that_was_replaced_by_a_link_is_refused")
        {
            return;
        }
        let mut peer = Peer::plain(|workspace| {
            repository(workspace, &["sub/a.txt", "other/a.txt"]);
            write(workspace, "other/a.txt", "edited\n");
            write(workspace, "sub/a.txt", "edited\n");
        });
        let top = peer.root.clone();
        let rows = peer.recorded(&lettered(&[("other/a.txt", 'M')]));
        peer.select(&top.join("sub"));
        // The root now leads to another folder of the same working tree.
        fs::rename(top.join("sub"), top.join("moved")).unwrap();
        std::os::unix::fs::symlink(top.join("other"), top.join("sub")).unwrap();
        for (verb, items) in [
            (DiscardVerb::Check, DiscardItems::default()),
            (DiscardVerb::Record, paths(&["other/a.txt"])),
            (DiscardVerb::Record, paths(&["sub/a.txt"])),
            (DiscardVerb::Restore, rows),
        ] {
            assert!(invalid(&peer.run(verb, &items)), "{verb:?}");
        }
        assert_eq!(read(&top, "other/a.txt"), "edited\n");
        peer.close();
    }

    #[test]
    fn what_idles_is_dropped_by_itself_and_what_runs_or_was_written_is_not() {
        if crate::isolated_home::isolated(
            "discard::what_idles_is_dropped_by_itself_and_what_runs_or_was_written_is_not",
        ) {
            return;
        }
        let idle = Duration::from_millis(1_500);
        let past = idle * 2;
        let slow_recording = Arc::new(AtomicBool::new(false));
        let slow = Arc::clone(&slow_recording);
        let held = Arc::new(std::sync::Mutex::new(Arc::default()));
        let kept = Arc::clone(&held);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "edited\n");
                for n in 0..400 {
                    write(workspace, &format!("f{n}"), "x");
                }
            },
            move |_, supervisor| {
                *kept.lock().unwrap() = supervisor.discard_bytes_held();
                supervisor
                    .with_waits(DETACHED_LEASE, idle)
                    .with_work_probe(move |point| {
                        while point == WorkPoint::Recording && slow.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(5));
                        }
                    })
            },
        );
        let held: Arc<std::sync::atomic::AtomicU64> = held.lock().unwrap().clone();
        let names: Vec<String> = (0..400).map(|n| format!("f{n}")).collect();
        let items = paths(&names);
        // A running job is kept without a word from the client.
        slow_recording.store(true, Ordering::SeqCst);
        let running = peer.start_job(DiscardVerb::Record, &items);
        thread::sleep(past);
        assert_eq!(peer.state(running), DiscardJobState::Running);
        slow_recording.store(false, Ordering::SeqCst);
        peer.finish(running, DiscardVerb::Record, &items);
        // A write's answer waits for its client.
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        let job = peer.start_job(DiscardVerb::Restore, &rows);
        peer.wait(job);
        thread::sleep(past);
        assert!(matches!(
            peer.finish(job, DiscardVerb::Restore, &rows),
            DiscardAnswer::Written { results, .. } if results[0].result == OutcomeWire::Done
        ));
        // A half read answer does not keep the others from being read, even
        // while the client still asks about it.
        let one = peer.start_job(DiscardVerb::Record, &items);
        let two = peer.start_job(DiscardVerb::Record, &items);
        peer.wait(one);
        peer.wait(two);
        assert!(peer.part(one, 0).is_ok());
        assert_eq!(peer.part(two, 0), Err(ErrorCode::Limit));
        let limit = Instant::now() + past;
        while Instant::now() < limit {
            peer.state(one);
            peer.state(two);
            thread::sleep(Duration::from_millis(50));
        }
        peer.finish(two, DiscardVerb::Record, &items);
        assert_eq!(peer.part(one, 1), Err(ErrorCode::InvalidRequest));
        // An abandoned transfer gives back what it held, unasked.
        assert_eq!(held.load(Ordering::SeqCst), 0);
        let bytes = items.encode(DiscardVerb::Record).unwrap();
        let begin = peer.begin(1, DiscardVerb::Record, &items, &bytes);
        assert_eq!(peer.ask(begin), Operation::Ack);
        assert_eq!(held.load(Ordering::SeqCst), bytes.len() as u64);
        until("the transfer's end", || held.load(Ordering::SeqCst) == 0);
        peer.close();
    }

    #[test]
    fn the_bytes_of_a_running_job_count_until_it_ends() {
        if crate::isolated_home::isolated("discard::the_bytes_of_a_running_job_count_until_it_ends")
        {
            return;
        }
        let hold = Arc::new(AtomicBool::new(true));
        let held = Arc::clone(&hold);
        let mut peer = Peer::start(
            |workspace| repository(workspace, &["a.txt"]),
            move |_, supervisor| {
                supervisor.with_work_probe(move |point| {
                    while point == WorkPoint::Recording && held.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(5));
                    }
                })
            },
        );
        let items = DiscardItems(
            (0..9_000)
                .map(|n| DiscardItem::path(git_path(format!("{n:04000}"))))
                .collect(),
        );
        let bytes = items.encode(DiscardVerb::Record).unwrap();
        assert!(bytes.len() as u64 > MAX_DISCARD_BYTES / 2);
        let pieces: Vec<&[u8]> = bytes.chunks(MAX_CHUNK_BYTES).collect();
        let begin = |peer: &Peer, transfer_id, total: u64, parts| Operation::DiscardBegin {
            transfer_id,
            verb: DiscardVerb::Record,
            root: wire(&peer.root),
            toplevel: wire(&peer.root),
            paths: 9_000,
            parts,
            total,
        };
        let first = begin(&peer, 1, bytes.len() as u64, pieces.len() as u32);
        assert_eq!(peer.ask(first), Operation::Ack);
        for (part, piece) in pieces.iter().enumerate() {
            let chunk = Operation::DiscardChunk {
                transfer_id: 1,
                part: part as u32,
                data: Chunk::new(piece.to_vec()).unwrap(),
            };
            assert_eq!(peer.ask(chunk), Operation::Ack);
        }
        let Operation::DiscardStarted { job_id, .. } =
            peer.ask(Operation::DiscardStart { transfer_id: 1 })
        else {
            panic!("not started")
        };
        let second = begin(&peer, 2, bytes.len() as u64, pieces.len() as u32);
        assert_eq!(error_of(&peer.ask(second.clone())), Some(ErrorCode::Limit));
        // Also after its client dropped it: its thread still holds them.
        assert_eq!(
            peer.ask(Operation::DiscardCancel { job_id }),
            Operation::Ack
        );
        assert_eq!(error_of(&peer.ask(second.clone())), Some(ErrorCode::Limit));
        hold.store(false, Ordering::SeqCst);
        until("the bytes", || peer.ask(second.clone()) == Operation::Ack);
        peer.close();
    }

    #[test]
    fn the_supervisor_ends_only_after_its_worker() {
        if crate::isolated_home::isolated("discard::the_supervisor_ends_only_after_its_worker") {
            return;
        }
        let reached = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (seen, gate) = (Arc::clone(&reached), Arc::clone(&release));
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "edited\n");
            },
            move |_, supervisor| {
                supervisor
                    .with_waits(Duration::from_secs(6), DISCARD_IDLE)
                    .with_work_probe(move |point| {
                        if point == WorkPoint::AfterWrite(WriteKind::Restore) {
                            seen.store(true, Ordering::SeqCst);
                            while !gate.load(Ordering::SeqCst) {
                                thread::sleep(Duration::from_millis(5));
                            }
                        }
                    })
            },
        );
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        peer.start_job(DiscardVerb::Restore, &rows);
        until("the end of the write", || reached.load(Ordering::SeqCst));
        let shell = peer.shell_pid();
        peer.drop_connection();
        // The lease has ended once the child is gone; the worker has not.
        until("the lease end", || !super::process_alive(shell));
        thread::sleep(Duration::from_millis(1_000));
        assert!(peer.session.is_running(), "ended under its worker");
        assert!(peer.session.runtime.exists());
        release.store(true, Ordering::SeqCst);
        until("the end", || !peer.session.is_running());
        assert!(!peer.session.runtime.exists());
    }

    #[test]
    fn a_close_stops_a_slow_lookup_and_git_with_it() {
        if crate::isolated_home::isolated("discard::a_close_stops_a_slow_lookup_and_git_with_it") {
            return;
        }
        // So many that the whole index is read instead of asking for each.
        let many: Vec<String> = (0..5000).map(|at| format!("absent/{at}")).collect();
        // The read of the working tree, and the lookup in the index.
        for (pattern, verb, items, lease) in [
            (
                "*--show-toplevel*",
                DiscardVerb::Check,
                DiscardItems::default(),
                false,
            ),
            (
                "*--show-toplevel*",
                DiscardVerb::Record,
                paths(&["a.txt"]),
                true,
            ),
            (
                "*ls-files*absent/*",
                DiscardVerb::Submodules,
                paths(&["absent/0"]),
                false,
            ),
            // Only the read of the whole index ends without a path.
            ("*ls-files*--", DiscardVerb::Submodules, paths(&many), false),
            (
                "*ls-files*",
                DiscardVerb::Check,
                DiscardItems::default(),
                true,
            ),
        ] {
            let mut peer = Peer::start(
                |workspace| repository(workspace, &["a.txt"]),
                |base, supervisor| {
                    let git = wrapped(
                        base,
                        &format!(
                            "case \"$*\" in {pattern}) echo $$ > '{}'; sleep 30 ;; esac",
                            base.join("pid").display()
                        ),
                    );
                    let term = if lease {
                        Duration::from_secs(3)
                    } else {
                        DETACHED_LEASE
                    };
                    supervisor
                        .with_git_runner(git)
                        .with_waits(term, DISCARD_IDLE)
                },
            );
            peer.start_job(verb, &items);
            let file = peer.base().join("pid");
            let pid = || {
                fs::read_to_string(&file)
                    .ok()
                    .and_then(|text| text.trim().parse::<u32>().ok())
            };
            until("git's start", || pid().is_some());
            let began = Instant::now();
            if lease {
                peer.session.ended();
            } else {
                peer.close();
            }
            let allowed = if lease { 5 } else { 2 };
            assert!(
                began.elapsed() < Duration::from_secs(allowed),
                "{pattern} {verb:?}: {:?}",
                began.elapsed()
            );
            assert!(!super::process_alive(pid().unwrap()), "{pattern} {verb:?}");
        }
    }

    #[test]
    fn a_close_stops_a_deletion_and_not_a_restore_that_reads_its_working_tree() {
        if crate::isolated_home::isolated(
            "discard::a_close_stops_a_deletion_and_not_a_restore_that_reads_its_working_tree",
        ) {
            return;
        }
        for verb in [DiscardVerb::Delete, DiscardVerb::Restore] {
            let mut peer = Peer::start(
                |workspace| {
                    repository(workspace, &["a.txt"]);
                    write(workspace, "a.txt", "edited\n");
                    write(workspace, "u", "x");
                },
                |base, supervisor| {
                    supervisor.with_git_runner(wrapped(
                        base,
                        &format!(
                            "case \"$*\" in *--show-toplevel*) [ -e '{0}/slow' ] && {{ touch '{0}/started'; sleep 3; }} ;; esac",
                            base.display()
                        ),
                    ))
                },
            );
            let root = peer.root.clone();
            let items = if verb == DiscardVerb::Delete {
                peer.recorded(&paths(&["u"]))
            } else {
                peer.recorded(&lettered(&[("a.txt", 'M')]))
            };
            fs::write(peer.base().join("slow"), "").unwrap();
            peer.start_job(verb, &items);
            let started = peer.base().join("started");
            until("git's start", || started.exists());
            let began = Instant::now();
            peer.close();
            if verb == DiscardVerb::Delete {
                assert!(began.elapsed() < Duration::from_secs(2));
                assert!(root.join("u").exists());
            } else {
                assert_eq!(read(&root, "a.txt"), "a.txt\n");
            }
        }
    }

    #[test]
    fn a_listener_that_fails_ends_the_tab_like_any_other_end() {
        if crate::isolated_home::isolated(
            "discard::a_listener_that_fails_ends_the_tab_like_any_other_end",
        ) {
            return;
        }
        let fails = Arc::new(std::sync::Mutex::new(None));
        let failing = Arc::clone(&fails);
        let mut peer = Peer::start(
            |workspace| {
                repository(workspace, &["a.txt"]);
                write(workspace, "a.txt", "edited\n");
            },
            move |base, supervisor| {
                supervisor
                    .with_git_runner(wrapped(
                        base,
                        &format!(
                            "case \"$*\" in {RESTORE}) echo $$ > '{}'; sleep 30 ;; esac",
                            base.join("pid").display()
                        ),
                    ))
                    .with_accept_failure(failing)
            },
        );
        let rows = peer.recorded(&lettered(&[("a.txt", 'M')]));
        peer.start_job(DiscardVerb::Restore, &rows);
        let file = peer.base().join("pid");
        until("git's start", || file.exists());
        let shell = peer.shell_pid();
        let runtime = peer.session.runtime.clone();
        // What a client that gave up, or a signal, leaves behind ends nothing.
        use std::io::ErrorKind;
        for kind in [ErrorKind::Interrupted, ErrorKind::ConnectionAborted] {
            *fails.lock().unwrap() = Some(kind);
            peer.session.knock();
            thread::sleep(Duration::from_millis(100));
            assert!(peer.session.is_running(), "{kind:?} ended the tab");
        }
        *fails.lock().unwrap() = Some(ErrorKind::Other);
        peer.session.knock();
        assert_eq!(peer.session.result(), Some(Err(ErrorCode::Io)));
        let pid = fs::read_to_string(&file).unwrap().trim().parse().unwrap();
        assert!(!super::process_alive(pid), "git outlived the supervisor");
        until("the child's end", || !super::process_alive(shell));
        assert!(!runtime.exists());
        assert_eq!(read(&peer.root, "a.txt"), "edited\n");
    }

    impl Peer {
        /// The process of the tab's shell.
        fn shell_pid(&mut self) -> u32 {
            let identity = self.identity();
            let data = Chunk::new(b"echo pid=$$=\n".to_vec()).unwrap();
            self.send_as(identity, Operation::TerminalInput { data });
            let mut seen = Vec::new();
            live::frames_until(&mut self.stream, |operation| {
                if let Operation::TerminalOutput { data, .. } = operation {
                    seen.extend_from_slice(data.as_bytes());
                }
                String::from_utf8_lossy(&seen)
                    .split("pid=")
                    .filter_map(|rest| rest.split_once('=').and_then(|(n, _)| n.parse().ok()))
                    .next()
            })
        }
    }
}

/// What a rendered document reads on the server: its local images and the
/// targets of its relative links.
#[cfg(unix)]
mod rendered_documents {
    use super::*;
    use made_remote::supervisor::write_envelope;
    use std::{
        fs,
        net::TcpStream,
        path::{Path, PathBuf},
    };

    /// A document beside `path`, and the name of `path` there.
    fn beside(path: &Path) -> (PathBuf, Vec<u8>) {
        let folder = path.parent().unwrap_or(path);
        let name = path.file_name().unwrap_or("..".as_ref());
        (folder.join("a.md"), name.as_encoded_bytes().to_vec())
    }

    fn read_of(document: &Path, target: &[u8]) -> Operation {
        Operation::DocumentImageRead {
            document: wire(document),
            target: LinkBytes::new(target).unwrap(),
            owner: None,
            grant: None,
        }
    }

    /// A tab whose root can change.
    struct Tab {
        session: live::Session,
        stream: TcpStream,
        identity: Identity,
        root: PathBuf,
        next: u64,
    }

    fn wire(path: &Path) -> RemotePath {
        RemotePath::new(path.as_os_str().as_encoded_bytes().to_vec()).unwrap()
    }

    impl Tab {
        /// `work` is the root, `outside` a folder beside it.
        fn start(prepare: impl FnOnce(&Path)) -> Self {
            let (session, stream) = live::Session::start_custom(
                &["--noprofile", "--norc"],
                false,
                |_| {},
                &[],
                prepare,
                None,
            );
            Self {
                identity: session.identity(),
                root: session.workspace.clone(),
                session,
                stream,
                next: 1,
            }
        }

        fn ask(&mut self, operation: Operation) -> Vec<Operation> {
            let identity = self.identity.clone();
            self.ask_as(identity, operation)
        }

        fn ask_as(&mut self, identity: Identity, operation: Operation) -> Vec<Operation> {
            self.next += 1;
            write_envelope(
                &mut self.stream,
                &WireEnvelope::new(identity, self.next, operation),
            )
            .unwrap();
            live::reply_to(&mut self.stream, self.next)
        }

        fn owner(&self) -> OwningRoot {
            OwningRoot {
                generation: self.identity.generation,
                path: wire(&self.root),
            }
        }

        fn select(&mut self, root: &Path) {
            let answer = self.ask(Operation::RootSelect { path: wire(root) });
            let [Operation::RootResult { generation, .. }] = answer.as_slice() else {
                panic!("the root was not selected")
            };
            self.identity.generation = *generation;
            self.root = root.to_path_buf();
        }

        /// The image at `path`, as a document of its folder names it.
        fn image(&mut self, path: &Path, owner: Option<OwningRoot>) -> Vec<Operation> {
            let (document, name) = beside(path);
            let mut read = read_of(&document, &name);
            if let Operation::DocumentImageRead { owner: named, .. } = &mut read {
                *named = owner;
            }
            self.ask(read)
        }

        /// The bytes of an image that is read.
        fn bytes(&mut self, path: &Path, owner: Option<OwningRoot>) -> Vec<u8> {
            let mut bytes = Vec::new();
            for frame in self.image(path, owner) {
                let Operation::DocumentImageResult {
                    state: MediaState::Loaded,
                    document,
                    target,
                    size,
                    offset,
                    data,
                    done,
                } = frame
                else {
                    panic!("not read")
                };
                let (at, name) = beside(path);
                assert_eq!(
                    (&document, target.as_bytes()),
                    (&wire(&at), name.as_slice())
                );
                assert_eq!(offset, bytes.len() as u64);
                bytes.extend_from_slice(data.as_bytes());
                assert_eq!(done, bytes.len() as u64 == size);
            }
            bytes
        }

        /// Why an image is not read, with none of its bytes.
        fn state(&mut self, path: &Path, owner: Option<OwningRoot>) -> MediaState {
            let answer = self.image(path, owner);
            let [Operation::DocumentImageResult { state, data, .. }] = answer.as_slice() else {
                panic!("not one answer")
            };
            assert!(data.as_bytes().is_empty());
            *state
        }

        fn refused(&mut self, path: &Path, owner: Option<OwningRoot>) {
            assert_eq!(
                self.image(path, owner),
                [Operation::Error {
                    code: ErrorCode::Unauthorized
                }],
                "{}",
                path.display()
            );
        }

        fn close(self) {
            self.session.close(self.stream);
        }
    }

    fn outside(root: &Path) -> PathBuf {
        root.parent().unwrap().join("outside")
    }

    #[test]
    fn a_document_image_is_read_by_content_and_never_outside_the_root() {
        if isolated(
            "rendered_documents::a_document_image_is_read_by_content_and_never_outside_the_root",
        ) {
            return;
        }
        let mut tab = Tab::start(|root| {
            fs::create_dir(outside(root)).unwrap();
            fs::write(outside(root).join("secret.png"), "secret").unwrap();
            fs::create_dir(root.join("docs")).unwrap();
            fs::write(root.join("docs/logo.png"), "png").unwrap();
            fs::write(root.join("badge"), "<svg/>").unwrap();
            fs::write(root.join("logo.php"), "gif").unwrap();
            fs::write(root.join("empty"), "").unwrap();
            let link = std::os::unix::fs::symlink::<PathBuf, PathBuf>;
            link(root.join("badge"), root.join("inside-link")).unwrap();
            link(outside(root).join("secret.png"), root.join("escape.png")).unwrap();
            link(outside(root), root.join("escape")).unwrap();
            let pipe = Command::new("/usr/bin/mkfifo")
                .arg(root.join("pipe.png"))
                .status()
                .unwrap();
            assert!(pipe.success());
            let cap = fs::File::create(root.join("cap")).unwrap();
            cap.set_len(MAX_MEDIA_BYTES).unwrap();
            let over = fs::File::create(root.join("over.png")).unwrap();
            over.set_len(MAX_MEDIA_BYTES + 1).unwrap();
            let huge = fs::File::create(root.join("huge.png")).unwrap();
            huge.set_len(5 * MAX_MEDIA_BYTES).unwrap();
        });
        let root = tab.root.clone();
        for (name, content) in [
            ("docs/logo.png", "png"),
            ("badge", "<svg/>"),
            ("logo.php", "gif"),
            ("inside-link", "<svg/>"),
            ("empty", ""),
        ] {
            assert_eq!(
                tab.bytes(&root.join(name), None),
                content.as_bytes(),
                "{name}"
            );
        }
        assert_eq!(
            tab.bytes(&root.join("cap"), None).len() as u64,
            MAX_MEDIA_BYTES
        );
        for (name, state) in [
            ("over.png", MediaState::TooLarge),
            ("missing.png", MediaState::Missing),
            ("badge/below.png", MediaState::Missing),
            ("docs", MediaState::NotRegular),
            ("pipe.png", MediaState::NotRegular),
        ] {
            assert_eq!(tab.state(&root.join(name), None), state, "{name}");
        }
        // It is told for its size alone, without reading up to the bound.
        let huge = tab.image(&root.join("huge.png"), None);
        assert!(matches!(
            huge.as_slice(),
            [Operation::DocumentImageResult {
                state: MediaState::TooLarge,
                size,
                ..
            }] if *size == 5 * MAX_MEDIA_BYTES
        ));
        // Outside, by its path, by a symlink, by a symlink in the way, and by
        // a path the client's own checks would never send.
        tab.refused(&outside(&root).join("secret.png"), None);
        tab.refused(&root.join("escape.png"), None);
        tab.refused(&root.join("escape/secret.png"), None);
        tab.refused(Path::new("/etc/hosts"), None);
        // And by what it is called in a document, joined as a link is.
        for (target, refused) in [
            (&b"../../outside/secret.png"[..], true),
            (b"/../outside/secret.png", true),
            (b"../escape.png", true),
            (b"../badge", false),
            (b"/badge", false),
            (b"../docs/../badge", false),
        ] {
            let answer = tab.ask(read_of(&root.join("docs/a.md"), target));
            let code = ErrorCode::Unauthorized;
            assert_eq!(answer == [Operation::Error { code }], refused);
        }
        let nothing = tab.ask(read_of(&root.join("docs/a.md"), b"."));
        assert!(matches!(
            nothing.as_slice(),
            [Operation::DocumentImageResult {
                state: MediaState::NotRegular,
                ..
            }]
        ));
        tab.close();
    }

    #[test]
    fn a_retained_document_reads_its_images_only_inside_its_pinned_root() {
        if isolated(
            "rendered_documents::a_retained_document_reads_its_images_only_inside_its_pinned_root",
        ) {
            return;
        }
        let mut tab = Tab::start(|root| {
            fs::create_dir(outside(root)).unwrap();
            fs::write(outside(root).join("new.png"), "new").unwrap();
            fs::create_dir(root.parent().unwrap().join("third")).unwrap();
            fs::write(root.parent().unwrap().join("third/x.png"), "third").unwrap();
            fs::write(root.join("old.png"), "old").unwrap();
            std::os::unix::fs::symlink(outside(root), root.join("escape")).unwrap();
        });
        let old = tab.root.clone();
        let new = outside(&old);
        let third = old.parent().unwrap().join("third");
        let owner = tab.owner();
        let stale = tab.identity.clone();
        assert_eq!(tab.bytes(&old.join("old.png"), Some(owner.clone())), b"old");
        // The current root is named as it is, or not at all.
        for forged in [
            OwningRoot {
                generation: owner.generation + 1,
                ..owner.clone()
            },
            OwningRoot {
                path: wire(&new),
                ..owner.clone()
            },
        ] {
            tab.refused(&old.join("old.png"), Some(forged));
        }
        tab.select(&new);
        // Left, and not pinned: no longer read.
        tab.refused(&old.join("old.png"), Some(owner.clone()));
        tab.refused(&old.join("old.png"), None);
        assert_eq!(
            tab.ask(Operation::RetainRoot {
                owner: owner.clone()
            }),
            [Operation::Ack]
        );
        tab.select(&third);
        assert_eq!(tab.bytes(&old.join("old.png"), Some(owner.clone())), b"old");
        assert_eq!(tab.bytes(&third.join("x.png"), None), b"third");
        // Only inside it, and only by its own name.
        tab.refused(&old.join("escape/new.png"), Some(owner.clone()));
        tab.refused(&third.join("x.png"), Some(owner.clone()));
        tab.refused(&new.join("new.png"), Some(owner.clone()));
        for other in [
            OwningRoot {
                generation: 2,
                path: wire(&new),
            },
            OwningRoot {
                generation: 2,
                ..owner.clone()
            },
            OwningRoot {
                generation: 1,
                path: wire(old.parent().unwrap()),
            },
        ] {
            tab.refused(&new.join("new.png"), Some(other.clone()));
            tab.refused(&old.join("old.png"), Some(other));
        }
        // A request of the generation that is gone reads nothing.
        let answer = tab.ask_as(
            stale,
            Operation::DocumentImageRead {
                document: wire(&old.join("a.md")),
                target: LinkBytes::new("old.png").unwrap(),
                owner: Some(owner.clone()),
                grant: None,
            },
        );
        assert_eq!(
            answer,
            [Operation::Error {
                code: ErrorCode::Stale
            }]
        );
        assert_eq!(tab.ask(Operation::ReleaseRoot), [Operation::Ack]);
        tab.refused(&old.join("old.png"), Some(owner));
        tab.close();
    }

    /// A refusal as stale says which generation the tab is at: a root can be
    /// selected under it, and it is all that says so. What is asked of the old
    /// root stays refused, and another connection learns nothing.
    #[test]
    fn a_stale_refusal_names_the_generation_and_lets_nothing_of_the_old_root_in() {
        if isolated(
            "rendered_documents::a_stale_refusal_names_the_generation_and_lets_nothing_of_the_old_root_in",
        ) {
            return;
        }
        let mut tab = Tab::start(|root| fs::write(root.join("a.png"), "a").unwrap());
        let old = tab.root.clone();
        let next = old.parent().unwrap().join("outside");
        fs::create_dir_all(&next).unwrap();
        let stale = tab.identity.clone();
        tab.select(&next);
        let refusal = |tab: &mut Tab, identity: &Identity, operation: Operation| {
            tab.next += 1;
            write_envelope(
                &mut tab.stream,
                &WireEnvelope::new(identity.clone(), tab.next, operation),
            )
            .unwrap();
            loop {
                let frame = crate::frames::read_envelope(&mut tab.stream).unwrap();
                if frame.request_id == tab.next {
                    assert_eq!(
                        frame.operation,
                        Operation::Error {
                            code: ErrorCode::Stale
                        }
                    );
                    assert!(frame.identity.tab.authenticates(&identity.tab));
                    assert_eq!(frame.identity.epoch, identity.epoch);
                    return frame.identity.generation;
                }
            }
        };
        for operation in [
            Operation::RootValidate { path: wire(&old) },
            Operation::RootSelect { path: wire(&old) },
            Operation::List { path: wire(&old) },
            read_of(&old.join("a.md"), b"a.png"),
            Operation::FileCreate {
                folder: wire(&old),
                name: "new.txt".to_owned(),
                directory: false,
            },
            Operation::SaveBegin {
                save_id: 1,
                path: wire(&old.join("a.png")),
                expected: FileVersionWire {
                    size: 1,
                    modified: None,
                    hash: 1,
                },
                overwrite: true,
                owner: None,
                total: 1,
            },
        ] {
            assert_eq!(refusal(&mut tab, &stale, operation), 2);
        }
        assert!(!old.join("new.txt").exists());
        // Nobody else is told: not another epoch or tab of this connection.
        for at in 0..2 {
            let mut other = stale.clone();
            match at {
                0 => other.epoch += 1,
                _ => other.tab = TabCapability::random().unwrap(),
            }
            let named = refusal(
                &mut tab,
                &other,
                Operation::RootValidate { path: wire(&old) },
            );
            assert_eq!(named, stale.generation);
        }
        // The client that missed the answer goes on from the one it was told.
        tab.identity.generation = 2;
        tab.select(&old);
        assert_eq!(tab.identity.generation, 3);
        assert_eq!(tab.bytes(&old.join("a.png"), None), b"a");
        tab.close();
    }

    #[test]
    fn a_document_image_of_another_tab_generation_or_epoch_is_refused() {
        if isolated(
            "rendered_documents::a_document_image_of_another_tab_generation_or_epoch_is_refused",
        ) {
            return;
        }
        let mut tab = Tab::start(|root| fs::write(root.join("a.png"), "a").unwrap());
        let root = tab.root.clone();
        let mut others = vec![tab.identity.clone(); 4];
        others[0].generation += 1;
        others[1].epoch += 1;
        others[2].tab = TabCapability::random().unwrap();
        others[3].authority = AuthorityId::random().unwrap();
        for other in others {
            let answer = tab.ask_as(other, read_of(&root.join("a.md"), b"a.png"));
            assert_eq!(
                answer,
                [Operation::Error {
                    code: ErrorCode::Stale
                }]
            );
        }
        assert_eq!(tab.bytes(&root.join("a.png"), None), b"a");
        let answer = tab.ask(Operation::Capabilities);
        let [Operation::CapabilitiesResult { capabilities }] = answer.as_slice() else {
            panic!("capabilities")
        };
        assert!(capabilities.document_image);
        tab.close();
    }

    fn link(document: &Path, target: &[u8], owner: Option<OwningRoot>) -> Operation {
        Operation::LinkResolve {
            document: wire(document),
            target: LinkBytes::new(target).unwrap(),
            owner,
            grant: None,
        }
    }

    impl Tab {
        fn resolved(
            &mut self,
            document: &Path,
            target: &[u8],
            owner: Option<OwningRoot>,
        ) -> LinkAnswer {
            let answer = self.ask(link(document, target, owner));
            let [Operation::LinkResolved {
                document: named,
                target: repeated,
                answer,
            }] = answer.as_slice()
            else {
                panic!("not resolved")
            };
            assert_eq!(named, &wire(document));
            assert_eq!(repeated.as_bytes(), target);
            answer.clone()
        }

        fn no_link(&mut self, document: &Path, owner: Option<OwningRoot>, code: ErrorCode) {
            let asked = link(document, b"a.md", owner);
            assert_eq!(self.ask(asked), [Operation::Error { code }]);
        }
    }

    #[test]
    fn links_are_resolved_for_the_tab_s_root_or_the_pinned_one_of_its_own_generation() {
        if isolated(
            "rendered_documents::links_are_resolved_for_the_tab_s_root_or_the_pinned_one_of_its_own_generation",
        ) {
            return;
        }
        let mut tab = Tab::start(|root| {
            fs::create_dir(outside(root)).unwrap();
            fs::write(outside(root).join("a.md"), "new").unwrap();
            fs::create_dir(root.join("docs")).unwrap();
            fs::write(root.join("docs/a.md"), "a").unwrap();
            fs::write(root.join("a.md"), "a").unwrap();
            std::os::unix::fs::symlink(outside(root), root.join("escape")).unwrap();
        });
        let old = tab.root.clone();
        let new = outside(&old);
        let document = old.join("docs/a.md");
        let owner = tab.owner();
        let answer = tab.ask(Operation::Capabilities);
        let [Operation::CapabilitiesResult { capabilities }] = answer.as_slice() else {
            panic!("capabilities")
        };
        assert!(capabilities.link_resolve);
        let file = |path: &Path| LinkAnswer::File { path: wire(path) };
        assert_eq!(
            tab.resolved(&document, b"../a.md", None),
            file(&old.join("a.md"))
        );
        assert_eq!(
            tab.resolved(&document, b"/docs", None),
            LinkAnswer::Folder {
                path: wire(&old.join("docs"))
            }
        );
        assert_eq!(
            tab.resolved(&document, b"../../outside/a.md", None),
            LinkAnswer::OutsideRoot
        );
        assert_eq!(
            tab.resolved(&document, b"../escape/a.md", None),
            LinkAnswer::OutsideRoot
        );
        assert_eq!(tab.resolved(&document, b"b.md", None), LinkAnswer::Missing);
        // Another tab, generation or epoch.
        let mut others = vec![tab.identity.clone(); 4];
        others[0].generation += 1;
        others[1].epoch += 1;
        others[2].tab = TabCapability::random().unwrap();
        others[3].authority = AuthorityId::random().unwrap();
        for other in others {
            assert_eq!(
                tab.ask_as(other, link(&document, b"a.md", None)),
                [Operation::Error {
                    code: ErrorCode::Stale
                }]
            );
        }
        // A document outside the root, also as one of a root that is not held.
        tab.no_link(&new.join("a.md"), None, ErrorCode::Unauthorized);
        tab.no_link(
            &new.join("a.md"),
            Some(OwningRoot {
                generation: 1,
                path: wire(&new),
            }),
            ErrorCode::Unauthorized,
        );
        let stale = tab.identity.clone();
        tab.select(&new);
        tab.no_link(&document, None, ErrorCode::Unauthorized);
        tab.no_link(&document, Some(owner.clone()), ErrorCode::Unauthorized);
        assert_eq!(
            tab.ask(Operation::RetainRoot {
                owner: owner.clone()
            }),
            [Operation::Ack]
        );
        assert_eq!(
            tab.resolved(&document, b"../a.md", Some(owner.clone())),
            file(&old.join("a.md"))
        );
        assert_eq!(
            tab.resolved(&document, b"../../outside/a.md", Some(owner.clone())),
            LinkAnswer::OutsideRoot,
            "the current root is not the document's"
        );
        assert_eq!(
            tab.ask_as(stale, link(&document, b"a.md", Some(owner.clone()))),
            [Operation::Error {
                code: ErrorCode::Stale
            }]
        );
        assert_eq!(tab.ask(Operation::ReleaseRoot), [Operation::Ack]);
        tab.no_link(&document, Some(owner), ErrorCode::Unauthorized);
        tab.close();
    }

    /// Image frames the two in the lane, the one being written and what the
    /// sockets between hold come to.
    const FEW_FRAMES: usize = 12;

    /// What a client that reads late gets, in order, until every request of
    /// `last` is answered: the image frames before each answer.
    fn image_frames_before(tab: &mut Tab, marker: &str, last: &[u64]) -> Vec<(String, usize)> {
        let mut images = 0;
        let mut seen = Vec::new();
        let mut waiting: Vec<u64> = last.to_vec();
        let mut echo = String::new();
        let limit = Instant::now() + Duration::from_secs(60);
        while !waiting.is_empty() || !echo.contains(marker) {
            assert!(Instant::now() < limit, "{seen:?} {waiting:?}");
            let Ok(frame) = crate::frames::read_envelope(&mut tab.stream) else {
                continue;
            };
            match &frame.operation {
                Operation::DocumentImageResult { .. } | Operation::MediaResult { .. } => {
                    images += 1;
                }
                Operation::TerminalOutput { data, .. } => {
                    let before = echo.contains(marker);
                    echo.push_str(&String::from_utf8_lossy(data.as_bytes()));
                    if !before && echo.contains(marker) {
                        seen.push(("echo".to_owned(), images));
                    }
                }
                _ => {}
            }
            let done = match &frame.operation {
                Operation::DocumentImageResult { done, .. }
                | Operation::MediaResult { done, .. }
                | Operation::DocumentResult { done, .. }
                | Operation::Listed { done, .. } => *done,
                _ => true,
            };
            if done {
                waiting.retain(|id| {
                    let answered = *id == frame.request_id;
                    if answered {
                        seen.push((format!("{id}"), images));
                    }
                    !answered
                });
            }
        }
        seen
    }

    /// An image on its way holds back neither what is typed nor what else is
    /// read, however large it is and however late the client reads.
    #[test]
    fn an_image_on_its_way_delays_neither_the_terminal_nor_other_reads() {
        if isolated(
            "rendered_documents::an_image_on_its_way_delays_neither_the_terminal_nor_other_reads",
        ) {
            return;
        }
        let mut tab = Tab::start(|root| {
            for mib in [1_usize, 5, 16] {
                fs::write(root.join(format!("{mib}.png")), vec![7; mib << 20]).unwrap();
            }
            fs::write(root.join("a.md"), "x".repeat(300_000)).unwrap();
        });
        let root = tab.root.clone();
        for mib in [1, 5, 16] {
            for media in [false, true] {
                let path = wire(&root.join(format!("{mib}.png")));
                let marker = format!("echo-{mib}-{media}");
                let image = if media {
                    Operation::MediaRead { path, grant: None }
                } else {
                    read_of(&root.join("a.md"), format!("{mib}.png").as_bytes())
                };
                let first = tab.next + 1;
                tab.next += 4;
                for (id, operation) in [
                    (first, image),
                    (
                        first + 1,
                        Operation::TerminalInput {
                            data: Chunk::new(format!("echo {marker}\r").into_bytes()).unwrap(),
                        },
                    ),
                    (first + 2, Operation::List { path: wire(&root) }),
                    (
                        first + 3,
                        Operation::DocumentOpen {
                            path: wire(&root.join("a.md")),
                            grant: None,
                        },
                    ),
                ] {
                    let identity = tab.identity.clone();
                    write_envelope(&mut tab.stream, &WireEnvelope::new(identity, id, operation))
                        .unwrap();
                }
                // Late: everything the server has to say is ready.
                thread::sleep(Duration::from_millis(1_500));
                let seen = image_frames_before(&mut tab, &marker, &[first, first + 2, first + 3]);
                let total = (mib << 20) / MAX_CHUNK_BYTES;
                let images = |name: String| seen.iter().find(|(id, _)| *id == name).unwrap().1;
                assert_eq!(images(first.to_string()), total, "the whole image, last");
                for other in [
                    "echo".to_owned(),
                    (first + 2).to_string(),
                    (first + 3).to_string(),
                ] {
                    let before = images(other.clone());
                    assert!(
                        before <= FEW_FRAMES,
                        "{other} after {before} of {total}: {seen:?}"
                    );
                }
            }
        }
        tab.close();
    }

    /// A cancelled read, and one that another replaced, sends no more frames.
    #[test]
    fn the_rest_of_a_cancelled_or_replaced_image_is_not_sent() {
        if isolated("rendered_documents::the_rest_of_a_cancelled_or_replaced_image_is_not_sent") {
            return;
        }
        let mut tab = Tab::start(|root| {
            fs::write(root.join("16.png"), vec![7; 16 << 20]).unwrap();
            fs::write(root.join("small.png"), "small").unwrap();
            fs::write(root.join("a.md"), "a").unwrap();
        });
        let root = tab.root.clone();
        let big = read_of(&root.join("a.md"), b"16.png");
        let small = read_of(&root.join("a.md"), b"small.png");
        let media = |name: &str| Operation::MediaRead {
            path: wire(&root.join(name)),
            grant: None,
        };
        for (big, then) in [
            (big.clone(), None),
            (big, Some(small)),
            (media("16.png"), None),
            (media("16.png"), Some(media("small.png"))),
        ] {
            let first = tab.next + 1;
            tab.next += 3;
            let then = then.unwrap_or(Operation::Cancel { request_id: first });
            for (id, operation) in [(first, big.clone()), (first + 1, then)] {
                let identity = tab.identity.clone();
                write_envelope(&mut tab.stream, &WireEnvelope::new(identity, id, operation))
                    .unwrap();
            }
            thread::sleep(Duration::from_millis(1_000));
            let identity = tab.identity.clone();
            write_envelope(
                &mut tab.stream,
                &WireEnvelope::new(identity, first + 2, Operation::List { path: wire(&root) }),
            )
            .unwrap();
            let mut frames = 0;
            let mut ended = None;
            let mut answered = Vec::new();
            let limit = Instant::now() + Duration::from_secs(30);
            let mut quiet = Instant::now();
            // Both answers first, however slow the host is, then silence.
            let later = [first + 1, first + 2];
            while !later.iter().all(|id| answered.contains(id))
                || quiet.elapsed() < Duration::from_millis(700)
            {
                assert!(
                    Instant::now() < limit,
                    "{frames} frames, then {answered:?} of {later:?}"
                );
                let Ok(frame) = crate::frames::read_envelope(&mut tab.stream) else {
                    continue;
                };
                if frame.request_id < first {
                    continue;
                }
                quiet = Instant::now();
                if frame.request_id == first {
                    match frame.operation {
                        Operation::DocumentImageResult { .. } | Operation::MediaResult { .. } => {
                            frames += 1;
                        }
                        other => ended = Some(other),
                    }
                } else {
                    answered.push(frame.request_id);
                }
            }
            assert!(frames <= FEW_FRAMES, "{frames} frames");
            // Nothing follows, as it would overtake what was sent.
            assert_eq!(ended, None);
        }
        tab.close();
    }

    /// The image of a document and a media file are read side by side.
    #[test]
    fn an_image_and_a_media_file_do_not_replace_each_other() {
        if isolated("rendered_documents::an_image_and_a_media_file_do_not_replace_each_other") {
            return;
        }
        let mut tab = Tab::start(|root| {
            fs::write(root.join("5.png"), vec![7; 5 << 20]).unwrap();
        });
        let root = tab.root.clone();
        let image = read_of(&root.join("a.md"), b"5.png");
        let media = Operation::MediaRead {
            path: wire(&root.join("5.png")),
            grant: None,
        };
        for (one, other) in [(image.clone(), media.clone()), (media, image)] {
            let first = tab.next + 1;
            tab.next += 2;
            for (id, operation) in [(first, one), (first + 1, other)] {
                let identity = tab.identity.clone();
                write_envelope(&mut tab.stream, &WireEnvelope::new(identity, id, operation))
                    .unwrap();
            }
            let mut frames = [0, 0];
            let limit = Instant::now() + Duration::from_secs(30);
            while frames != [80, 80] {
                assert!(Instant::now() < limit, "{frames:?}");
                let Ok(frame) = crate::frames::read_envelope(&mut tab.stream) else {
                    continue;
                };
                if frame.request_id >= first {
                    frames[(frame.request_id - first) as usize] += 1;
                }
            }
        }
        tab.close();
    }
}

#[cfg(unix)]
mod frontend_exit {
    //! The real `made-remote --stdio` frontend between a pipe pair (what sshd
    //! provides) and a real supervisor.
    use super::*;
    use crate::frames::read_envelope;
    use made_remote::supervisor::{
        capability_bytes, runtime_directory, write_envelope, ChildLaunch, Endpoint, Supervisor,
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
                resume: None,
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
                chat: false,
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
                resume: None,
                directory: RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec())
                    .unwrap(),
                target: LaunchTarget::Shell,
                rows: 24,
                cols: 80,
                chat: false,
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
        if isolated(
            "frontend_exit::the_frontend_ends_promptly_when_the_supervisor_closes_the_socket",
        ) {
            return;
        }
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
        if isolated("frontend_exit::a_confirmed_close_ends_the_frontend_cleanly_without_a_client_write_after_it") {
            return;
        }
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
        assert!(frames.iter().any(|frame| matches!(
            frame.operation,
            Operation::Closed {
                confirmed: true,
                ..
            }
        )));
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
    fn an_endpoint_that_cannot_be_read_is_not_a_gone_session() {
        if isolated("frontend_exit::an_endpoint_that_cannot_be_read_is_not_a_gone_session") {
            return;
        }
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

    /// Attach to a session whose runtime directory names `addr` as its
    /// endpoint, as a supervisor that was killed leaves it behind.
    fn attach_to_endpoint(addr: std::net::SocketAddr) -> std::process::Output {
        use std::os::unix::fs::PermissionsExt;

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
        let runtime = runtime_directory(&paths.data_dir, &identity).unwrap();
        made_platform::ensure_private_directory(&runtime).unwrap();
        let endpoint = runtime.join("endpoint.json");
        let bytes = serde_json::to_vec(&Endpoint { addr }).unwrap();
        std::fs::write(&endpoint, bytes).unwrap();
        std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600)).unwrap();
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
        child.wait_with_output().unwrap()
    }

    #[test]
    fn an_endpoint_nobody_listens_on_any_more_is_a_gone_session() {
        if isolated("frontend_exit::an_endpoint_nobody_listens_on_any_more_is_a_gone_session") {
            return;
        }
        // A server or container restart kills the supervisor and leaves its
        // endpoint file.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let output = attach_to_endpoint(addr);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(76), "{stderr}");
        assert_eq!(stderr.trim(), "MADE-SESSION-UNAVAILABLE");
    }

    #[test]
    fn an_endpoint_that_answers_and_hangs_up_is_not_a_gone_session() {
        if isolated("frontend_exit::an_endpoint_that_answers_and_hangs_up_is_not_a_gone_session") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || drop(listener.accept().unwrap()));
        let output = attach_to_endpoint(addr);
        peer.join().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("MADE-SESSION-UNAVAILABLE"));
    }

    #[test]
    fn the_client_ending_stdin_still_flushes_and_exits_cleanly() {
        if isolated("frontend_exit::the_client_ending_stdin_still_flushes_and_exits_cleanly") {
            return;
        }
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

#[cfg(unix)]
mod sync {
    //! Sync operations on the server, end to end over a real socket: the start
    //! is acknowledged at once, git runs on its own thread under the tab's one
    //! write slot, and the client asks for the end.
    use super::*;
    use crate::frames::read_envelope;
    use made_remote::{
        discard_protocol::{RunningWrite, WriteKind},
        git::{GitLimits, GitRunner},
        git_branch::BranchWrite,
        git_sync::{SyncFailureKind, SyncOp, SyncOutcome, SyncRefusal},
        supervisor::write_envelope,
    };
    use std::{
        fs,
        io::Write,
        net::TcpStream,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        process::Stdio,
        sync::Mutex,
    };

    /// Plain git for the fixtures, never through the runner or the server.
    fn git(directory: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args([
                "-c",
                "user.name=Made Test",
                "-c",
                "user.email=made@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                // The fixture's own commands run no hook defined in
                // configuration either: the last command given wins.
                "-c",
                "hook.mark.command=true",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn rev(directory: &Path, name: &str) -> String {
        git(directory, &["rev-parse", "--verify", "-q", name])
    }

    fn commit(directory: &Path, file: &str, content: &str) -> String {
        fs::write(directory.join(file), content).unwrap();
        git(directory, &["add", file]);
        git(directory, &["commit", "-q", "-m", content]);
        rev(directory, "HEAD")
    }

    /// The isolated home's git configuration: no credential helper at all, so
    /// Apple git's bundled keychain helper never runs (it would show the
    /// user a dialog).
    fn isolate_git_home() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        fs::write(home.join(".gitconfig"), "[credential]\n\thelper =\n").unwrap();
    }

    /// `base/origin.git`, a bare remote, and the workspace cloned from it on
    /// `main` with hooks that would leave `base/marker` behind; `base/peer`
    /// is another clone that moves the remote.
    fn repositories(base: &Path, workspace: &Path) {
        isolate_git_home();
        let origin = base.join("origin.git");
        git(base, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(workspace, &["init", "-q", "-b", "main"]);
        commit(workspace, "a.txt", "one\n");
        git(
            workspace,
            &[
                "remote",
                "add",
                "origin",
                &format!("file://{}", origin.display()),
            ],
        );
        git(workspace, &["push", "-q", "-u", "origin", "main"]);
        git(
            base,
            &[
                "clone",
                "-q",
                &format!("file://{}", origin.display()),
                "peer",
            ],
        );
        let marker = base.join("marker");
        let hooks = workspace.join(".git/hooks");
        let elsewhere = workspace.join(".git/elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        for directory in [&hooks, &elsewhere] {
            for hook in [
                "pre-push",
                "post-merge",
                "post-checkout",
                "reference-transaction",
                "pre-auto-gc",
            ] {
                let path = directory.join(hook);
                fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        git(
            workspace,
            &["config", "core.hooksPath", elsewhere.to_str().unwrap()],
        );
        let command = format!("touch '{}'", marker.display());
        git(workspace, &["config", "hook.mark.command", &command]);
        for event in ["pre-push", "post-merge", "reference-transaction"] {
            git(workspace, &["config", "--add", "hook.mark.event", event]);
        }
    }

    /// Two commits on the remote the workspace has not fetched.
    fn move_the_remote(base: &Path) -> String {
        let peer = base.join("peer");
        commit(&peer, "b.txt", "two\n");
        let head = commit(&peer, "c.txt", "three\n");
        git(&peer, &["push", "-q", "origin", "main"]);
        head
    }

    /// `git` behind a shell wrapper that logs every push to `base/pushes` and
    /// waits at the gate of `base` before the commands matching `pattern`.
    fn gated_git(base: &Path, pattern: &str) -> GitRunner {
        let script = base.join("gated-git.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in *' push '*) echo push >> '{}' ;; esac\ncase \"$*\" in {pattern}) {} ;; esac\nexec git \"$@\"\n",
                base.join("pushes").display(),
                Gate::wait(base)
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        GitRunner::with_limits(script, GitLimits::BOUNDED)
    }

    /// A git remote that accepts every connection and never answers. Records
    /// when each connection ended from the other side.
    struct Silent {
        port: u16,
        accepted: Arc<Mutex<Vec<Instant>>>,
        ended: Arc<Mutex<Vec<Instant>>>,
        held: Arc<Mutex<Vec<TcpStream>>>,
    }

    impl Silent {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let accepted = Arc::new(Mutex::new(Vec::new()));
            let ended = Arc::new(Mutex::new(Vec::new()));
            let held = Arc::new(Mutex::new(Vec::new()));
            let (a, e, h) = (accepted.clone(), ended.clone(), held.clone());
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    a.lock().unwrap().push(Instant::now());
                    h.lock().unwrap().push(stream.try_clone().unwrap());
                    let e = e.clone();
                    thread::spawn(move || {
                        let mut buffer = [0; 4096];
                        while matches!(stream.read(&mut buffer), Ok(n) if n > 0) {}
                        e.lock().unwrap().push(Instant::now());
                    });
                }
            });
            Self {
                port,
                accepted,
                ended,
                held,
            }
        }

        fn url(&self) -> String {
            format!("git://127.0.0.1:{}/silent.git", self.port)
        }

        fn accepted(&self) -> Option<Instant> {
            self.accepted.lock().unwrap().first().copied()
        }

        fn ended(&self) -> Option<Instant> {
            self.ended.lock().unwrap().first().copied()
        }

        /// Hang up on every connection: git sees the remote end.
        fn hang_up(&self) {
            for stream in self.held.lock().unwrap().iter() {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    fn until(what: &str, within: Duration, mut condition: impl FnMut() -> bool) {
        let limit = Instant::now() + within;
        while !condition() {
            assert!(Instant::now() < limit, "{what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// One tab of a client on a real supervisor.
    struct Peer {
        session: live::Session,
        stream: TcpStream,
        next: u64,
        generation: u64,
        epoch: u64,
        base: tempfile::TempDir,
    }

    impl Peer {
        fn start(git: impl FnOnce(&Path) -> Option<GitRunner>) -> Self {
            let base = tempfile::tempdir().unwrap();
            let path = fs::canonicalize(base.path()).unwrap();
            let runner = git(&path);
            let (session, stream) = live::Session::start_custom(
                &["--noprofile", "--norc"],
                false,
                |_| {},
                &[],
                |workspace| repositories(&path, workspace),
                runner,
            );
            Self {
                generation: session.identity().generation,
                epoch: 1,
                session,
                stream,
                next: 10,
                base,
            }
        }

        fn base(&self) -> PathBuf {
            fs::canonicalize(self.base.path()).unwrap()
        }

        fn work(&self) -> PathBuf {
            self.session.workspace.clone()
        }

        fn marker(&self) -> PathBuf {
            self.base().join("marker")
        }

        fn identity(&self) -> Identity {
            Identity {
                generation: self.generation,
                epoch: self.epoch,
                ..self.session.identity()
            }
        }

        fn send_as(&mut self, identity: Identity, operation: Operation) -> u64 {
            self.next += 1;
            write_envelope(
                &mut self.stream,
                &WireEnvelope::new(identity, self.next, operation),
            )
            .unwrap();
            self.next
        }

        fn ask(&mut self, operation: Operation) -> Operation {
            let identity = self.identity();
            let id = self.send_as(identity, operation);
            live::reply_to(&mut self.stream, id).pop().unwrap()
        }

        fn start_sync(&mut self, op: SyncOp, bound: Option<u32>) -> (u64, bool) {
            let began = Instant::now();
            let reply = self.ask(Operation::SyncStart {
                op,
                automatic_bound_secs: bound,
            });
            assert!(
                began.elapsed() < RPC_BOUND,
                "a start is acknowledged within the RPC bound"
            );
            match reply {
                Operation::SyncStarted { sync_id, fresh } => (sync_id, fresh),
                other => panic!("not started: {other:?}"),
            }
        }

        fn progress(&mut self, sync_id: u64) -> SyncState {
            match self.ask(Operation::SyncStatus { sync_id }) {
                Operation::SyncProgress { sync_id: id, state } if id == sync_id => state,
                other => panic!("{other:?}"),
            }
        }

        fn wait(&mut self, sync_id: u64) -> (SyncOutcome, bool) {
            let limit = Instant::now() + Duration::from_secs(60);
            loop {
                match self.progress(sync_id) {
                    SyncState::Finished { outcome, quiet } => return (outcome, quiet),
                    SyncState::Running => {}
                    SyncState::Unknown => panic!("a running sync became unknown"),
                }
                assert!(Instant::now() < limit, "the sync never finished");
                thread::sleep(Duration::from_millis(50));
            }
        }

        fn run(&mut self, op: SyncOp, bound: Option<u32>) -> (SyncOutcome, bool) {
            let (id, fresh) = self.start_sync(op, bound);
            assert!(fresh, "another write was running");
            self.wait(id)
        }

        fn running(&mut self) -> Option<RunningWrite> {
            match self.ask(Operation::WriteQuery) {
                Operation::WriteRunning { running } => running,
                other => panic!("{other:?}"),
            }
        }

        fn drop_connection(&mut self) {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }

        fn reattach(&mut self) {
            self.epoch += 1;
            self.stream = self.session.reattach(self.epoch, 24, 80);
            live::frames_until(&mut self.stream, |operation| {
                matches!(operation, Operation::Attached).then_some(())
            });
        }

        fn close(self) {
            self.session.close(self.stream);
        }
    }

    #[test]
    fn remote_sync_operations_run_on_the_server_with_its_git_and_no_hook() {
        if isolated("sync::remote_sync_operations_run_on_the_server_with_its_git_and_no_hook") {
            return;
        }
        let mut peer = Peer::start(|_| None);
        let work = peer.work();
        let base = peer.base();
        match peer.ask(Operation::Capabilities) {
            Operation::CapabilitiesResult { capabilities } => assert!(capabilities.sync),
            other => panic!("{other:?}"),
        }
        // 1 ahead and 2 behind once fetched.
        let ahead = commit(&work, "local.txt", "local\n");
        let remote = move_the_remote(&base);
        // An automatic fetch carries its bound and says whether anything the
        // strip shows changed.
        assert_eq!(
            peer.run(SyncOp::Fetch, Some(120)),
            (SyncOutcome::Done, false)
        );
        assert_eq!(rev(&work, "refs/remotes/origin/main"), remote);
        assert_eq!(rev(&work, "HEAD"), ahead, "a fetch moves no local branch");
        assert_eq!(
            peer.run(SyncOp::Fetch, Some(120)),
            (SyncOutcome::Done, true)
        );
        // The diverged pull is refused and changes nothing.
        let (outcome, _) = peer.run(SyncOp::Pull, None);
        assert!(
            matches!(
                outcome,
                SyncOutcome::Failed {
                    kind: SyncFailureKind::Diverged,
                    ..
                }
            ),
            "{outcome:?}"
        );
        assert_eq!(rev(&work, "HEAD"), ahead);
        // A clean branch 0 ahead and 2 behind fast-forwards.
        git(
            &work,
            &["switch", "-q", "-c", "clean", "--track", "origin/main"],
        );
        git(&work, &["reset", "-q", "--hard", "HEAD~2"]);
        assert_eq!(peer.run(SyncOp::Pull, None), (SyncOutcome::Done, false));
        assert_eq!(rev(&work, "HEAD"), remote);
        assert!(work.join("c.txt").exists());
        // A push lands without force.
        let pushed = commit(&work, "d.txt", "four\n");
        assert_eq!(peer.run(SyncOp::Push, None), (SyncOutcome::Done, false));
        assert_eq!(rev(&base.join("origin.git"), "refs/heads/main"), pushed);
        // Publish sets the upstream; a hostile remote name is data and refused.
        git(&work, &["switch", "-q", "-c", "topic"]);
        let (outcome, _) = peer.run(
            SyncOp::Publish {
                remote: "--receive-pack=touch pwned".into(),
            },
            None,
        );
        assert!(
            matches!(
                outcome,
                SyncOutcome::Refused(SyncRefusal::NotSyncRemote | SyncRefusal::InvalidName)
            ),
            "{outcome:?}"
        );
        assert_eq!(
            peer.run(
                SyncOp::Publish {
                    remote: "origin".into()
                },
                None
            ),
            (SyncOutcome::Done, false)
        );
        assert_eq!(git(&work, &["config", "branch.topic.remote"]), "origin");
        assert_eq!(rev(&base.join("origin.git"), "refs/heads/topic"), pushed);
        assert!(!work.join("pwned").exists());
        assert!(
            !peer.marker().exists(),
            "a repository hook ran on the server"
        );
        // An id the server never issued is unknown, never running.
        assert_eq!(peer.progress(9_000), SyncState::Unknown);
        assert_eq!(peer.running(), None);
        peer.close();
    }

    #[test]
    fn a_sync_holds_the_tab_s_one_write_and_outlasts_the_rpc_bound() {
        if isolated("sync::a_sync_holds_the_tab_s_one_write_and_outlasts_the_rpc_bound") {
            return;
        }
        let mut peer = Peer::start(|base| Some(gated_git(base, "*' push '*")));
        let work = peer.work();
        let gate = Gate::of(&peer.base());
        let pushed = commit(&work, "b.txt", "two\n");
        let began = Instant::now();
        let (sync_id, fresh) = peer.start_sync(SyncOp::Push, None);
        assert!(fresh);
        // Nothing else writes while it runs, a sync, a branch write or a
        // discard, and what runs is named.
        assert_eq!(peer.start_sync(SyncOp::Fetch, None), (sync_id, false));
        assert_eq!(peer.start_sync(SyncOp::Fetch, Some(120)), (sync_id, false));
        match peer.ask(Operation::BranchWriteStart {
            write: BranchWrite::Create {
                name: "other".into(),
            },
        }) {
            Operation::BranchWriteStarted { write_id, fresh } => {
                assert_eq!((write_id, fresh), (sync_id, false));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            peer.running(),
            Some(RunningWrite {
                write_id: sync_id,
                kind: WriteKind::Sync,
            })
        );
        // Past the companion's git deadline and the RPC bound it still runs:
        // neither killed nor failed nor unknown.
        thread::sleep(Duration::from_millis(10_300).saturating_sub(began.elapsed()));
        assert_eq!(peer.progress(sync_id), SyncState::Running);
        gate.open();
        assert_eq!(peer.wait(sync_id), (SyncOutcome::Done, false));
        assert!(began.elapsed() > RPC_BOUND);
        assert_eq!(
            rev(&peer.base().join("origin.git"), "refs/heads/main"),
            pushed
        );
        // A finished sync's state is not a branch write's.
        match peer.ask(Operation::BranchWriteStatus { write_id: sync_id }) {
            Operation::BranchWriteState { state, .. } => assert_eq!(state, WriteState::Unknown),
            other => panic!("{other:?}"),
        }
        assert_eq!(peer.running(), None);
        peer.close();
    }

    #[test]
    fn a_push_whose_connection_is_lost_finishes_on_the_server_once() {
        if isolated("sync::a_push_whose_connection_is_lost_finishes_on_the_server_once") {
            return;
        }
        let mut peer = Peer::start(|base| Some(gated_git(base, "*' push '*")));
        let work = peer.work();
        let base = peer.base();
        let origin = base.join("origin.git");
        let before = rev(&origin, "refs/heads/main");
        let pushed = commit(&work, "b.txt", "two\n");
        let (sync_id, fresh) = peer.start_sync(SyncOp::Push, None);
        assert!(fresh);
        until("git reached the gate", Duration::from_secs(20), || {
            base.join("pushes").exists()
        });
        peer.drop_connection();
        assert_eq!(rev(&origin, "refs/heads/main"), before);
        Gate::of(&base).open();
        until("the push landed", Duration::from_secs(30), || {
            rev(&origin, "refs/heads/main") == pushed
        });
        // The next connection reads the result; nothing ran twice.
        peer.reattach();
        assert_eq!(peer.wait(sync_id), (SyncOutcome::Done, false));
        assert_eq!(fs::read_to_string(base.join("pushes")).unwrap(), "push\n");
        assert!(!peer.marker().exists());
        peer.close();
    }

    #[test]
    fn an_automatic_fetch_is_stopped_at_its_bound_on_the_server_after_the_connection_drops() {
        if isolated("sync::an_automatic_fetch_is_stopped_at_its_bound_on_the_server_after_the_connection_drops") {
            return;
        }
        let silent = Silent::start();
        let mut peer = Peer::start(|_| None);
        let work = peer.work();
        git(&work, &["remote", "set-url", "origin", &silent.url()]);
        let began = Instant::now();
        let (sync_id, fresh) = peer.start_sync(SyncOp::Fetch, Some(3));
        assert!(fresh);
        until("git connected", Duration::from_secs(10), || {
            silent.accepted().is_some()
        });
        // The client goes away: the server alone stops git at the bound.
        peer.drop_connection();
        until("git was stopped", Duration::from_secs(20), || {
            silent.ended().is_some()
        });
        let stopped = silent.ended().unwrap().duration_since(began);
        assert!(
            stopped >= Duration::from_millis(2_500) && stopped < Duration::from_secs(8),
            "stopped after {stopped:?}"
        );
        peer.reattach();
        let (outcome, quiet) = peer.wait(sync_id);
        assert!(!quiet);
        assert!(
            matches!(
                outcome,
                SyncOutcome::Failed {
                    kind: SyncFailureKind::Network,
                    ..
                }
            ),
            "{outcome:?}"
        );
        assert_eq!(peer.running(), None);
        peer.close();
    }

    #[test]
    fn a_manual_fetch_is_never_stopped_on_the_server() {
        if isolated("sync::a_manual_fetch_is_never_stopped_on_the_server") {
            return;
        }
        let silent = Silent::start();
        let mut peer = Peer::start(|_| None);
        let work = peer.work();
        git(&work, &["remote", "set-url", "origin", &silent.url()]);
        let began = Instant::now();
        let (sync_id, fresh) = peer.start_sync(SyncOp::Fetch, None);
        assert!(fresh);
        until("git connected", Duration::from_secs(10), || {
            silent.accepted().is_some()
        });
        peer.drop_connection();
        // Past the companion's git deadline, the RPC bound and any automatic
        // bound a test would use, git still waits for the remote.
        thread::sleep(Duration::from_millis(10_500).saturating_sub(began.elapsed()));
        assert!(silent.ended().is_none(), "a manual fetch was stopped");
        peer.reattach();
        assert_eq!(peer.progress(sync_id), SyncState::Running);
        assert_eq!(
            peer.running(),
            Some(RunningWrite {
                write_id: sync_id,
                kind: WriteKind::Sync,
            })
        );
        // The remote ends it.
        silent.hang_up();
        let (outcome, _) = peer.wait(sync_id);
        assert!(matches!(outcome, SyncOutcome::Failed { .. }), "{outcome:?}");
        peer.close();
    }

    #[test]
    fn sync_requests_are_routed_to_their_own_tab_and_root() {
        if isolated("sync::sync_requests_are_routed_to_their_own_tab_and_root") {
            return;
        }
        let mut peer = Peer::start(|_| None);
        let work = peer.work();
        let remote = move_the_remote(&peer.base());
        let before = rev(&work, "refs/remotes/origin/main");
        let own = peer.identity();
        let stale = vec![Operation::Error {
            code: ErrorCode::Stale,
        }];
        let start = Operation::SyncStart {
            op: SyncOp::Fetch,
            automatic_bound_secs: None,
        };
        for identity in [
            Identity {
                epoch: own.epoch + 1,
                ..own.clone()
            },
            Identity {
                tab: TabCapability::random().unwrap(),
                ..own.clone()
            },
            Identity {
                authority: AuthorityId([9; 16]),
                ..own.clone()
            },
        ] {
            for operation in [start.clone(), Operation::SyncStatus { sync_id: 1 }] {
                let id = peer.send_as(identity.clone(), operation);
                assert_eq!(live::reply_to(&mut peer.stream, id), stale);
            }
        }
        // A start of another root generation runs nowhere.
        let later = Identity {
            generation: own.generation + 1,
            ..own.clone()
        };
        let id = peer.send_as(later.clone(), start);
        assert_eq!(live::reply_to(&mut peer.stream, id), stale);
        // A sync's state is known under any root of the tab.
        let id = peer.send_as(later, Operation::SyncStatus { sync_id: 1 });
        assert_eq!(
            live::reply_to(&mut peer.stream, id),
            vec![Operation::SyncProgress {
                sync_id: 1,
                state: SyncState::Unknown,
            }]
        );
        assert_eq!(peer.running(), None);
        assert_eq!(rev(&work, "refs/remotes/origin/main"), before);
        // The tab's own request runs, on its root.
        assert_eq!(peer.run(SyncOp::Fetch, None), (SyncOutcome::Done, false));
        assert_eq!(rev(&work, "refs/remotes/origin/main"), remote);
        peer.close();
    }

    #[test]
    fn a_malformed_or_oversized_sync_frame_drops_its_connection_and_starts_nothing() {
        if isolated(
            "sync::a_malformed_or_oversized_sync_frame_drops_its_connection_and_starts_nothing",
        ) {
            return;
        }
        let mut peer = Peer::start(|_| None);
        let work = peer.work();
        move_the_remote(&peer.base());
        let before = rev(&work, "refs/remotes/origin/main");
        let identity = peer.identity();
        let hostile = [
            // A bound past the automatic fetch's.
            serde_json::to_vec(&WireEnvelope::new(
                identity.clone(),
                50,
                Operation::SyncStart {
                    op: SyncOp::Fetch,
                    automatic_bound_secs: Some(100_000),
                },
            ))
            .unwrap(),
            // A bounded push.
            serde_json::to_vec(&WireEnvelope::new(
                identity.clone(),
                51,
                Operation::SyncStart {
                    op: SyncOp::Push,
                    automatic_bound_secs: Some(10),
                },
            ))
            .unwrap(),
            // A name past the wire bound.
            serde_json::to_vec(&WireEnvelope::new(
                identity.clone(),
                52,
                Operation::SyncStart {
                    op: SyncOp::Publish {
                        remote: "o".repeat(MAX_WIRE_TEXT_BYTES + 1),
                    },
                    automatic_bound_secs: None,
                },
            ))
            .unwrap(),
            // A field no client sends.
            format!(
                r#"{{"major":1,"identity":{},"request_id":53,"operation":{{"op":"SyncStart","data":{{"op":"Fetch","automatic_bound_secs":null,"argv":["--upload-pack=touch pwned"]}}}}}}"#,
                serde_json::to_string(&identity).unwrap()
            )
            .into_bytes(),
        ];
        for payload in hostile {
            let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
            frame.extend_from_slice(&payload);
            peer.stream.write_all(&frame).unwrap();
            // The connection ends; the supervisor and its tab do not.
            let limit = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(Instant::now() < limit, "the connection stayed open");
                match read_envelope(&mut peer.stream) {
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
            assert!(peer.session.is_running());
            peer.reattach();
            assert_eq!(peer.running(), None);
        }
        // An oversized frame is refused by its length alone.
        let mut oversized = ((MAX_FRAME_BYTES as u32) + 1).to_be_bytes().to_vec();
        oversized.extend_from_slice(b"{\"major\":1");
        peer.stream.write_all(&oversized).unwrap();
        let limit = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < limit, "the connection stayed open");
            match read_envelope(&mut peer.stream) {
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => break,
            }
        }
        peer.reattach();
        assert_eq!(peer.running(), None);
        assert_eq!(rev(&work, "refs/remotes/origin/main"), before);
        assert!(!work.join("pwned").exists());
        peer.close();
    }
}
