//! Recent sessions through the real companion: listing and checking in the
//! browse grant, and resuming in a tab. Programs are stand-in scripts and the
//! home is a temporary directory; no real session store is opened.
#![cfg(unix)]

use made_remote::{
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
