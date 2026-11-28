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
        generation_exempt, live_terminal_output, next_snapshot_frame, transport_matches, Lease,
        VtState, SCROLLBACK_LINES,
    },
};
#[cfg(unix)]
use made_terminal::PtyOptions;
use made_terminal::{MouseMode, TerminalCore, TerminalSize};
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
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
            Self::start_custom(args, claude_spool, plant, extra, |_| {}, None)
        }

        /// Like [`Self::start_with_env`], with `prepare` run on the workspace
        /// before the supervisor starts and `git` replacing the runner the
        /// supervisor uses for every read and branch write.
        pub fn start_custom(
            args: &[&str],
            claude_spool: bool,
            plant: impl FnOnce(&Path),
            extra: &[(&str, &str)],
            prepare: impl FnOnce(&Path),
            git: Option<made_remote::git::GitRunner>,
        ) -> (Self, TcpStream) {
            let temp = tempfile::tempdir().unwrap();
            let workspace = std::fs::canonicalize(temp.path()).unwrap().join("work");
            std::fs::create_dir_all(&workspace).unwrap();
            prepare(&workspace);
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
            let supervisor = match git {
                Some(git) => supervisor.with_git_runner(git),
                None => supervisor,
            };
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

        /// Close the tab and return what the supervisor answered.
        pub fn close_reporting(mut self, mut stream: TcpStream) -> Operation {
            write_envelope(
                &mut stream,
                &WireEnvelope::new(self.identity.clone(), 9_999, Operation::Close),
            )
            .expect("send close");
            let closed = frames_until(&mut stream, |operation| {
                matches!(operation, Operation::Closed { .. }).then(|| operation.clone())
            });
            drop(stream);
            if let Some(runner) = self.runner.take() {
                let _ = runner.join();
            }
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

// ── Editing, media, file operations, diff and branches over the real supervisor (F3) ──

#[cfg(unix)]
mod editing {
    use super::*;
    use made_remote::{
        git::{GitLimits, GitRunner},
        git_branch::{BranchListRead, BranchOutcome, BranchWrite},
        git_diff::DiffSide,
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
        // Served for the current generation.
        let ok = session.ask(
            &mut stream,
            3,
            Operation::DocumentOpen {
                path: path_in(&session, "a.txt"),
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
                },
            ),
            (&foreign_epoch, Operation::BranchRead),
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
                Operation::DocumentOpen { path: path.clone() },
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

    #[test]
    fn diff_branch_and_recoverability_run_hardened_on_the_server_and_no_hook_marker_is_written() {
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

    /// `git` wrapper that sleeps before a switch, to model a slow checkout.
    fn slow_switch_git(base: &Path, seconds: u32) -> GitRunner {
        let script = base.join("slow-switch-git.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ncase \"$*\" in *' switch '*) sleep {seconds} ;; esac\nexec git \"$@\"\n"),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        GitRunner::with_limits(script, GitLimits::BOUNDED)
    }

    #[test]
    fn a_slow_branch_write_is_never_killed_outlasts_the_git_deadline_and_completes_to_the_client() {
        let base = tempfile::tempdir().unwrap();
        let runner = slow_switch_git(base.path(), 11);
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
        let base = tempfile::tempdir().unwrap();
        let runner = slow_git(base.path(), "*' diff '*", 2);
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
        // One diff runs for seconds while the same file is re-read twenty times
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
        // Collect every answer until the delete check's arrives.
        let limit = Instant::now() + Duration::from_secs(30);
        let mut answers: std::collections::HashMap<u64, Vec<Operation>> = Default::default();
        while !answers.contains_key(&30) {
            assert!(Instant::now() < limit, "no answer to the delete check");
            match made_remote::supervisor::read_envelope(&mut stream) {
                Ok(frame) => answers
                    .entry(frame.request_id)
                    .or_default()
                    .push(frame.operation),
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
        let base = tempfile::tempdir().unwrap();
        let runner = slow_git(base.path(), "*ls-files*", 2);
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| repository_with_hooks(workspace, &marker_for(workspace)),
            Some(runner),
        );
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
        let first = live::reply_to(&mut stream, 2);
        assert!(matches!(
            first.as_slice(),
            [Operation::DeleteChecked { .. }]
        ));
        // Nothing for the cancelled request ever arrives.
        let until = Instant::now() + Duration::from_millis(1_500);
        while Instant::now() < until {
            match made_remote::supervisor::read_envelope(&mut stream) {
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
        let base = tempfile::tempdir().unwrap();
        // A switch that takes three seconds and records how git ended.
        let finished = base.path().join("git-finished");
        let script = base.path().join("recording-git.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in *' switch '*) sleep 3 ;; esac\n\
                 git \"$@\"\nstatus=$?\ncase \"$*\" in *' switch '*) echo $status > '{}' ;; esac\n\
                 exit $status\n",
                finished.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| repository_with_hooks(workspace, &marker_for(workspace)),
            Some(GitRunner::with_limits(script, GitLimits::BOUNDED)),
        );
        let workspace = session.workspace.clone();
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
        let closed = session.close_reporting(stream);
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
        assert!(
            began.elapsed() >= Duration::from_secs(2),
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
        let base = tempfile::tempdir().unwrap();
        let runner = slow_switch_git(base.path(), 3);
        let (mut session, mut stream) = live::Session::start_custom(
            &["--noprofile", "--norc"],
            false,
            |_| {},
            &[],
            |workspace| repository_with_hooks(workspace, &marker_for(workspace)),
            Some(runner),
        );
        let workspace = session.workspace.clone();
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
        assert_eq!(
            status(&session, &mut stream, 2, write_id),
            WriteState::Finished {
                outcome: BranchOutcome::Done
            }
        );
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
        assert_eq!(branches.current.as_deref(), Some("unmerged"));
        assert_eq!(head(&workspace), "unmerged");
        session.close(stream);
    }
}
