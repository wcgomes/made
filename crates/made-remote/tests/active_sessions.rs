//! Which sessions run now (`Active session sources`). Every program is a
//! stand-in, every store, socket and home is a temporary one: no test runs an
//! agent program or opens a real service.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use made_platform::Environment;
use made_remote::sessions::{
    attach_arguments, delete_session, read_active, read_active_within, read_codex_status,
    ActiveList, ActiveSession, ActiveStatus, DeletionStart, DirectoryState, SessionDeletion,
    SessionProgram, SourceFailure, MAX_ACTIVE,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};
use ActiveStatus::{Attention, Idle, Open, Running};
use SessionProgram::{Antigravity, Claude, Codex, Grok, OpenCode};

const ALL: [SessionProgram; 5] = [Antigravity, Claude, Codex, Grok, OpenCode];
/// Planted wherever an answer holds something that must not be taken.
const MARKER: &str = "XMARKERX";
/// Identifiers that must never reach a command line.
const HOSTILE_IDS: [&str; 7] = [
    "--dangerous",
    "-x",
    "a;touch pwned",
    "$(id)",
    "../../x",
    "",
    "a b",
];

struct Host {
    _temp: tempfile::TempDir,
    home: PathBuf,
}

impl Host {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        for folder in ["work", "bin", "answers"] {
            fs::create_dir_all(home.join(folder)).unwrap();
        }
        Self { _temp: temp, home }
    }

    fn environment(&self) -> Environment {
        Environment::from_pairs([
            ("HOME", self.home.as_os_str()),
            ("PATH", "/usr/bin:/bin".as_ref()),
        ])
    }

    fn work(&self) -> String {
        self.home.join("work").to_str().unwrap().to_owned()
    }

    fn program(&self, program: SessionProgram) -> PathBuf {
        self.home.join(format!("bin/{program:?}"))
    }

    /// A stand-in that notes its arguments and folder and then runs `script`.
    /// A child writes it: a descriptor of this process could be open in a
    /// sibling thread's child, and the stand-in would not start.
    fn stand_in(&self, program: SessionProgram, script: &str) {
        let text = format!(
            "#!/bin/sh\necho \"$*\" >> \"$HOME/runs\"\n[ -t 0 ] && exit 3\ncat\n{script}\n"
        );
        let mut writer = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
            .arg(self.program(program))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = writer.stdin.take().unwrap();
        input.write_all(text.as_bytes()).unwrap();
        drop(input);
        assert!(writer.wait().unwrap().success());
    }

    /// Claude Code that lists `entries`.
    fn claude(&self, entries: &Value) {
        fs::write(self.home.join("answers/agents"), entries.to_string()).unwrap();
        self.stand_in(
            Claude,
            "[ \"$*\" = 'agents --json' ] && exec cat answers/agents; exit 2",
        );
    }

    /// OpenCode with a service that gives each of `answers` for its path, and
    /// nothing for another path.
    fn opencode(&self, answers: &[(&str, Value)]) {
        for (path, answer) in answers {
            let name = path.replace('/', "_");
            fs::write(self.home.join("answers").join(name), answer.to_string()).unwrap();
        }
        self.stand_in(
            OpenCode,
            "[ \"$*\" = 'service status' ] && exec echo http://127.0.0.1:4096\n\
             [ \"$1 $2\" = 'api get' ] && exec cat \"answers/$(echo \"$3\" | tr / _)\"\nexit 2",
        );
    }

    fn runs(&self) -> Vec<String> {
        let runs = fs::read_to_string(self.home.join("runs")).unwrap_or_default();
        runs.lines().map(str::to_owned).collect()
    }

    fn grok(&self, rows: &Value, log: &str) {
        let root = self.home.join(".grok");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("active_sessions.json"), rows.to_string()).unwrap();
        fs::write(root.join("made-grok-status.jsonl"), log).unwrap();
    }

    fn presence(&self) -> PathBuf {
        self.home.join(".gemini/antigravity-cli/presence")
    }

    /// The marker of conversation `id`, locked while the file lives.
    fn marker(&self, id: &str) -> File {
        fs::create_dir_all(self.presence()).unwrap();
        let marker = File::create(self.presence().join(format!("{id}.lock"))).unwrap();
        marker.lock().unwrap();
        marker
    }

    fn antigravity(&self) -> Connection {
        let root = self.home.join(".gemini/antigravity-cli");
        fs::create_dir_all(&root).unwrap();
        let store = Connection::open(root.join("conversation_summaries.db")).unwrap();
        store
            .execute_batch(
                "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY,
                 title TEXT, preview TEXT, workspace_uris TEXT, last_modified_time DATETIME,
                 parent_conversation_id TEXT DEFAULT '', killed NUMERIC DEFAULT 0, status TEXT)",
            )
            .unwrap();
        store
    }

    fn conversation(&self, store: &Connection, id: &str, status: &str, parent: &str) {
        let uri = url::Url::from_file_path(self.work()).unwrap().to_string();
        let row = [id, &json!([uri]).to_string(), parent, status];
        store
            .execute(
                "INSERT INTO conversation_summaries VALUES
                 (?1, 'Antigravity title', '', ?2, '2026-01-01T00:00:00Z', ?3, 0, ?4)",
                row,
            )
            .unwrap();
    }

    fn sources(&self, programs: &[SessionProgram]) -> Vec<(SessionProgram, PathBuf)> {
        let source = |program: &SessionProgram| (*program, self.program(*program));
        programs.iter().map(source).collect()
    }

    fn read(&self, programs: &[SessionProgram]) -> ActiveList {
        let list = read_active(&self.sources(programs), &self.environment());
        assert!(list.is_valid());
        list
    }

    /// The sessions of a program whose question must succeed.
    fn sessions(&self, program: SessionProgram) -> Vec<ActiveSession> {
        let list = self.read(&[program]);
        assert_eq!(list.failures, []);
        list.sessions
    }

    /// Each session of `program` with its status, by identifier.
    fn statuses(&self, program: SessionProgram) -> Vec<(String, ActiveStatus)> {
        let sessions = self.sessions(program).into_iter();
        let mut statuses: Vec<_> = sessions.map(|each| (each.id, each.status)).collect();
        statuses.sort();
        statuses
    }

    fn failure(&self, program: SessionProgram) -> SourceFailure {
        let list = self.read(&[program]);
        assert_eq!(list.sessions, []);
        assert_eq!(list.failures.len(), 1, "{program:?} did not fail");
        list.failures[0].1
    }

    fn delete(&self, program: SessionProgram, id: &str, start: DeletionStart) -> SessionDeletion {
        let executable = self.program(program);
        delete_session(program, id, start, Some(&executable), &self.environment())
    }
}

