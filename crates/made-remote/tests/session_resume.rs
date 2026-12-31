//! Recent sessions through the real companion: listing and checking in the
//! browse grant, and resuming in a tab. Programs are stand-in scripts and the
//! home is a temporary directory; no real session store is opened.
#![cfg(unix)]

use made_remote::{
    kept::{KeptList, KeptSession, Standing},
    protocol::*,
    sessions::{ActiveList, ActiveStatus, DeletionStart, SessionDeletion, SessionProgram},
    supervisor::{read_envelope, write_envelope},
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const SESSION: &str = "0b9f1f5e-1111-4222-8333-444455556666";

struct Host {
    _temp: tempfile::TempDir,
    home: PathBuf,
    work: PathBuf,
}

impl Host {
    /// A home whose `PATH` has stand-ins for `programs`. Each records its
    /// folder and arguments, one line per start, and stays open.
    fn new(programs: &[&str]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(temp.path()).unwrap();
        let work = home.join("work");
        fs::create_dir(&work).unwrap();
        let bin = home.join("bin");
        fs::create_dir(&bin).unwrap();
        for program in programs {
            let file = bin.join(program);
            fs::write(
                &file,
                "#!/bin/sh\necho \"$(pwd)|$*\" >> \"$HOME/starts\"\necho STARTED\nexec sleep 60\n",
            )
            .unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self {
            _temp: temp,
            home,
            work,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_made-remote"));
        command
            .arg("--stdio")
            .env_clear()
            .env("HOME", &self.home)
            .env("SHELL", "/bin/sh")
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.home.join("bin").display()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    /// The folder of the only supervisor.
    fn runtime(&self) -> PathBuf {
        fn find(folder: &Path) -> Option<PathBuf> {
            fs::read_dir(folder).ok()?.flatten().find_map(|entry| {
                let path = entry.path();
                if entry.file_name() == "session.json" {
                    return Some(folder.to_path_buf());
                }
                entry.file_type().ok()?.is_dir().then(|| find(&path))?
            })
        }
        find(&self.home).expect("a supervisor's folder")
    }

    fn starts(&self) -> Vec<String> {
        fs::read_to_string(self.home.join("starts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Run one browse grant with `operations` after its open.
    fn browse(&self, operations: Vec<BrowseOperation>) -> Vec<BrowseEnvelope> {
        let identity = BrowseIdentity {
            authority: AuthorityId([5; 16]),
            grant: BrowseGrant::random().unwrap(),
            epoch: 1,
        };
        let mut child = self.command().spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let all = [BrowseOperation::BrowseOpen]
            .into_iter()
            .chain(operations)
            .chain([BrowseOperation::BrowseClose]);
        for (index, operation) in all.enumerate() {
            let request = BrowseEnvelope::new(identity.clone(), index as u64 + 1, operation);
            stdin.write_all(&encode_browse(&request).unwrap()).unwrap();
        }
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let mut decoder = BrowseFrameDecoder::new();
        let mut rest = output.stdout.as_slice();
        let mut replies = Vec::new();
        while !rest.is_empty() {
            let (used, reply) = decoder.push(rest).unwrap();
            rest = &rest[used..];
            replies.extend(reply);
        }
        replies
    }
}

fn remote(path: &Path) -> RemotePath {
    RemotePath::new(path.as_os_str().as_encoded_bytes().to_vec()).unwrap()
}

fn identity() -> Identity {
    Identity {
        authority: AuthorityId::random().unwrap(),
        tab: TabCapability::random().unwrap(),
        epoch: 1,
        generation: 1,
    }
}

/// One desktop attachment to a tab's session.
struct Tab {
    child: Child,
    stdin: ChildStdin,
    frames: Receiver<WireEnvelope>,
}

impl Tab {
    fn start(host: &Host, identity: &Identity, first: Operation) -> Self {
        let mut child = host.command().spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        write_envelope(&mut stdin, &WireEnvelope::new(identity.clone(), 1, first)).unwrap();
        let (sender, frames) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(frame) = read_envelope(&mut stdout) {
                if sender.send(frame).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            frames,
        }
    }

    fn until(&self, mut wanted: impl FnMut(&Operation) -> bool) {
        let limit = Instant::now() + Duration::from_secs(30);
        loop {
            let left = limit.saturating_duration_since(Instant::now());
            let frame = self.frames.recv_timeout(left).expect("a frame in time");
            if wanted(&frame.operation) {
                return;
            }
        }
    }

    fn close(mut self, identity: &Identity) {
        write_envelope(
            &mut self.stdin,
            &WireEnvelope::new(identity.clone(), 99, Operation::Close),
        )
        .unwrap();
        self.until(|operation| matches!(operation, Operation::Closed { .. }));
        let _ = self.child.wait();
    }
}

fn open(host: &Host, target: LaunchTarget) -> Operation {
    Operation::Open {
        directory: remote(&host.work),
        target,
        resume: Some(SessionResume {
            id: SESSION.to_owned(),
            attach: None,
        }),
        rows: 24,
        cols: 80,
        chat: false,
    }
}

#[test]
fn each_program_resumes_its_session_directly_in_its_folder() {
    for (target, program, arguments) in [
        (LaunchTarget::Claude, "claude", "--resume"),
        (LaunchTarget::Codex, "codex", "resume"),
        (LaunchTarget::Grok, "grok", "--resume"),
        (LaunchTarget::OpenCode, "opencode", "--session"),
        (LaunchTarget::Antigravity, "agy", "--conversation"),
    ] {
        let host = Host::new(&[program]);
        let identity = identity();
        let tab = Tab::start(&host, &identity, open(&host, target));
        let mut output = Vec::new();
        tab.until(|operation| {
            if let Operation::TerminalOutput { data, .. } = operation {
                output.extend_from_slice(data.as_bytes());
            }
            output.windows(7).any(|window| window == b"STARTED")
        });
        let expected = format!("{}|{arguments} {SESSION}", host.work.display());
        // OpenCode's version is asked before it is offered, and Codex's
        // plugins are looked at in the background.
        let starts: Vec<_> = host
            .starts()
            .into_iter()
            .filter(|line| !line.ends_with("--version") && !line.contains("|plugin "))
            .collect();
        assert_eq!(starts, [expected], "{program}");
        tab.close(&identity);
    }
}

#[test]
fn a_new_grok_tab_opens_on_a_conversation_in_its_folder() {
    let host = Host::new(&["grok"]);
    let identity = identity();
    let mut first = open(&host, LaunchTarget::Grok);
    if let Operation::Open { resume, .. } = &mut first {
        *resume = None;
    }
    let tab = Tab::start(&host, &identity, first);
    tab.until(|_| !host.starts().is_empty());
    assert_eq!(host.starts(), [format!("{}|", host.work.display())]);
    tab.close(&identity);
}

#[test]
fn a_reattach_keeps_the_resumed_program_and_never_starts_it_again() {
    let host = Host::new(&["claude"]);
    let mut identity = identity();
    let mut first = Tab::start(&host, &identity, open(&host, LaunchTarget::Claude));
    first.until(|_| !host.starts().is_empty());
    first.child.kill().unwrap();
    first.child.wait().unwrap();

    identity.epoch = 2;
    let second = Tab::start(&host, &identity, Operation::Attach { rows: 24, cols: 80 });
    second.until(|operation| matches!(operation, Operation::TerminalOutput { done: true, .. }));
    assert_eq!(host.starts().len(), 1);
    second.close(&identity);
}

fn shell(host: &Host) -> Operation {
    let mut first = open(host, LaunchTarget::Shell);
    if let Operation::Open { resume, .. } = &mut first {
        *resume = None;
    }
    first
}

fn kept(host: &Host) -> Vec<KeptSession> {
    let mut grant = Grant::open(host);
    grant.send(BrowseOperation::BrowseKeptSessions);
    let mut bytes = Vec::new();
    loop {
        let BrowseOperation::BrowseSessionsResult { data, done, .. } = grant.reply().operation
        else {
            panic!("another reply");
        };
        bytes.extend_from_slice(data.as_bytes());
        if done {
            break;
        }
    }
    let Grant {
        mut child, stdin, ..
    } = grant;
    drop(stdin);
    let _ = child.wait();
    serde_json::from_slice::<KeptList>(&bytes).unwrap().sessions
}

/// SSH-20: a command goes on after Made quit, and a Made on another computer,
/// which has another name for the server, goes on with it.
#[test]
fn a_shell_that_runs_a_command_goes_on_and_another_made_takes_it_over() {
    let host = Host::new(&[]);
    let first_identity = identity();
    let mut first = Tab::start(&host, &first_identity, shell(&host));
    first.until(|operation| matches!(operation, Operation::TerminalOutput { done: true, .. }));
    let mut request = 1;
    let mut say = |tab: &mut Tab, identity: &Identity, operation| {
        request += 1;
        let frame = WireEnvelope::new(identity.clone(), request, operation);
        write_envelope(&mut tab.stdin, &frame).unwrap();
    };
    let command = b"echo $$ > shell; echo here-$((40+2)); sleep 50\n".to_vec();
    let input = Operation::TerminalInput {
        data: Chunk::new(command).unwrap(),
    };
    say(&mut first, &first_identity, input);
    let mut output = Vec::new();
    first.until(|operation| {
        if let Operation::TerminalOutput { data, .. } = operation {
            output.extend_from_slice(data.as_bytes());
        }
        output.windows(7).any(|window| window == b"here-42")
    });
    assert!(kept(&host).is_empty(), "a Made has it");
    // The shell gives the terminal to the command right after that.
    thread::sleep(Duration::from_millis(300));
    say(&mut first, &first_identity, Operation::Leave);
    first.until(|operation| *operation == Operation::Left);
    drop(first.stdin);
    let _ = first.child.wait();

    let sessions = kept(&host);
    let [session] = sessions.as_slice() else {
        panic!("{} sessions", sessions.len());
    };
    assert_eq!(session.standing, Standing::Works);
    assert_eq!(
        (session.target, session.program),
        (LaunchTarget::Shell, None)
    );
    assert_eq!(session.folder, remote(&host.work));
    let runtime = host.runtime();
    let file = runtime.join("session.json");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let second_identity = Identity {
        authority: AuthorityId::random().unwrap(),
        tab: session.tab.clone(),
        epoch: session.epoch + 1,
        generation: 1,
    };
    let take = Operation::TakeOver { rows: 24, cols: 80 };
    let mut second = Tab::start(&host, &second_identity, take);
    let mut output = Vec::new();
    second.until(|operation| {
        if let Operation::TerminalOutput { data, .. } = operation {
            output.extend_from_slice(data.as_bytes());
        }
        output.windows(7).any(|window| window == b"here-42")
    });
    assert!(kept(&host).is_empty(), "another Made has it");

    // The first one cannot take it back by itself.
    let mut late = first_identity.clone();
    late.epoch = 9;
    let mut third = Tab::start(&host, &late, Operation::Attach { rows: 24, cols: 80 });
    assert_eq!(third.child.wait().unwrap().code(), Some(76));

    // Its own connection comes back as any other.
    second.child.kill().unwrap();
    second.child.wait().unwrap();
    let mut again = second_identity.clone();
    again.epoch += 1;
    let mut fourth = Tab::start(&host, &again, Operation::Attach { rows: 24, cols: 80 });
    fourth.until(|operation| matches!(operation, Operation::TerminalOutput { done: true, .. }));

    // With the command gone there is nothing to go on with.
    let interrupt = Operation::TerminalInput {
        data: Chunk::new(vec![3]).unwrap(),
    };
    say(&mut fourth, &again, interrupt);
    thread::sleep(Duration::from_millis(500));
    say(&mut fourth, &again, Operation::Leave);
    fourth.until(|operation| matches!(operation, Operation::Closed { .. }));
    let _ = fourth.child.wait();
    let limit = Instant::now() + Duration::from_secs(10);
    while runtime.exists() {
        assert!(Instant::now() < limit, "the session did not end");
        thread::sleep(Duration::from_millis(20));
    }
}

/// SSH-20, `Stop a terminal`: it ends with its command, but not while a Made
/// has it or when another one had it since the list was read.
#[test]
fn a_terminal_that_goes_on_ends_when_the_user_says_so() {
    let host = Host::new(&[]);
    let owner = identity();
    let mut tab = Tab::start(&host, &owner, shell(&host));
    tab.until(|operation| matches!(operation, Operation::TerminalOutput { done: true, .. }));
    let note = host.home.join("command");
    let command = format!("sh -c 'echo $$ > {}; exec sleep 100'\n", note.display());
    let mut say = |request, operation| {
        let frame = WireEnvelope::new(owner.clone(), request, operation);
        write_envelope(&mut tab.stdin, &frame).unwrap();
    };
    let data = Chunk::new(command.into_bytes()).unwrap();
    say(2, Operation::TerminalInput { data });
    let limit = Instant::now() + Duration::from_secs(20);
    let pid = loop {
        let noted = fs::read_to_string(&note).unwrap_or_default();
        if noted.ends_with('\n') {
            break noted.trim().to_owned();
        }
        assert!(Instant::now() < limit, "the command did not start");
        thread::sleep(Duration::from_millis(20));
    };
    let lives = || {
        let status = Command::new("/bin/kill").args(["-0", &pid]).status();
        status.unwrap().success()
    };
    let mut grant = Grant::open(&host);
    let mut end = |tab: &TabCapability, epoch| {
        let tab = tab.clone();
        grant.send(BrowseOperation::BrowseKeptEnd { tab, epoch });
        match grant.reply().operation {
            BrowseOperation::BrowseKeptEnded { ended, .. } => ended,
            _ => panic!("another reply"),
        }
    };
    assert!(!end(&owner.tab, owner.epoch), "a Made has it");
    say(3, Operation::Leave);
    tab.until(|operation| *operation == Operation::Left);
    drop(tab.stdin);
    let _ = tab.child.wait();
    let session = kept(&host).pop().expect("it goes on");
    assert!(!end(&session.tab, session.epoch + 1), "not the listed one");
    assert!(lives());

    let runtime = host.runtime();
    assert!(end(&session.tab, session.epoch));
    while lives() || runtime.exists() {
        assert!(Instant::now() < limit, "it did not end");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(kept(&host).is_empty());
    assert!(end(&session.tab, session.epoch), "it is gone already");
}

/// SSH-20: a session whose supervisor was killed is not offered.
#[test]
fn a_session_that_died_with_its_server_is_not_listed() {
    let host = Host::new(&["claude"]);
    let owner = identity();
    let mut tab = Tab::start(&host, &owner, open(&host, LaunchTarget::Claude));
    tab.until(|_| !host.starts().is_empty());
    let supervisor = supervisor_of(tab.child.id()).expect("a supervisor");
    tab.child.kill().unwrap();
    tab.child.wait().unwrap();
    let limit = Instant::now() + Duration::from_secs(20);
    // It is not held any more, though Made did not say that it leaves.
    let session = loop {
        if let Some(session) = kept(&host).pop() {
            break session;
        }
        assert!(Instant::now() < limit, "it is not listed");
        thread::sleep(Duration::from_millis(50));
    };
    let killed = Command::new("kill")
        .args(["-9", &supervisor.to_string()])
        .status();
    assert!(killed.unwrap().success());
    while !kept(&host).is_empty() {
        assert!(Instant::now() < limit, "it is still listed");
        thread::sleep(Duration::from_millis(50));
    }
    let runtime = host.runtime();
    assert!(runtime.join("session.json").exists());

    // Its address is another program's by now, which learns no secret of it.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = serde_json::json!({ "addr": other.local_addr().unwrap() });
    fs::write(runtime.join("endpoint.json"), endpoint.to_string()).unwrap();
    let secret: Vec<u8> =
        serde_json::from_value(serde_json::to_value(&session.tab).unwrap()).unwrap();
    let answers = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = other.accept().unwrap();
            let mut hello = [0; 56];
            stream.read_exact(&mut hello).unwrap();
            stream.write_all(&[1; 64]).unwrap();
            let mut heard = hello.to_vec();
            let _ = stream.read_to_end(&mut heard);
            assert!(!heard.windows(8).any(|part| part == &secret[..8]));
        }
    });
    assert!(kept(&host).is_empty(), "another program is not the session");
    for (authority, first) in [
        (
            AuthorityId::random().unwrap(),
            Operation::TakeOver { rows: 24, cols: 80 },
        ),
        (owner.authority, Operation::Attach { rows: 24, cols: 80 }),
    ] {
        let next = Identity {
            authority,
            tab: session.tab.clone(),
            epoch: session.epoch + 1,
            generation: 1,
        };
        let mut late = Tab::start(&host, &next, first);
        assert_eq!(late.child.wait().unwrap().code(), Some(76));
    }
    answers.join().unwrap();
}

/// SSH-20: a session whose file could not be written is offered once it can.
#[test]
fn a_session_is_listed_once_its_file_can_be_written() {
    let host = Host::new(&["claude"]);
    let mut owner = identity();
    let mut tab = Tab::start(&host, &owner, open(&host, LaunchTarget::Claude));
    tab.until(|_| !host.starts().is_empty());
    let limit = Instant::now() + Duration::from_secs(30);
    let runtime = host.runtime();
    let mode = |mode| fs::set_permissions(&runtime, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    tab.child.kill().unwrap();
    tab.child.wait().unwrap();
    thread::sleep(Duration::from_secs(2));
    assert!(kept(&host).is_empty(), "its file says that a Made has it");
    mode(0o700);
    while kept(&host).is_empty() {
        assert!(Instant::now() < limit, "it is not listed");
        thread::sleep(Duration::from_millis(50));
    }
    owner.epoch += 1;
    let attach = Operation::Attach { rows: 24, cols: 80 };
    Tab::start(&host, &owner, attach).close(&owner);
}

/// The supervisor that `frontend` started: the child it has.
fn supervisor_of(frontend: u32) -> Option<u32> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_whitespace().map(str::parse);
            Some((ids.next()?.ok()?, ids.next()?.ok()?))
        })
        .find_map(|(pid, parent): (u32, u32)| (parent == frontend).then_some(pid))
}

/// Left behind, it would stay a zombie for as long as a container runs whose
/// process 1 reaps nothing.
#[test]
fn a_closed_session_leaves_no_supervisor_behind_its_frontend() {
    // The client leaves as soon as it has read `Closed`, or stays.
    for leaves in [true, false] {
        let host = Host::new(&["claude"]);
        let identity = identity();
        let mut tab = Tab::start(&host, &identity, open(&host, LaunchTarget::Claude));
        tab.until(|_| !host.starts().is_empty());
        let supervisor = supervisor_of(tab.child.id()).expect("a supervisor");
        write_envelope(
            &mut tab.stdin,
            &WireEnvelope::new(identity.clone(), 99, Operation::Close),
        )
        .unwrap();
        tab.until(|operation| matches!(operation, Operation::Closed { .. }));
        let Tab {
            mut child, stdin, ..
        } = tab;
        let kept = (!leaves).then_some(stdin);
        assert!(child.wait().unwrap().success());
        drop(kept);
        let listed = Command::new("ps")
            .args(["-p", &supervisor.to_string()])
            .output()
            .unwrap();
        assert!(!listed.status.success(), "leaves: {leaves}");
    }
}

#[test]
fn a_resume_without_its_program_fails_at_once_and_starts_nothing() {
    let host = Host::new(&["claude"]);
    let mut without_both = open(&host, LaunchTarget::Codex);
    if let Operation::Open { directory, .. } = &mut without_both {
        *directory = remote(&host.home.join("gone"));
    }
    for first in [open(&host, LaunchTarget::Codex), without_both] {
        let started = Instant::now();
        let mut tab = Tab::start(&host, &identity(), first);
        assert!(!tab.child.wait().unwrap().success());
        assert!(started.elapsed() < Duration::from_secs(20));
    }
    assert!(host.starts().is_empty());
}

#[test]
fn a_session_whose_folder_is_gone_starts_in_the_home_folder() {
    let host = Host::new(&["claude"]);
    // One that ends at once, so a shell can take its place.
    fs::write(
        host.home.join("bin/claude"),
        "#!/bin/sh\necho \"$(pwd)|$*\" >> \"$HOME/starts\"\n",
    )
    .unwrap();
    let gone = remote(&host.home.join("gone"));
    let mut identity = identity();
    let mut first = open(&host, LaunchTarget::Claude);
    if let Operation::Open { directory, .. } = &mut first {
        *directory = gone.clone();
    }
    let mut tab = Tab::start(&host, &identity, first);
    tab.until(|operation| matches!(operation, Operation::TerminalOutput { done: true, .. }));
    tab.until(|operation| matches!(operation, Operation::TerminalExit { .. }));
    assert_eq!(
        host.starts(),
        [format!("{}|--resume {SESSION}", host.home.display())]
    );
    assert!(!host.home.join("gone").exists(), "nothing is created");

    let mut request = 1;
    let mut ask = |tab: &mut Tab, identity: &Identity, operation| {
        request += 1;
        write_envelope(
            &mut tab.stdin,
            &WireEnvelope::new(identity.clone(), request, operation),
        )
        .unwrap();
    };
    // The missing folder is said to be gone, and another one can be selected.
    ask(
        &mut tab,
        &identity,
        Operation::RootSelect { path: gone.clone() },
    );
    tab.until(|operation| {
        matches!(
            operation,
            Operation::Error {
                code: ErrorCode::Unavailable
            }
        )
    });
    let work = remote(&host.work);
    ask(
        &mut tab,
        &identity,
        Operation::RootSelect { path: work.clone() },
    );
    tab.until(|operation| matches!(operation, Operation::RootResult { path, .. } if *path == work));
    identity.generation += 1;

    ask(
        &mut tab,
        &identity,
        Operation::StartShell {
            directory: gone.clone(),
            fallback: gone,
        },
    );
    let home = remote(&host.home);
    tab.until(|operation| matches!(operation, Operation::ShellStarted { path } if *path == home));
    tab.close(&identity);
}

#[test]
fn the_resume_check_names_what_is_missing_and_starts_nothing() {
    let host = Host::new(&["claude"]);
    let file = host.home.join("file");
    fs::write(&file, "x").unwrap();
    let asked = [
        (
            SessionProgram::Claude,
            host.work.clone(),
            ResumeCheck::Ready,
        ),
        (
            SessionProgram::Claude,
            host.home.join("gone"),
            ResumeCheck::FolderMissing,
        ),
        (SessionProgram::Claude, file, ResumeCheck::FolderMissing),
        (
            SessionProgram::Codex,
            host.work.clone(),
            ResumeCheck::ProgramMissing,
        ),
        (
            SessionProgram::Codex,
            host.home.join("gone"),
            ResumeCheck::ProgramMissing,
        ),
    ];
    let replies = host.browse(
        asked
            .iter()
            .map(|(program, path, _)| BrowseOperation::BrowseResumeCheck {
                program: *program,
                path: remote(path),
            })
            .collect(),
    );
    for (index, (program, path, result)) in asked.iter().enumerate() {
        assert_eq!(
            replies[index + 1].operation,
            BrowseOperation::BrowseResumeChecked {
                program: *program,
                path: remote(path),
                result: *result,
            }
        );
    }
    assert!(host.starts().is_empty());
}

/// A browse grant whose replies are read one at a time.
struct Grant {
    identity: BrowseIdentity,
    child: Child,
    stdin: ChildStdin,
    stdout: std::process::ChildStdout,
    decoder: BrowseFrameDecoder,
    sent: u64,
}

impl Grant {
    fn open(host: &Host) -> Self {
        let mut child = host.command().spawn().unwrap();
        let mut grant = Self {
            identity: BrowseIdentity {
                authority: AuthorityId([5; 16]),
                grant: BrowseGrant::random().unwrap(),
                epoch: 1,
            },
            stdin: child.stdin.take().unwrap(),
            stdout: child.stdout.take().unwrap(),
            child,
            decoder: BrowseFrameDecoder::new(),
            sent: 0,
        };
        grant.send(BrowseOperation::BrowseOpen);
        grant.reply();
        grant
    }

    fn send(&mut self, operation: BrowseOperation) -> u64 {
        self.sent += 1;
        let request = BrowseEnvelope::new(self.identity.clone(), self.sent, operation);
        self.stdin
            .write_all(&encode_browse(&request).unwrap())
            .unwrap();
        self.sent
    }

    fn reply(&mut self) -> BrowseEnvelope {
        loop {
            let mut byte = [0];
            self.stdout.read_exact(&mut byte).unwrap();
            if let (_, Some(reply)) = self.decoder.push(&byte).unwrap() {
                return reply;
            }
        }
    }
}

#[test]
fn the_server_lists_its_sessions_and_sends_no_conversation() {
    const MARKER: &str = "XMARKERX";
    let host = Host::new(&["claude"]);
    let project = host.home.join(".claude/projects/project");
    fs::create_dir_all(&project).unwrap();
    let message = |kind: &str| {
        format!(
            r#"{{"type":"{kind}","cwd":"{}","gitBranch":"main","entrypoint":"cli","timestamp":"2026-12-22T12:00:00Z","message":{{"content":"{MARKER}"}}}}"#,
            host.work.display()
        )
    };
    let title = r#"{"type":"custom-title","customTitle":"Titled"}"#;
    fs::write(
        project.join(format!("{SESSION}.jsonl")),
        format!("{}\n{title}\n{}\n", message("user"), message("assistant")),
    )
    .unwrap();

    let mut grant = Grant::open(&host);
    grant.send(BrowseOperation::BrowseSessions {
        programs: vec![SessionProgram::Claude],
        chats: Vec::new(),
    });
    let mut list = Vec::new();
    let mut complete = false;
    while !complete {
        let BrowseOperation::BrowseSessionsResult { offset, data, done } = grant.reply().operation
        else {
            panic!("a part of the list");
        };
        assert_eq!(offset, list.len() as u64);
        list.extend_from_slice(data.as_bytes());
        complete = done;
    }
    grant.send(BrowseOperation::BrowseClose);
    assert!(grant.child.wait().unwrap().success());
    assert!(!String::from_utf8_lossy(&list).contains(MARKER));
    let list: made_remote::sessions::SessionList = serde_json::from_slice(&list).unwrap();
    assert!(list.failures.is_empty());
    let [session] = list.records.as_slice() else {
        panic!("one session");
    };
    assert_eq!(session.id, SESSION);
    assert_eq!(session.title.as_deref(), Some("Titled"));
    assert_eq!(session.directory, host.work.display().to_string());
    assert!(host.starts().is_empty(), "no program was run");
}

#[test]
fn a_stalled_store_never_holds_up_browsing() {
    let host = Host::new(&["codex"]);
    let store = host.home.join(".codex");
    fs::create_dir(&store).unwrap();
    // A journal beside the database is waited for until the limit.
    fs::write(store.join("state_5.sqlite"), "").unwrap();
    fs::write(store.join("state_5.sqlite-journal"), "x").unwrap();
    let sessions = || BrowseOperation::BrowseSessions {
        programs: vec![SessionProgram::Codex],
        chats: Vec::new(),
    };
    let mut grant = Grant::open(&host);
    let reading = grant.send(sessions());
    let second = grant.send(sessions());
    let refused = grant.reply();
    assert_eq!(refused.request_id, second, "one read at a time");
    assert!(matches!(refused.operation, BrowseOperation::Error { .. }));
    for _ in 0..3 {
        let path = remote(&host.work);
        let listing = grant.send(BrowseOperation::BrowseList { path });
        assert_eq!(grant.reply().request_id, listing, "held up");
    }
    assert_eq!(grant.reply().request_id, reading);

    // Closing waits for no read.
    grant.send(sessions());
    let closing = Instant::now();
    let close = grant.send(BrowseOperation::BrowseClose);
    assert_eq!(grant.reply().request_id, close);
    assert!(grant.child.wait().unwrap().success());
    assert!(closing.elapsed() < Duration::from_secs(3));
}

/// A `claude` that lists one background session, run by this test's process.
fn listing_claude(host: &Host) {
    let claude = host.home.join("bin/claude");
    let listed = format!(
        r#"[{{"id":"1a2b3c4d","kind":"background","pid":{},"sessionId":"{SESSION}","cwd":"{}","status":"busy","state":"working"}}]"#,
        std::process::id(),
        host.work.display()
    );
    fs::write(
        &claude,
        format!(
            "#!/bin/sh\necho \"$*\" >> \"$HOME/starts\"\n[ \"$1\" = agents ] && {{ echo '{listed}'; exit 0; }}\necho attached\nexec sleep 60\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn active_sessions_are_asked_of_the_servers_programs_and_attached_to() {
    let host = Host::new(&[]);
    listing_claude(&host);
    let mut grant = Grant::open(&host);
    let hung = host.home.join("bin/opencode");
    fs::write(&hung, "#!/bin/sh\nexec sleep 60\n").unwrap();
    fs::set_permissions(&hung, fs::Permissions::from_mode(0o755)).unwrap();
    grant.send(BrowseOperation::BrowseActiveSessions {
        program: SessionProgram::OpenCode,
    });
    let mut ask = |program| {
        grant.send(BrowseOperation::BrowseActiveSessions { program });
        let BrowseOperation::BrowseSessionsResult {
            data, done: true, ..
        } = grant.reply().operation
        else {
            panic!("the whole list");
        };
        serde_json::from_slice::<ActiveList>(data.as_bytes()).unwrap()
    };
    // One that is not installed there is not asked, and the answers of the
    // others do not wait for the one that hangs.
    let none = ask(SessionProgram::Codex);
    assert!(none.sessions.is_empty() && none.failures.is_empty());
    let list = ask(SessionProgram::Claude);
    assert!(list.is_valid() && list.failures.is_empty(), "{list:?}");
    let [session] = &list.sessions[..] else {
        panic!("one session: {list:?}");
    };
    assert_eq!(
        (session.id.as_str(), session.status, session.background),
        (SESSION, ActiveStatus::Running, true)
    );
    assert_eq!(host.starts(), ["agents --json"]);

    let mut first = open(&host, LaunchTarget::Claude);
    if let Operation::Open {
        resume: Some(resume),
        ..
    } = &mut first
    {
        resume.attach.clone_from(&session.attach);
    }
    let identity = identity();
    let tab = Tab::start(&host, &identity, first);
    let attached = "attach 1a2b3c4d".to_owned();
    tab.until(|_| host.starts().contains(&attached));
    assert!(!host.starts().iter().any(|line| line.contains("--resume")));
    tab.close(&identity);
}

#[test]
fn a_confirmed_session_is_deleted_beside_browsing() {
    let host = Host::new(&["claude"]);
    let codex = host.home.join("bin/codex");
    fs::write(
        &codex,
        "#!/bin/sh\necho \"$*\" >> \"$HOME/starts\"\nwhile [ ! -e \"$HOME/go\" ]; do sleep 0.05; done\n",
    )
    .unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o755)).unwrap();
    // Asked whether the session runs, which it does not.
    fs::write(
        host.home.join("bin/claude"),
        "#!/bin/sh\necho \"$*\" >> \"$HOME/starts\"\necho '[]'\n",
    )
    .unwrap();
    let project = host.home.join(".claude/projects/project");
    fs::create_dir_all(&project).unwrap();
    let conversation = project.join(format!("{SESSION}.jsonl"));
    fs::write(&conversation, "{}\n").unwrap();
    let delete = |program| BrowseOperation::BrowseSessionDelete {
        program,
        id: SESSION.to_owned(),
        start: DeletionStart::Inactive,
    };
    let deleted = |reply: BrowseEnvelope| match reply.operation {
        BrowseOperation::BrowseSessionDeleted {
            program,
            id,
            outcome,
        } => {
            assert_eq!(id, SESSION);
            (program, outcome)
        }
        _ => panic!("the end of a deletion"),
    };

    let mut grant = Grant::open(&host);
    let slow = grant.send(delete(SessionProgram::Codex));
    let second = grant.send(delete(SessionProgram::Claude));
    let refused = grant.reply();
    assert_eq!(refused.request_id, second, "one deletion at a time");
    assert!(matches!(refused.operation, BrowseOperation::Error { .. }));
    assert!(conversation.exists());
    let path = remote(&host.work);
    let listing = grant.send(BrowseOperation::BrowseList { path });
    assert_eq!(grant.reply().request_id, listing, "held up");
    fs::write(host.home.join("go"), "").unwrap();
    let reply = grant.reply();
    assert_eq!(reply.request_id, slow);
    assert_eq!(
        deleted(reply),
        (SessionProgram::Codex, SessionDeletion::Deleted)
    );
    assert_eq!(host.starts(), [format!("delete --force {SESSION}")]);

    grant.send(delete(SessionProgram::Claude));
    assert_eq!(
        deleted(grant.reply()),
        (SessionProgram::Claude, SessionDeletion::Deleted)
    );
    assert!(!conversation.exists());
    grant.send(delete(SessionProgram::Grok));
    assert_eq!(
        deleted(grant.reply()),
        (SessionProgram::Grok, SessionDeletion::ProgramMissing)
    );
    let runs = [&format!("delete --force {SESSION}"), "agents --json"];
    assert_eq!(host.starts(), runs, "claude was only asked");
}

#[test]
fn a_running_deletion_outlives_its_grant() {
    for close in [true, false] {
        let host = Host::new(&[]);
        let codex = host.home.join("bin/codex");
        fs::write(
            &codex,
            "#!/bin/sh\n: > \"$HOME/begun\"\nwhile [ ! -e \"$HOME/go\" ]; do sleep 0.05; done\necho end >> \"$HOME/starts\"\n",
        )
        .unwrap();
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o755)).unwrap();
        let mut grant = Grant::open(&host);
        grant.send(BrowseOperation::BrowseSessionDelete {
            program: SessionProgram::Codex,
            id: SESSION.to_owned(),
            start: DeletionStart::Inactive,
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !host.home.join("begun").exists() {
            assert!(std::time::Instant::now() < deadline, "it starts");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if close {
            grant.send(BrowseOperation::BrowseClose);
            assert_eq!(grant.reply().operation, BrowseOperation::BrowseClosed);
        }
        let Grant {
            mut child,
            stdin,
            stdout,
            ..
        } = grant;
        drop((stdin, stdout));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none(), "it left the deletion");
        fs::write(host.home.join("go"), "").unwrap();
        while child.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "it ends");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(host.starts(), ["end"]);
    }
}
