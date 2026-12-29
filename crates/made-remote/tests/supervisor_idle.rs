//! An idle served tab leaves the companion asleep: the supervisor loop and the
//! attachment writer wait for something to happen instead of passing every
//! millisecond (RE-05).
#![cfg(unix)]

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;
use made_remote::protocol::*;
use made_remote::supervisor::{
    capability_bytes, read_envelope, write_envelope, ChildLaunch, Endpoint, Supervisor,
};
use std::io::{ErrorKind, Write};
use std::net::TcpStream;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

/// How long the attached tab is watched while nothing happens.
const IDLE: Duration = Duration::from_secs(1);
/// Most supervisor loop passes allowed in `IDLE`. Nothing wakes an idle tab
/// before its lease ends, except the Grok session inventory, read once a
/// second while Grok is installed on the server (as it may be where the test
/// runs). A loop that sleeps one millisecond per pass makes hundreds.
const MAX_LOOP_PASSES: u64 = 2;
/// Most attachment writer passes allowed in `IDLE`: it has nothing to write.
const MAX_WRITER_PASSES: u64 = 2;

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
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                ) => {}
            Err(error) => panic!("attachment socket failed: {error}"),
        }
    }
}

#[test]
fn an_idle_attached_tab_leaves_the_loop_and_the_writer_asleep() {
    if isolated("an_idle_attached_tab_leaves_the_loop_and_the_writer_asleep") {
        return;
    }
    idle_tab(false);
}

/// The production launch: the tab's Claude Code spool is bound whether or not
/// Claude Code is installed or running (RE-08), and nothing in it moves, so
/// the loop must not read it on a short timer.
#[test]
fn an_idle_attached_tab_with_a_bound_claude_spool_stays_asleep() {
    if isolated("an_idle_attached_tab_with_a_bound_claude_spool_stays_asleep") {
        return;
    }
    idle_tab(true);
}

fn idle_tab(claude_spool: bool) {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime/sha256-idle");
    made_platform::ensure_private_directory(&runtime).unwrap();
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
    // An interactive shell at its prompt, launched the way the companion
    // launches one, with nothing typed.
    let passes = Arc::new(AtomicU64::new(0));
    let writer_passes = Arc::new(AtomicU64::new(0));
    let mut env = vec![
        ("HOME".into(), temp.path().into()),
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("TERM".into(), "xterm-256color".into()),
        ("PS1".into(), "$ ".into()),
    ];
    if claude_spool {
        env.push((
            made_remote::claude::CLAUDE_SPOOL_ENV.into(),
            made_remote::claude::spool_path(&runtime).into(),
        ));
    }
    let supervisor = Supervisor::create(
        &first,
        runtime.clone(),
        temp.path(),
        std::path::Path::new(env!("CARGO_BIN_EXE_made-remote")),
        ChildLaunch {
            program: "/bin/bash".into(),
            args: vec!["--noprofile".into(), "--norc".into()],
            cwd: workspace.clone(),
            env,
        },
        None,
    )
    .expect("supervisor create")
    .with_pass_counters(Arc::clone(&passes), Arc::clone(&writer_passes));
    let runner = thread::spawn(move || supervisor.run());

    let deadline = Instant::now() + Duration::from_secs(30);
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
    stream
        .write_all(&capability_bytes(&identity).expect("capability"))
        .unwrap();
    stream.write_all(&identity.authority.0).unwrap();
    stream.write_all(&identity.epoch.to_be_bytes()).unwrap();
    write_envelope(&mut stream, &first).expect("write open");
    // The resnapshot is complete and the shell is at its prompt, which it may
    // have printed before the attach (into the resnapshot) or after. `PS1`
    // from the environment is not authoritative: Debian's bash reads
    // `/etc/bash.bashrc`, which replaces it (`# ` for root, as in the glibc
    // 2.31 container).
    let printed = std::cell::RefCell::new(Vec::new());
    let resnapshot_done = std::cell::Cell::new(false);
    read_until(&mut stream, deadline, |operation| {
        if let Operation::TerminalOutput { data, done } = operation {
            printed.borrow_mut().extend_from_slice(data.as_bytes());
            resnapshot_done.set(resnapshot_done.get() || *done);
        }
        resnapshot_done.get()
            && printed
                .borrow()
                .windows(2)
                .any(|window| window == b"$ " || window == b"# ")
    });
    // Let whatever the attach started settle, then watch the quiet tab.
    thread::sleep(Duration::from_millis(300));
    let loop_before = passes.load(Ordering::Relaxed);
    let writer_before = writer_passes.load(Ordering::Relaxed);
    thread::sleep(IDLE);
    let loop_idle = passes.load(Ordering::Relaxed) - loop_before;
    let writer_idle = writer_passes.load(Ordering::Relaxed) - writer_before;
    eprintln!("idle passes in {IDLE:?}: loop {loop_idle}, writer {writer_idle}");

    // The tab still answers at once after the quiet period.
    let asked = Instant::now();
    write_envelope(
        &mut stream,
        &WireEnvelope::new(identity.clone(), 2, Operation::Heartbeat),
    )
    .expect("write heartbeat");
    read_until(&mut stream, deadline, |operation| {
        matches!(operation, Operation::Ack)
    });
    let answered = asked.elapsed();
    write_envelope(
        &mut stream,
        &WireEnvelope::new(identity.clone(), 3, Operation::Close),
    )
    .expect("write close");
    read_until(&mut stream, deadline, |operation| {
        matches!(operation, Operation::Closed { .. })
    });
    drop(stream);
    assert!(runner.join().expect("run thread").is_ok());

    assert!(
        loop_idle <= MAX_LOOP_PASSES,
        "the supervisor loop passed {loop_idle} times in {IDLE:?} with nothing to do"
    );
    assert!(
        writer_idle <= MAX_WRITER_PASSES,
        "the attachment writer passed {writer_idle} times in {IDLE:?} with nothing to write"
    );
    assert!(
        answered < Duration::from_millis(200),
        "a request after the quiet period waited {answered:?}"
    );
}