fn live() -> u32 {
    std::process::id()
}

/// The identifier of a process that has ended.
fn dead() -> u32 {
    let mut child = Command::new("/bin/sh").args(["-c", ":"]).spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

fn uuid(number: usize) -> String {
    format!("00000000-0000-4000-8000-{number:012}")
}

fn pairs(expected: &[(&str, ActiveStatus)]) -> Vec<(String, ActiveStatus)> {
    let pair = |(id, status): &(&str, ActiveStatus)| ((*id).to_owned(), *status);
    expected.iter().map(pair).collect()
}

#[test]
fn codex_tab_reads_only_its_thread_status() {
    let host = Host::new();
    let server = CodexServer::serve(&host, |method, params| match method {
        "initialize" => Some(json!({"userAgent": MARKER})),
        "thread/read" => {
            assert_eq!(params["includeTurns"], false);
            let requested = params["threadId"].as_str()?;
            let (id, status) = if requested == uuid(1) {
                (uuid(1), json!({"type": "active"}))
            } else if requested == uuid(2) {
                (uuid(2), json!({"type": "idle"}))
            } else {
                (uuid(1), json!({"type": "active"}))
            };
            Some(json!({"thread": {"id": id, "status": status}}))
        }
        _ => None,
    });
    let env = host.environment();
    assert_eq!(read_codex_status(&uuid(1), &env), Some(Running));
    assert_eq!(read_codex_status(&uuid(2), &env), Some(Idle));
    assert_eq!(read_codex_status(&uuid(3), &env), None);
    assert_eq!(
        server.asked(),
        ["initialize", "initialized", "thread/read"].repeat(3)
    );
}

/// A stand-in for Codex's local server.
struct CodexServer {
    /// A short path: a socket's name has few bytes.
    folder: tempfile::TempDir,
    asked: Arc<Mutex<Vec<String>>>,
}

impl CodexServer {
    /// Serves `threads`, of which `listed` are in its list, behind a link in
    /// the program's folder.
    fn start(host: &Host, threads: Vec<Value>, listed: usize) -> Self {
        Self::serve(host, move |method, params| match method {
            "initialize" => Some(json!({"userAgent": MARKER})),
            "thread/loaded/list" => {
                let ids: Vec<_> = threads.iter().map(|thread| &thread["id"]).collect();
                Some(json!({"data": ids, "nextCursor": null}))
            }
            "thread/list" => Some(json!({"data": threads[..listed], "nextCursor": null})),
            "thread/read" => threads
                .iter()
                .find(|thread| thread["id"] == params["threadId"])
                .map(|thread| json!({"thread": thread})),
            _ => None,
        })
    }

    fn serve(host: &Host, answer: impl Fn(&str, &Value) -> Option<Value> + Send + 'static) -> Self {
        Self::serve_with(host, -32601, answer)
    }

    /// One that gives the error `code` where `answer` has none.
    fn serve_with(
        host: &Host,
        code: i64,
        answer: impl Fn(&str, &Value) -> Option<Value> + Send + 'static,
    ) -> Self {
        let (server, listener) = Self::bind(host);
        let asked = server.asked.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                converse(
                    tungstenite::accept(stream.unwrap()).unwrap(),
                    &asked,
                    code,
                    &answer,
                );
            }
        });
        server
    }

    fn bind(host: &Host) -> (Self, UnixListener) {
        let folder = tempfile::tempdir_in("/tmp").unwrap();
        let socket = folder.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        let control = host.home.join(".codex/app-server-control");
        fs::create_dir_all(&control).unwrap();
        symlink(socket, control.join("app-server-control.sock")).unwrap();
        let asked = Arc::default();
        (Self { folder, asked }, listener)
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// Answer one client, with other messages before each answer.
fn converse(
    mut socket: WebSocket<UnixStream>,
    asked: &Mutex<Vec<String>>,
    code: i64,
    answer: &impl Fn(&str, &Value) -> Option<Value>,
) {
    while let Ok(message) = socket.read() {
        let Message::Text(text) = message else {
            continue;
        };
        let request: Value = serde_json::from_str(&text).unwrap();
        let method = request["method"].as_str().unwrap();
        asked.lock().unwrap().push(method.to_owned());
        if method == "initialized" {
            assert!(request.get("id").is_none(), "a notification");
            continue;
        }
        let reply = match answer(method, &request["params"]) {
            Some(result) => json!({"id": request["id"], "result": result}),
            None => json!({"id": request["id"], "error": {"code": code, "message": MARKER}}),
        };
        for message in [
            json!({"method": "thread/status/changed", "params": {"text": MARKER}}),
            // The server's own request, with a number the client also uses.
            json!({"id": request["id"], "method": "item/approval", "params": {}}),
            json!({"id": 99, "result": {"data": ["other"]}}),
            reply,
        ] {
            if socket.send(Message::text(message.to_string())).is_err() {
                return;
            }
        }
    }
}

// What each program's words mean.

#[test]
fn claude_sessions_have_the_status_of_the_listing() {
    let host = Host::new();
    let cases = [
        ("busy", "working", Running),
        ("waiting", "working", Attention),
        ("busy", "blocked", Attention),
        ("idle", "done", Idle),
        ("", "working", Running),
        ("", "blocked", Attention),
        ("new-word", "", Open),
    ];
    let mut entries: Vec<_> = cases
        .iter()
        .enumerate()
        .map(|(at, (status, state, _))| {
            json!({"sessionId": uuid(at), "kind": "background", "id": format!("0a1b2c3{at}"),
                   "pid": live(), "status": status, "state": state, "cwd": host.work(),
                   "name": "Claude title", "startedAt": 1_767_225_600_000_i64 + at as i64,
                   "waitingFor": MARKER})
        })
        .collect();
    // These have ended, whatever they say.
    for (at, state) in ["done", "failed", "stopped", "working"].iter().enumerate() {
        entries.push(json!({"sessionId": uuid(50 + at), "kind": "background", "state": state}));
    }
    entries.push(
        json!({"sessionId": uuid(60), "kind": "interactive", "pid": dead(),
                        "status": "busy"}),
    );
    // And these are not the user's own sessions.
    entries.push(json!({"sessionId": uuid(61), "kind": "subagent", "pid": live()}));
    entries.push(json!("damaged"));
    host.claude(&Value::from(entries));

    let sessions = host.sessions(Claude);
    let mut statuses = vec![None; cases.len()];
    for session in &sessions {
        let at: usize = session.id[24..].parse().unwrap();
        statuses[at] = Some(session.status);
        assert_eq!(session.attach.as_deref(), Some(&*format!("0a1b2c3{at}")));
        assert!(session.background);
        assert_eq!(session.title.as_deref(), Some("Claude title"));
        assert_eq!(session.directory, Some(host.work()));
        assert_eq!(session.directory_state, Some(DirectoryState::Ready));
        assert_eq!(session.since_ms, Some(1_767_225_600_000 + at as i64));
    }
    let expected: Vec<_> = cases.iter().map(|case| Some(case.2)).collect();
    assert_eq!(statuses, expected);
    // The most urgent first, then the latest.
    let order: Vec<_> = sessions.iter().map(|each| &each.id[35..]).collect();
    assert_eq!(order, ["5", "2", "1", "4", "0", "3", "6"]);
    assert_eq!(host.runs(), ["agents --json"]);
}

#[test]
fn an_interactive_claude_session_cannot_be_attached_or_stopped() {
    let host = Host::new();
    let work = host.work();
    let entry = |kind: &str, status: &str, id: Value| {
        json!({"sessionId": uuid(1), "kind": kind, "pid": live(), "status": status, "id": id,
               "cwd": work, "startedAt": "2026-01-01T00:00:00Z"})
    };
    host.claude(&json!([entry("interactive", "waiting", json!("0a1b2c3d"))]));
    let [session] = &host.sessions(Claude)[..] else {
        panic!("one session");
    };
    assert_eq!((&session.attach, session.background), (&None, false));
    assert_eq!(session.since_ms, Some(1_767_225_600_000));

    // Listed twice, the one Made can stop is shown.
    host.claude(&json!([
        entry("interactive", "waiting", Value::Null),
        entry("background", "busy", json!("0a1b2c3d")),
    ]));
    let [session] = &host.sessions(Claude)[..] else {
        panic!("one session");
    };
    assert!(session.background);
    assert_eq!(session.status, Running);

    // Without the listing's own short name there is nothing to stop it by.
    for id in ["", "--all", "0a1b2c3", "0a1b2c3dd", "zzzzzzzz"] {
        host.claude(&json!([entry("background", "busy", json!(id))]));
        let [session] = &host.sessions(Claude)[..] else {
            panic!("one session");
        };
        assert_eq!((&session.attach, session.background), (&None, false));
    }
}

#[test]
fn opencode_sessions_run_and_wait_for_the_user() {
    let host = Host::new();
    let running = json!({"type": "running"});
    host.opencode(&[
        (
            "/api/session/active",
            json!({"data": {"ses_run": running, "ses_ask": running, "ses_allow": running,
                            "ses_new": {"type": "new-word"}, "--all": running, "a/b": running}}),
        ),
        ("/api/session/ses_run/permission", json!({"data": []})),
        ("/api/session/ses_run/form", json!({"data": []})),
        (
            "/api/session/ses_ask/form",
            json!({"data": [{"text": MARKER}]}),
        ),
        (
            "/api/session/ses_allow/permission",
            json!({"data": [{"id": "p"}]}),
        ),
    ]);
    let expected = [
        ("ses_allow", Attention),
        ("ses_ask", Attention),
        ("ses_new", Open),
        ("ses_run", Running),
    ];
    assert_eq!(host.statuses(OpenCode), pairs(&expected));
    for session in host.sessions(OpenCode) {
        assert_eq!(session.attach.as_ref(), Some(&session.id));
        assert!(session.background);
        assert_eq!((session.title, session.directory), (None, None));
    }
    let runs = host.runs();
    assert_eq!(
        &runs[..2],
        ["service status", "api get /api/session/active"]
    );
    let known = |run: &String| expected.iter().any(|(id, _)| run.contains(id));
    assert!(runs.iter().all(|run| known(run) || runs[..2].contains(run)));
}

#[test]
fn codex_threads_have_the_status_of_the_server() {
    let host = Host::new();
    let thread = |at: usize, status: Value, source: Value| {
        json!({"id": uuid(at), "status": status, "source": source, "cwd": host.work(),
               "preview": "First prompt", "createdAt": 1_767_225_600, "updatedAt": 1_767_225_660,
               "turns": [MARKER]})
    };
    let active = |flags: Value| json!({"type": "active", "activeFlags": flags});
    let cli = || json!("cli");
    let mut named = thread(4, active(json!([])), cli());
    named["name"] = json!("Codex title");
    let threads = vec![
        thread(0, json!({"type": "idle"}), cli()),
        thread(1, active(json!(["waitingOnApproval"])), cli()),
        thread(2, active(json!(["waitingOnUserInput"])), json!("vscode")),
        thread(3, json!({"type": "systemError"}), cli()),
        named,
        thread(5, json!({"type": "notLoaded"}), cli()),
        thread(6, active(json!([])), json!({"subAgent": "review"})),
        thread(7, active(json!([])), json!("subAgentReview")),
        // From here on not in the list, which has the user's own alone.
        thread(8, active(json!([])), json!("exec")),
        thread(9, json!({"type": "new-word"}), json!("appServer")),
    ];
    let server = CodexServer::start(&host, threads, 8);
    let ids: Vec<_> = (0..10).map(uuid).collect();
    let expected = [
        (&*ids[0], Idle),
        (&*ids[1], Attention),
        (&*ids[2], Attention),
        (&*ids[3], Attention),
        (&*ids[4], Running),
        (&*ids[8], Running),
        (&*ids[9], Open),
    ];
    assert_eq!(host.statuses(Codex), pairs(&expected));
    let mut asked = server.asked();
    assert_eq!(asked.len(), 6);
    asked.dedup();
    let methods = [
        "initialize",
        "initialized",
        "thread/loaded/list",
        "thread/list",
        "thread/read",
    ];
    assert_eq!(asked, methods);
    for session in host.sessions(Codex) {
        let titled = session.id == ids[4];
        let title = if titled {
            "Codex title"
        } else {
            "First prompt"
        };
        assert_eq!(session.title.as_deref(), Some(title));
        assert_eq!(session.attach.as_ref(), Some(&session.id));
        assert!(session.background);
        assert_eq!(session.directory, Some(host.work()));
        assert_eq!(session.since_ms, Some(1_767_225_660_000));
    }
    assert_eq!(host.runs(), [""; 0], "only its server is asked");
}

#[test]
fn a_codex_thread_in_which_nothing_was_said_is_not_active() {
    let host = Host::new();
    let thread = |at: usize, preview: &str, status: &str| {
        json!({"id": uuid(at), "status": {"type": status}, "source": "appServer",
               "cwd": host.work(), "preview": preview})
    };
    let threads = vec![
        thread(0, "", "idle"),
        thread(1, "First prompt", "idle"),
        // Its first answer runs before the server knows what was asked.
        thread(2, "", "active"),
        thread(3, "", "idle"),
    ];
    let _server = CodexServer::start(&host, threads, 3);
    let ids = [uuid(1), uuid(2)];
    let expected = [(&*ids[0], Idle), (&*ids[1], Running)];
    assert_eq!(host.statuses(Codex), pairs(&expected));
}

#[test]
fn grok_sessions_have_the_status_their_process_reported() {
    let host = Host::new();
    let (live, dead) = (live(), dead());
    let row = |id: &str, pid: u32| {
        json!({"session_id": id, "pid": pid, "cwd": host.work(),
               "opened_at": "2026-01-01T00:00:00Z", "prompt": MARKER})
    };
    let line = |id: &str, pid: u32, event: &str, status: &str| {
        let line = json!({"sessionId": id, "pid": pid, "event": event, "status": status,
                          "cwd": "/"});
        format!("{line}\n")
    };
    let log = [
        line("works", live, "stop", "idle"),
        line("works", live, "user_prompt_submit", "working"),
        line("waits", live, "notification", "attention"),
        line("failed", live, "stop_failure", "error"),
        line("rests", live, "stop", "idle"),
        // An earlier process of the session said this.
        line("reopened", dead, "user_prompt_submit", "working"),
        line("ended", live, "session_end", "idle"),
        "{\"sessionId\":\"quiet\",\"event\":\"stop\",\"status\":\"idle\"}\n".to_owned(),
        // Cut while it was written.
        line("rests", live, "user_prompt_submit", "working")
            .trim_end()
            .to_owned(),
    ];
    let ids = [
        "works", "waits", "failed", "rests", "reopened", "ended", "quiet",
    ];
    let mut rows: Vec<_> = ids.iter().map(|id| row(id, live)).collect();
    rows.push(row("gone", dead));
    rows.push(row("zero", 0));
    host.grok(&Value::from(rows), &log.concat());
    let expected = [
        ("failed", Attention),
        ("quiet", Open),
        ("reopened", Open),
        ("rests", Idle),
        ("waits", Attention),
        ("works", Running),
    ];
    assert_eq!(host.statuses(Grok), pairs(&expected));
    let session = &host.sessions(Grok)[0];
    assert_eq!((&session.attach, session.background), (&None, false));
    assert_eq!(session.directory, Some(host.work()));
    assert_eq!(session.since_ms, Some(1_767_225_600_000));

    // Without the plugin nothing tells what they do.
    fs::remove_file(host.home.join(".grok/made-grok-status.jsonl")).unwrap();
    let statuses = host.statuses(Grok);
    assert_eq!(statuses.len(), 7);
    assert!(statuses.iter().all(|(_, status)| *status == Open));
}

#[test]
fn a_grok_subagent_is_not_listed_and_a_run_without_a_screen_is() {
    let host = Host::new();
    let kinds = [
        ("sub", "subagent"),
        ("again", "subagent_resume"),
        ("run", "headless"),
    ];
    for (id, kind) in kinds {
        let folder = host.home.join(".grok/sessions/project").join(id);
        fs::create_dir_all(&folder).unwrap();
        let summary = json!({"info": {"id": id, "cwd": host.work()}, "session_kind": kind});
        fs::write(folder.join("summary.json"), summary.to_string()).unwrap();
    }
    let rows = ["sub", "again", "run", "new"].map(|id| {
        json!({"session_id": id, "pid": live(), "cwd": host.work(),
               "opened_at": "2026-01-01T00:00:00Z"})
    });
    host.grok(&json!(rows), "");
    assert_eq!(host.statuses(Grok), pairs(&[("new", Open), ("run", Open)]));
}

#[test]
fn only_the_end_of_a_long_grok_log_is_read() {
    let host = Host::new();
    let line = |status: &str| {
        format!(
            "{{\"sessionId\":\"s\",\"pid\":{},\"event\":\"stop\",\"status\":\"{status}\"}}\n",
            live()
        )
    };
    let rows = json!([{"session_id": "s", "pid": live(), "cwd": host.work(), "opened_at": ""}]);
    let filler = format!("{}\n", "x".repeat(300 * 1024));
    host.grok(&rows, &(line("attention") + &filler));
    assert_eq!(host.statuses(Grok), pairs(&[("s", Open)]));
    host.grok(&rows, &(line("attention") + &filler + &line("idle")));
    assert_eq!(host.statuses(Grok), pairs(&[("s", Idle)]));
}

#[test]
fn antigravity_conversations_count_while_their_marker_is_locked() {
    let host = Host::new();
    let store = host.antigravity();
    let running = "CASCADE_RUN_STATUS_RUNNING";
    for (id, status, parent) in [
        ("runs", running, ""),
        ("rests", "CASCADE_RUN_STATUS_IDLE", ""),
        ("other", "NEW_WORD", ""),
        ("child", running, "runs"),
        ("stale", running, ""),
        ("unmarked", running, ""),
    ] {
        host.conversation(&store, id, status, parent);
    }
    drop(store);
    let mut held: Vec<_> = ["runs", "rests", "other", "child", "unsaved"]
        .iter()
        .map(|id| host.marker(id))
        .collect();
    // The process that had this one open has ended.
    host.marker("stale").unlock().unwrap();
    fs::write(host.presence().join("-x.lock"), "").unwrap();
    let expected = [
        ("other", Open),
        ("rests", Idle),
        ("runs", Running),
        ("unsaved", Open),
    ];
    assert_eq!(host.statuses(Antigravity), pairs(&expected));
    let sessions = host.sessions(Antigravity);
    let session = sessions.iter().find(|each| each.id == "runs").unwrap();
    assert_eq!((&session.attach, session.background), (&None, false));
    assert_eq!(session.title.as_deref(), Some("Antigravity title"));
    assert_eq!(session.directory, Some(host.work()));

    // One without a folder is no damaged one.
    let alone = Host::new();
    let store = alone.antigravity();
    alone.conversation(&store, "bare", running, "");
    store
        .execute(
            "UPDATE conversation_summaries SET workspace_uris = NULL",
            [],
        )
        .unwrap();
    let _bare = alone.marker("bare");
    assert_eq!(alone.statuses(Antigravity), pairs(&[("bare", Running)]));

    // Asking took no lock, so its owner can take it again at once.
    let marker = held.remove(0);
    marker.unlock().unwrap();
    let ids: Vec<_> = host
        .statuses(Antigravity)
        .into_iter()
        .map(|each| each.0)
        .collect();
    assert_eq!(ids, ["other", "rests", "unsaved"]);
    marker.try_lock().unwrap();
}

// What is no failure, and what is.

#[test]
fn a_program_that_is_off_or_refuses_has_no_active_sessions() {
    let host = Host::new();
    host.stand_in(Claude, "echo 'unknown option --json' >&2; exit 1");
    host.stand_in(OpenCode, "[ \"$*\" = 'service status' ] && echo stopped");
    host.stand_in(Codex, "exit 1");
    let list = host.read(&ALL);
    assert_eq!((list.sessions, list.failures), (vec![], vec![]));
    let runs: BTreeSet<_> = host.runs().into_iter().collect();
    let expected = ["agents --json", "service status"].map(str::to_owned);
    assert_eq!(runs, BTreeSet::from(expected), "nothing was started");

    // A service that refuses the question, or goes away before it.
    host.stand_in(
        OpenCode,
        "[ \"$1\" = service ] && exec echo http://[::1]:1; exit 1",
    );
    assert_eq!(host.sessions(OpenCode), []);
    // Codex left its socket behind.
    let (server, listener) = CodexServer::bind(&host);
    drop(listener);
    // A sibling thread's child can hold it a moment longer.
    while UnixStream::connect(server.folder.path().join("s")).is_ok() {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(host.sessions(Codex), []);
    drop(server.folder);
    assert_eq!(host.sessions(Codex), []);
}

#[test]
fn a_codex_server_that_refuses_a_question_is_no_failure() {
    for refused in ["initialize", "thread/loaded/list"] {
        let host = Host::new();
        let _server = CodexServer::serve(&host, move |method, _| {
            (method != refused).then(|| json!({"data": [uuid(1)]}))
        });
        assert_eq!(host.sessions(Codex), []);
    }
    // One that tells only which threads it has, or fails to tell more.
    for code in [-32601, -32603] {
        let host = Host::new();
        let _server = CodexServer::serve_with(&host, code, |method, _| {
            (!method.starts_with("thread/") || method == "thread/loaded/list")
                .then(|| json!({"data": [uuid(1), "--all"]}))
        });
        assert_eq!(host.statuses(Codex), pairs(&[(&uuid(1), Open)]));
    }
}

/// It said nothing about what runs, so nothing is deleted on its word.
#[test]
fn a_listing_that_crashes_is_a_failure_and_blocks_the_deletion() {
    let host = Host::new();
    let id = uuid(1);
    let transcript = host.home.join(format!(".claude/projects/p/{id}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "{}\n").unwrap();
    for signal in ["KILL", "SEGV", "TERM"] {
        host.stand_in(Claude, &format!("kill -{signal} $$; sleep 5"));
        assert_eq!(host.failure(Claude), SourceFailure::Unreadable, "{signal}");
        for start in [DeletionStart::Inactive, DeletionStart::TabClosed] {
            let outcome = host.delete(Claude, &id, start);
            assert_eq!(outcome, SessionDeletion::NotStopped, "{signal}");
            assert!(transcript.exists());
        }
    }
}

#[test]
fn a_codex_server_in_trouble_is_a_failure() {
    let host = Host::new();
    let _server = CodexServer::serve_with(&host, -32603, |method, _| {
        (method == "initialize").then(|| json!({}))
    });
    assert_eq!(host.failure(Codex), SourceFailure::Unreadable);
}

#[test]
fn an_answer_that_is_not_understood_fails_that_program_alone() {
    let host = Host::new();
    let session = json!({"sessionId": uuid(1), "kind": "interactive", "pid": live()});
    host.claude(&json!([session]));
    host.stand_in(OpenCode, "echo something else");
    let list = host.read(&[OpenCode, Claude]);
    assert_eq!(list.sessions.len(), 1);
    let failures = [(OpenCode, SourceFailure::UnrecognizedFormat)];
    assert_eq!(list.failures, failures);
    assert_eq!(host.runs().len(), 2, "its service is not asked");

    host.opencode(&[("/api/session/active", json!({"sessions": []}))]);
    assert_eq!(host.failure(OpenCode), SourceFailure::UnrecognizedFormat);
    for answer in [json!({"agents": []}), json!([{"session": "x"}]), json!("")] {
        host.claude(&answer);
        assert_eq!(host.failure(Claude), SourceFailure::UnrecognizedFormat);
    }
    host.stand_in(Claude, "yes '[' | head -c 3000000");
    assert_eq!(host.failure(Claude), SourceFailure::Unreadable);
    // One that goes on without its output, which is cut.
    host.stand_in(Claude, "yes '[' | head -c 3000000; exit 0");
    assert_eq!(host.failure(Claude), SourceFailure::UnrecognizedFormat);
    fs::remove_file(host.program(Claude)).unwrap();
    assert_eq!(host.failure(Claude), SourceFailure::Unreadable);
    host.grok(&json!([{"other": "x"}]), "");
    assert_eq!(host.failure(Grok), SourceFailure::UnrecognizedFormat);
    host.grok(&json!([]), "");
    assert_eq!(host.sessions(Grok), []);

    // A conversation is open and its state cannot be read.
    let _marker = host.marker("open");
    let store = host
        .home
        .join(".gemini/antigravity-cli/conversation_summaries.db");
    fs::write(
        store,
        "not a database, and long enough to be looked at".repeat(9),
    )
    .unwrap();
    assert_eq!(host.failure(Antigravity), SourceFailure::UnrecognizedFormat);
}

#[test]
fn a_codex_server_that_floods_or_says_nonsense_fails() {
    let host = Host::new();
    let _server = CodexServer::serve(&host, |_, _| Some(json!("x".repeat(9 * 1024 * 1024))));
    assert_eq!(host.failure(Codex), SourceFailure::Unreadable);
    let host = Host::new();
    let _server = CodexServer::serve(&host, |_, _| Some(json!({"list": []})));
    assert_eq!(host.failure(Codex), SourceFailure::UnrecognizedFormat);
}

#[test]
fn a_program_that_hangs_times_out_and_holds_up_no_other() {
    let host = Host::new();
    host.stand_in(Claude, "exec sleep 60");
    // This server takes the connection and never speaks.
    let (_server, _listener) = CodexServer::bind(&host);
    let rows = json!([{"session_id": "s", "pid": live(), "cwd": host.work(), "opened_at": ""}]);
    host.grok(&rows, "");
    let _marker = host.marker("open");
    let started = Instant::now();
    let limit = Duration::from_millis(1500);
    let list = read_active_within(&host.sources(&ALL[..4]), &host.environment(), limit);
    assert!(started.elapsed() < Duration::from_secs(4));
    let ids: Vec<_> = list.sessions.iter().map(|each| &*each.id).collect();
    assert_eq!(ids, ["open", "s"]);
    let failures = [Claude, Codex].map(|program| (program, SourceFailure::TimedOut));
    assert_eq!(list.failures, failures);
}

#[test]
fn a_program_is_asked_one_question_at_a_time() {
    let host = Host::new();
    host.stand_in(
        Claude,
        "mkdir asking || { touch overlap; exit 1; }\nsleep 0.1\nrmdir asking\necho '[]'",
    );
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| assert_eq!(host.sessions(Claude), []));
        }
    });
    assert_eq!(host.runs().len(), 4);
    assert!(!host.home.join("overlap").exists());
}

// Untrusted text and bounds.

#[test]
fn hostile_identifiers_titles_and_folders_are_dropped_or_cleaned() {
    let host = Host::new();
    let entry = |id: &str, name: &str, cwd: &str| {
        json!({"sessionId": id, "kind": "interactive", "pid": live(), "status": "idle",
               "name": name, "cwd": cwd})
    };
    let long = "x".repeat(5000);
    let mut entries: Vec<_> = HOSTILE_IDS
        .iter()
        .map(|id| entry(id, "title", "/"))
        .collect();
    let work = host.work();
    entries.push(entry(&uuid(1), "a\u{1b}[31m\n\u{202e}b", "relative"));
    entries.push(entry(&uuid(2), &long, &format!("{work}/../..")));
    entries.push(entry(&uuid(3), " \u{200b} ", &format!("/{long}")));
    entries.push(entry(&uuid(4), "ok", &format!("{work}//gone/")));
    host.claude(&Value::from(entries));
    let mut sessions = host.sessions(Claude);
    sessions.sort_by(|a, b| a.id.cmp(&b.id));
    let [one, two, three, four] = &sessions[..] else {
        panic!("four sessions");
    };
    assert_eq!(one.title.as_deref(), Some("a [31m b"));
    assert_eq!(two.title.as_ref().unwrap().chars().count(), 1000);
    assert_eq!(three.title, None);
    for session in [one, two, three] {
        assert_eq!((&session.directory, session.directory_state), (&None, None));
    }
    assert_eq!(four.directory, Some(format!("{work}/gone")));
    assert_eq!(four.directory_state, Some(DirectoryState::Missing));

    // Nothing of the user's, and no unknown field, shows in a debug print.
    let list = host.read(&[Claude]);
    let printed = format!("{list:?}");
    assert!(!printed.contains("31m") && !printed.contains(&work) && !printed.contains(&uuid(1)));
    // What crosses a trust boundary is checked again.
    let changed = |change: &dyn Fn(&mut ActiveSession)| {
        let mut list = list.clone();
        change(&mut list.sessions[0]);
        list.is_valid()
    };
    assert!(changed(&|_| {}));
    assert!(!changed(&|each| each.id = "--x".to_owned()));
    assert!(!changed(&|each| each.attach = Some("--x".to_owned())));
    assert!(!changed(&|each| each.title = Some("a\nb".to_owned())));
    assert!(!changed(&|each| each.title = Some(String::new())));
    assert!(!changed(&|each| {
        each.directory = Some("relative".to_owned());
        each.directory_state = Some(DirectoryState::Ready);
    }));
    assert!(!changed(&|each| {
        each.directory = None;
        each.directory_state = Some(DirectoryState::Ready);
    }));
}

#[test]
fn at_most_a_hundred_sessions_the_most_urgent_ones() {
    let host = Host::new();
    let entries = (0..3000).map(|at| {
        let status = if at == 7 { "waiting" } else { "idle" };
        json!({"sessionId": uuid(at), "kind": "interactive", "pid": live(), "status": status,
               "startedAt": 1_767_225_600_000_i64 + at as i64})
    });
    host.claude(&entries.collect());
    let rows = (0..10)
        .map(|at| json!({"session_id": format!("g{at}"), "pid": live(), "cwd": "/", "opened_at": "2027-01-01T00:00:00Z"}));
    let log = (0..10).map(|at| {
        format!(
            "{{\"sessionId\":\"g{at}\",\"pid\":{},\"event\":\"stop\",\"status\":\"working\"}}\n",
            live()
        )
    });
    host.grok(&rows.collect(), &log.collect::<String>());
    let mut list = host.read(&[Claude, Grok]);
    assert_eq!(list.sessions.len(), MAX_ACTIVE);
    assert_eq!(list.sessions[0].id, uuid(7));
    assert!(list.sessions[1..11].iter().all(|each| each.program == Grok));
    assert_eq!(list.sessions[11].id, uuid(2999));
    list.sessions.push(list.sessions[0].clone());
    assert!(!list.is_valid());
    // Even one that is not shown is known to run.
    let outcome = host.delete(Claude, &uuid(8), DeletionStart::Inactive);
    assert_eq!(outcome, SessionDeletion::Running);
}

#[test]
fn asking_changes_nothing_in_the_stores() {
    let host = Host::new();
    let store = host.antigravity();
    host.conversation(&store, "open", "CASCADE_RUN_STATUS_IDLE", "");
    drop(store);
    let _marker = host.marker("open");
    host.grok(&json!([]), "");
    let snapshot = || {
        let mut found = Vec::new();
        let mut folders = vec![host.home.join(".gemini"), host.home.join(".grok")];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    found.push((fs::read(&path).unwrap(), path));
                }
            }
        }
        found.sort();
        found
    };
    let before = snapshot();
    host.read(&[Antigravity, Grok]);
    assert_eq!(snapshot(), before);
}

#[test]
fn each_program_attaches_in_its_own_way() {
    let arguments = |program, id: &str| {
        let arguments = attach_arguments(program, id)?;
        let words = arguments.iter().map(|word| word.to_str().unwrap());
        Some(words.collect::<Vec<_>>().join(" "))
    };
    let expected = [
        None,
        Some("attach ID"),
        Some("resume ID"),
        None,
        Some("--session ID"),
    ];
    for (program, expected) in ALL.into_iter().zip(expected) {
        assert_eq!(arguments(program, "ID").as_deref(), expected);
        for id in HOSTILE_IDS {
            assert_eq!(arguments(program, id), None, "{id:?}");
        }
    }
}

// Deleting what runs. The rest is beside the code, where limits are short.

#[test]
fn a_session_a_source_reports_is_not_deleted_as_a_recent_one() {
    let host = Host::new();
    let id = uuid(1);
    host.opencode(&[(
        "/api/session/active",
        json!({"data": {(id.clone()): {"type": "running"}}}),
    )]);
    let server = CodexServer::start(&host, vec![json!({"id": id})], 1);
    let rows = json!([{"session_id": id, "pid": live(), "cwd": "/", "opened_at": ""}]);
    host.grok(&rows, "");
    let _marker = host.marker(&id);
    for program in [OpenCode, Codex, Grok, Antigravity] {
        let outcome = host.delete(program, &id, DeletionStart::Inactive);
        assert_eq!(outcome, SessionDeletion::Running, "{program:?}");
    }
    let runs = ["service status", "api get /api/session/active"];
    assert_eq!(host.runs(), runs, "no deletion ran");
    assert!(!server.asked().contains(&"thread/list".to_owned()));

    // Nothing but its own deletion stops a session of a service.
    let outcome = host.delete(Grok, &id, DeletionStart::Background);
    assert_eq!(outcome, SessionDeletion::Running);
    // Another session does not stand in the way.
    host.stand_in(Codex, "exit 0");
    let outcome = host.delete(Codex, &uuid(2), DeletionStart::Inactive);
    assert_eq!(outcome, SessionDeletion::Deleted);
}

#[test]
fn a_stopped_session_needs_its_program_to_be_deleted() {
    let host = Host::new();
    let delete =
        |program, start| delete_session(program, &uuid(1), start, None, &host.environment());
    let missing = SessionDeletion::ProgramMissing;
    assert_eq!(delete(Claude, DeletionStart::Background), missing);
    assert_eq!(delete(Codex, DeletionStart::Background), missing);
    assert_eq!(delete(Codex, DeletionStart::Inactive), missing);
    let stopped = SessionDeletion::StoppedOnly;
    assert_eq!(delete(Codex, DeletionStart::TabClosed), stopped);
}
