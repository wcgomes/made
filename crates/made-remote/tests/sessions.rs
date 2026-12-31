//! The recent session readers (`Session list reading boundary`). Every store
//! is synthetic and lives in a temporary home: no test opens a real store,
//! starts an agent program or uses the network.
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use made_platform::Environment;
use made_remote::sessions::{
    self, codex_turn_in_made, opencode_root_session, read_sessions, read_sessions_with_chats,
    read_sessions_within, DeletionStart, DirectoryState, SessionDeletion, SessionList,
    SessionProgram, SessionRecord, SourceFailure, MAX_SESSIONS, SOURCE_DEADLINE,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use SessionProgram::{Antigravity, Claude, Codex, Grok, OpenCode};

const ALL: [SessionProgram; 5] = [Antigravity, Claude, Codex, Grok, OpenCode];
/// 2026-01-01T00:00:00Z.
const BASE_MS: i64 = 1_767_225_600_000;
const MINUTE_MS: i64 = 60_000;
/// Planted wherever a store holds something the list must never carry.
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

/// RFC 3339 text `minutes` after [`BASE_MS`], within one day.
fn at(minutes: i64) -> String {
    format!("2026-01-01T{:02}:{:02}:00.000Z", minutes / 60, minutes % 60)
}

fn ms(minutes: i64) -> i64 {
    BASE_MS + minutes * MINUTE_MS
}

struct Host {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    variables: Vec<(&'static str, PathBuf)>,
}

impl Host {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let home = root.join("home");
        fs::create_dir_all(home.join("work")).unwrap();
        Self {
            _temp: temp,
            root,
            home,
            variables: Vec::new(),
        }
    }

    fn environment(&self) -> Environment {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        Environment::from_pairs(
            std::iter::once((home, self.home.clone())).chain(self.variables.iter().cloned()),
        )
    }

    /// An existing folder a session can belong to.
    fn work(&self) -> String {
        self.home.join("work").to_str().unwrap().to_owned()
    }

    fn read(&self, programs: &[SessionProgram]) -> SessionList {
        read_sessions(programs, &self.environment())
    }

    /// The records of a program whose read must succeed.
    fn records(&self, program: SessionProgram) -> Vec<SessionRecord> {
        let list = self.read(&[program]);
        assert_eq!(list.failures, []);
        list.records
    }

    fn ids(&self, program: SessionProgram) -> Vec<String> {
        self.records(program)
            .into_iter()
            .map(|record| record.id)
            .collect()
    }

    fn title(&self, program: SessionProgram) -> Option<String> {
        let records = self.records(program);
        assert_eq!(records.len(), 1);
        records[0].title.clone()
    }

    fn failure(&self, program: SessionProgram) -> SourceFailure {
        let list = self.read(&[program]);
        assert_eq!(list.records, []);
        assert_eq!(list.failures.len(), 1, "{program:?} did not fail");
        assert_eq!(list.failures[0].0, program);
        list.failures[0].1
    }

    fn claude_root(&self) -> PathBuf {
        self.home.join(".claude")
    }

    fn claude_file(&self, id: &str) -> PathBuf {
        self.claude_root()
            .join(format!("projects/-work/{id}.jsonl"))
    }

    /// A Claude Code conversation file last changed `minutes` after the base.
    fn claude(&self, id: &str, minutes: i64, lines: &[Value]) {
        write_lines(&self.claude_file(id), minutes, lines);
    }

    fn codex(&self) -> Connection {
        codex_store(&self.home.join(".codex/state_5.sqlite"))
    }

    fn opencode(&self) -> Connection {
        opencode_store(&self.home.join(".local/share/opencode/opencode.db"))
    }

    fn antigravity_root(&self) -> PathBuf {
        self.home.join(".gemini/antigravity-cli")
    }

    fn antigravity(&self) -> Connection {
        antigravity_store(&self.antigravity_root().join("conversation_summaries.db"))
    }

    fn grok(&self, id: &str, minutes: i64, changes: Value) {
        grok_session(&self.home.join(".grok"), id, minutes, &self.work(), changes);
    }
}

fn write_lines(path: &Path, minutes: i64, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
    set_modified(path, minutes);
}

fn set_modified(path: &Path, minutes: i64) {
    let time = SystemTime::UNIX_EPOCH + Duration::from_millis(ms(minutes) as u64);
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

fn merged(mut value: Value, changes: Value) -> Value {
    for (key, change) in changes.as_object().unwrap() {
        value[key] = change.clone();
    }
    value
}

/// A Claude Code user message; `changes` replaces top-level fields.
fn user(cwd: &str, minutes: i64, text: &str, changes: Value) -> Value {
    merged(
        json!({
            "type": "user", "cwd": cwd, "gitBranch": "main", "timestamp": at(minutes),
            "isSidechain": false, "entrypoint": "cli",
            "message": {"role": "user", "content": text},
        }),
        changes,
    )
}

fn assistant(cwd: &str, minutes: i64, text: &str) -> Value {
    json!({
        "type": "assistant", "cwd": cwd, "gitBranch": "main", "timestamp": at(minutes),
        "isSidechain": false, "entrypoint": "cli",
        "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
    })
}

/// A database in the journal mode of the real stores, with no other
/// connection's files beside it once the returned one closes.
fn database(path: &Path, schema: &str) -> Connection {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let connection = Connection::open(path).unwrap();
    connection
        .pragma_update(None, "journal_mode", "wal")
        .unwrap();
    connection.execute_batch(schema).unwrap();
    connection
}

fn codex_store(path: &Path) -> Connection {
    database(
        path,
        "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, name TEXT, title TEXT,
         preview TEXT, first_user_message TEXT, cwd TEXT, git_branch TEXT, created_at_ms INTEGER,
         updated_at_ms INTEGER, recency_at_ms INTEGER, archived INTEGER DEFAULT 0,
         thread_source TEXT DEFAULT 'user', source TEXT DEFAULT 'cli')",
    )
}

fn codex_thread(store: &Connection, id: &str, minutes: i64, cwd: &str) {
    store
        .execute(
            "INSERT INTO threads (id, rollout_path, title, first_user_message, cwd, git_branch,
             created_at_ms, updated_at_ms, recency_at_ms)
             VALUES (?1, ?2, 'Codex title', ?2, ?3, 'dev', ?4, ?5, ?5)",
            params![id, MARKER, cwd, ms(0), ms(minutes)],
        )
        .unwrap();
}

fn opencode_store(path: &Path) -> Connection {
    database(
        path,
        "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, title TEXT, directory TEXT,
         time_created INTEGER, time_updated INTEGER, time_archived INTEGER);
         CREATE TABLE message (id TEXT PRIMARY KEY, data TEXT);",
    )
}

fn opencode_session(store: &Connection, id: &str, minutes: i64, directory: &str) {
    store
        .execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated)
             VALUES (?1, 'OpenCode title', ?2, ?3, ?4)",
            params![id, directory, ms(0), ms(minutes)],
        )
        .unwrap();
}

fn antigravity_store(path: &Path) -> Connection {
    database(
        path,
        "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT,
         preview TEXT, workspace_uris TEXT, last_modified_time DATETIME,
         parent_conversation_id TEXT DEFAULT '', killed NUMERIC DEFAULT 0, last_response TEXT)",
    )
}

fn antigravity_session(store: &Connection, id: &str, minutes: i64, directory: &str) {
    let uri = url::Url::from_file_path(directory).unwrap().to_string();
    store
        .execute(
            "INSERT INTO conversation_summaries (conversation_id, title, preview, workspace_uris,
             last_modified_time, last_response) VALUES (?1, 'Antigravity title', ?2, ?3, ?4, ?2)",
            params![id, MARKER, json!([uri]).to_string(), at(minutes)],
        )
        .unwrap();
}

fn grok_session(root: &Path, id: &str, minutes: i64, cwd: &str, changes: Value) {
    let path = root.join(format!("sessions/%2Fwork/{id}/summary.json"));
    let summary = merged(
        json!({
            "info": {"id": id, "cwd": cwd}, "generated_title": "Grok title",
            "session_summary": MARKER, "head_branch": "trunk", "created_at": at(0),
            "updated_at": at(minutes), "last_active_at": at(minutes), "num_messages": 4,
            "last_answer": MARKER,
        }),
        changes,
    );
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, summary.to_string()).unwrap();
    set_modified(&path, minutes);
}

/// Delete a session that nothing is known to run.
fn delete_session(
    program: SessionProgram,
    id: &str,
    executable: Option<&Path>,
    environment: &Environment,
) -> SessionDeletion {
    let start = DeletionStart::Inactive;
    sessions::delete_session(program, id, start, executable, environment)
}

/// Every file below `root` with its content.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    found
}

// Fields, order and titles.

#[test]
fn lists_the_fields_of_every_program_newest_first() {
    let host = Host::new();
    let work = host.work();
    host.claude(
        "claude-1",
        5,
        &[
            user(&work, 1, "first prompt", json!({})),
            assistant(&work, 5, MARKER),
            json!({"type": "ai-title", "aiTitle": "Claude title"}),
        ],
    );
    codex_thread(&host.codex(), "codex-1", 4, &work);
    host.grok("grok-1", 3, json!({}));
    opencode_session(&host.opencode(), "ses_1", 2, &work);
    antigravity_session(&host.antigravity(), "anti-1", 1, &work);

    let list = host.read(&ALL);
    assert_eq!(list.failures, []);
    assert!(!list.truncated);
    assert!(list.is_valid() || cfg!(windows));
    let rows: Vec<_> = list
        .records
        .iter()
        .map(|record| {
            assert_eq!(record.directory, work);
            assert_eq!(record.directory_state, DirectoryState::Ready);
            (
                record.program,
                record.id.as_str(),
                record.title.as_deref().unwrap(),
                record.branch.as_deref(),
                record.created_ms,
                record.updated_ms,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                Claude,
                "claude-1",
                "Claude title",
                Some("main"),
                Some(ms(1)),
                ms(5)
            ),
            (
                Codex,
                "codex-1",
                "Codex title",
                Some("dev"),
                Some(ms(0)),
                ms(4)
            ),
            (
                Grok,
                "grok-1",
                "Grok title",
                Some("trunk"),
                Some(ms(0)),
                ms(3)
            ),
            (
                OpenCode,
                "ses_1",
                "OpenCode title",
                None,
                Some(ms(0)),
                ms(2)
            ),
            (
                Antigravity,
                "anti-1",
                "Antigravity title",
                None,
                None,
                ms(1)
            ),
        ]
    );
}

#[test]
fn missing_stores_are_empty_lists() {
    let host = Host::new();
    let list = host.read(&ALL);
    assert_eq!((list.records, list.failures), (vec![], vec![]));
    assert!(!list.truncated);
    // The programs' folders without their stores are no failure either.
    for folder in [
        ".claude",
        ".codex",
        ".grok",
        ".local/share/opencode",
        ".gemini/antigravity-cli",
    ] {
        fs::create_dir_all(host.home.join(folder)).unwrap();
    }
    let list = host.read(&ALL);
    assert_eq!((list.records, list.failures), (vec![], vec![]));
}

#[test]
fn claude_title_precedence() {
    let host = Host::new();
    let work = host.work();
    let custom = |title: &str| json!({"type": "custom-title", "customTitle": title});
    let generated = |title: &str| json!({"type": "ai-title", "aiTitle": title});
    let prompt = user(&work, 1, "The first prompt", json!({}));
    let title = |lines: &[Value]| {
        host.claude("one", 1, lines);
        host.title(Claude)
    };
    assert_eq!(
        title(&[
            prompt.clone(),
            custom("Old name"),
            custom("My name"),
            generated("Generated"),
        ])
        .as_deref(),
        Some("My name")
    );
    assert_eq!(
        title(&[prompt.clone(), generated("Older"), generated("Newer")]).as_deref(),
        Some("Newer")
    );
    assert_eq!(
        title(&[prompt.clone(), generated("Generated"), custom("")]).as_deref(),
        Some("Generated")
    );
    let command = user(&work, 1, "<command-name>/clear</command-name>", json!({}));
    assert_eq!(
        title(&[command, prompt.clone(), custom("")]).as_deref(),
        Some("The first prompt")
    );
    assert_eq!(title(&[prompt]).as_deref(), Some("The first prompt"));
    assert_eq!(title(&[assistant(&work, 1, MARKER)]), None);
}

#[test]
fn claude_label_is_the_first_prompt_the_user_wrote() {
    let host = Host::new();
    let work = host.work();
    let long = "x".repeat(300);
    host.claude(
        "one",
        9,
        &[
            json!({"type": "file-history-snapshot", "note": MARKER}),
            user(&work, 1, MARKER, json!({"isMeta": true})),
            user(&work, 1, MARKER, json!({"isCompactSummary": true})),
            user(&work, 1, "<command-name>/clear</command-name>", json!({})),
            user(
                &work,
                1,
                "<local-command-stdout></local-command-stdout>",
                json!({}),
            ),
            user(
                &work,
                1,
                "",
                json!({"message": {"content": [{"type": "tool_result", "content": MARKER}]}}),
            ),
            user(
                &work,
                2,
                "",
                json!({"message": {"content": [
                    {"type": "image", "source": MARKER},
                    {"type": "text", "text": format!("Label {long}")},
                ]}}),
            ),
            user(&work, 3, MARKER, json!({})),
        ],
    );
    let title = host.title(Claude).unwrap();
    assert!(title.starts_with("Label xxx") && title.ends_with('…'));
    assert_eq!(title.chars().count(), 120);
}

#[test]
fn codex_title_precedence() {
    let host = Host::new();
    let store = host.codex();
    codex_thread(&store, "one", 1, &host.work());
    let title = |assignments: &str| {
        store
            .execute(&format!("UPDATE threads SET {assignments}"), [])
            .unwrap();
        host.title(Codex)
    };
    assert_eq!(
        title("name = 'My name', preview = 'Preview'").as_deref(),
        Some("My name")
    );
    assert_eq!(title("name = '  '").as_deref(), Some("Codex title"));
    let long = "p".repeat(300);
    let label = title(&format!(
        "name = NULL, title = '{long}', first_user_message = '{long}'"
    ))
    .unwrap();
    assert_eq!(label.chars().count(), 120);
    assert_eq!(
        title(&format!("first_user_message = '{MARKER}'")).as_deref(),
        Some(long.as_str())
    );
    assert_eq!(title("title = ''").as_deref(), Some("Preview"));
    assert_eq!(title("preview = NULL"), None);
}

#[test]
fn antigravity_tells_how_its_answers_began() {
    let host = Host::new();
    let folder = host.antigravity_root().join("conversations");
    fs::create_dir_all(&folder).unwrap();
    let answers = |id: &str| {
        let limit = Duration::from_secs(10);
        sessions::antigravity_answers(&host.environment(), id, limit)
    };
    assert_eq!(answers("../one"), None);
    let store = Connection::open(folder.join("one.db")).unwrap();
    store
        .execute_batch("CREATE TABLE executor_metadata (idx integer PRIMARY KEY, data blob)")
        .unwrap();
    assert_eq!(answers("one"), Some((0, false)), "no answer has ended");
    let begins = [("default", false), ("auto", true), ("default", false)];
    for (count, (mode, auto)) in (1..).zip(begins) {
        let data = format!("\u{1}\0jetski_mode_{mode}\u{2}").into_bytes();
        store
            .execute("INSERT INTO executor_metadata (data) VALUES (?1)", [data])
            .unwrap();
        assert_eq!(answers("one"), Some((count, auto)));
    }
}

#[test]
fn grok_antigravity_and_opencode_title_precedence() {
    let host = Host::new();
    let summary = format!("S{}", "s".repeat(300));
    host.grok(
        "one",
        1,
        json!({"generated_title": null, "session_summary": summary}),
    );
    assert_eq!(host.title(Grok).unwrap().chars().count(), 120);
    host.grok(
        "one",
        1,
        json!({"generated_title": "", "session_summary": ""}),
    );
    assert_eq!(host.title(Grok), None);

    let store = host.antigravity();
    antigravity_session(&store, "one", 1, &host.work());
    store
        .execute(
            "UPDATE conversation_summaries SET title = '', preview = ?1",
            [&summary],
        )
        .unwrap();
    assert_eq!(host.title(Antigravity).unwrap().chars().count(), 120);

    let store = host.opencode();
    opencode_session(&store, "one", 1, &host.work());
    store
        .execute("UPDATE session_v2 SET title = ''", [])
        .unwrap();
    assert_eq!(host.title(OpenCode), None);
}

#[test]
fn unsafe_and_long_text_is_cleaned_and_cut() {
    let host = Host::new();
    let work = host.work();
    let unsafe_text = "a\u{1b}[31m\u{202e}b\u{200b}\nc";
    let clean = "a [31mb c";
    host.claude(
        "one",
        1,
        &[
            user(&work, 1, "x", json!({"gitBranch": unsafe_text})),
            json!({"type": "custom-title", "customTitle": unsafe_text}),
        ],
    );
    let codex = host.codex();
    codex_thread(&codex, "one", 1, &work);
    codex
        .execute(
            "UPDATE threads SET name = ?1, git_branch = ?1",
            [unsafe_text],
        )
        .unwrap();
    host.grok(
        "one",
        1,
        json!({"generated_title": unsafe_text, "head_branch": unsafe_text}),
    );
    for program in [Claude, Codex, Grok] {
        let record = host.records(program).remove(0);
        assert_eq!(record.title.as_deref(), Some(clean), "{program:?}");
        assert_eq!(record.branch.as_deref(), Some(clean), "{program:?}");
    }
    let long = "t".repeat(5000);
    codex
        .execute("UPDATE threads SET name = ?1", [&long])
        .unwrap();
    host.grok("one", 1, json!({"generated_title": long}));
    for program in [Codex, Grok] {
        let title = host.title(program).unwrap();
        assert_eq!(title.chars().count(), 1000);
        assert!(title.ends_with('…'));
    }
}

// What is left out.

#[test]
fn claude_leaves_out_sidechains_headless_runs_and_empty_files() {
    let host = Host::new();
    let work = host.work();
    host.claude("kept", 1, &[user(&work, 1, "hello", json!({}))]);
    host.claude(
        "side",
        2,
        &[user(&work, 1, "x", json!({"isSidechain": true}))],
    );
    for entrypoint in ["sdk-cli", "sdk-ts", "sdk-py"] {
        host.claude(
            entrypoint,
            3,
            &[user(&work, 1, "x", json!({"entrypoint": entrypoint}))],
        );
    }
    host.claude(
        "no-message",
        4,
        &[json!({"type": "custom-title", "customTitle": "x"})],
    );
    host.claude("empty", 5, &[]);
    fs::write(host.claude_file("x").with_file_name("notes.txt"), "x").unwrap();
    // A subagent's file sits deeper than a session's.
    write_lines(
        &host.claude_file("kept/subagents/agent-1"),
        6,
        &[user(&work, 1, "x", json!({}))],
    );
    assert_eq!(host.ids(Claude), ["kept"]);
}

#[test]
fn conversations_begun_in_the_chat_are_listed_and_headless_runs_are_not() {
    let host = Host::new();
    let work = host.work();
    let sdk = |changes: Value| {
        let line = user(&work, 1, "x", json!({"entrypoint": "sdk-cli"}));
        [merged(line, changes)]
    };
    host.claude("chat-claude", 1, &sdk(json!({})));
    host.claude("run-claude", 1, &sdk(json!({})));
    // A subagent stays one, whatever is known of its identifier.
    host.claude("side", 1, &sdk(json!({"isSidechain": true})));
    let codex = host.codex();
    for id in ["chat-codex", "run-codex", "unused", "unused-too", "image"] {
        codex_thread(&codex, id, 1, &work);
    }
    codex
        .execute_batch(
            "UPDATE threads SET source = 'vscode';
             UPDATE threads SET source = 'exec' WHERE id = 'run-codex';
             UPDATE threads SET first_user_message = '', preview = '' WHERE id = 'unused';
             UPDATE threads SET first_user_message = '' WHERE id = 'unused-too';
             UPDATE threads SET first_user_message = '', preview = '[Image]' WHERE id = 'image';",
        )
        .unwrap();
    // Their stores do not mark a conversation of the chat.
    host.grok("chat-grok", 1, json!({}));
    host.grok("run-grok", 1, json!({"session_kind": "headless"}));
    opencode_session(&host.opencode(), "chat-opencode", 1, &work);
    antigravity_session(&host.antigravity(), "chat-antigravity", 1, &work);

    let known = ["chat-claude", "side", "gone"].map(|id| (Claude, id.to_owned()));
    // The identifier of one program says nothing about another's.
    let other = (Codex, "run-claude".to_owned());
    let known = known.into_iter().chain([other]).collect();
    let list = read_sessions_with_chats(&ALL, &host.environment(), known);
    assert_eq!(list.failures, []);
    let mut ids: Vec<_> = list.records.iter().map(|record| &*record.id).collect();
    ids.sort_unstable();
    let chats = ["antigravity", "claude", "codex", "grok", "opencode"];
    let chats = chats.map(|name| format!("chat-{name}"));
    assert_eq!(ids[..5], chats);
    assert_eq!(ids[5..], ["image"]);
    assert_eq!(host.ids(Claude), [""; 0], "nothing is known of them");
}

#[test]
fn claude_archived_sessions_return_when_the_user_writes_again() {
    let host = Host::new();
    let work = host.work();
    let archive = |id: &str, marker: Value| {
        let path = host.claude_file(id).with_extension("");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("archived.json"), marker.to_string()).unwrap();
    };
    let lines = [user(&work, 10, "x", json!({})), assistant(&work, 30, "y")];
    for id in [
        "archived",
        "undone",
        "older-text",
        "older-ms",
        "no-time",
        "torn",
    ] {
        host.claude(id, 30, &lines);
    }
    archive("archived", json!({"archived": true, "at": at(20)}));
    archive("undone", json!({"archived": false, "at": at(20)}));
    archive("older-text", json!({"archived": true, "at": at(5)}));
    archive("older-ms", json!({"archived": true, "at": ms(5)}));
    archive("no-time", json!({"archived": true}));
    archive("torn", json!({}));
    fs::write(
        host.claude_file("torn")
            .with_file_name("torn/archived.json"),
        "{",
    )
    .unwrap();
    let mut ids = host.ids(Claude);
    ids.sort();
    assert_eq!(ids, ["older-ms", "older-text", "undone"]);
}

#[test]
fn codex_leaves_out_archived_subagent_and_exec_threads() {
    let host = Host::new();
    let store = host.codex();
    for (id, assignment) in [
        ("kept", "archived = 0"),
        ("archived", "archived = 1"),
        ("subagent", "thread_source = 'subagent'"),
        ("exec", "source = 'exec'"),
        (
            "untold",
            "thread_source = NULL, source = '{\"subagent\":\"x\"}'",
        ),
        ("older", "thread_source = NULL"),
    ] {
        codex_thread(&store, id, 1, &host.work());
        store
            .execute(
                &format!("UPDATE threads SET {assignment} WHERE id = ?1"),
                [id],
            )
            .unwrap();
    }
    assert_eq!(host.ids(Codex), ["kept", "older"]);
}

#[test]
fn codex_uses_the_update_time_without_a_recency() {
    let host = Host::new();
    let store = host.codex();
    codex_thread(&store, "none", 5, &host.work());
    codex_thread(&store, "both", 9, &host.work());
    store
        .execute_batch(&format!(
            "UPDATE threads SET recency_at_ms = NULL WHERE id = 'none';
             UPDATE threads SET recency_at_ms = {} WHERE id = 'both';",
            ms(2)
        ))
        .unwrap();
    let times: Vec<_> = host
        .records(Codex)
        .into_iter()
        .map(|record| (record.id, record.updated_ms))
        .collect();
    assert_eq!(times, [("none".into(), ms(5)), ("both".into(), ms(2))]);
}

#[test]
fn opencode_reads_the_old_table_only_without_the_new_one() {
    let host = Host::new();
    let store = host.opencode();
    opencode_session(&store, "old", 1, &host.work());
    store
        .execute_batch("ALTER TABLE session_v2 RENAME TO session")
        .unwrap();
    assert_eq!(host.ids(OpenCode), ["old"]);
    store
        .execute_batch("CREATE TABLE session_v2 AS SELECT * FROM session WHERE false")
        .unwrap();
    assert_eq!(host.ids(OpenCode), [""; 0]);
    opencode_session(&store, "new", 1, &host.work());
    assert_eq!(host.ids(OpenCode), ["new"]);
}

#[test]
fn a_codex_thread_tells_when_its_turn_began_in_made() {
    let host = Host::new();
    let apart = Duration::from_secs(3);
    let turn = |id: &str| codex_turn_in_made(&host.environment(), id, apart, apart);
    assert_eq!(turn("mine"), Ok(None), "no store");
    let store = host.codex();
    codex_thread(&store, "mine", 1, &host.work());
    assert_eq!(turn("mine"), Err(SourceFailure::UnrecognizedFormat));
    let run = |sql: &str| store.execute_batch(sql).unwrap();
    run("ALTER TABLE threads ADD COLUMN originator TEXT");
    assert_eq!(turn("mine"), Ok(None), "another terminal");
    run("UPDATE threads SET originator = 'made'");
    let began = SystemTime::UNIX_EPOCH + Duration::from_millis(ms(1).unsigned_abs());
    assert_eq!(turn("mine"), Ok(Some(began)));
    // Another one that began a turn at the same time makes it uncertain.
    codex_thread(&store, "other", 1, &host.work());
    assert_eq!(turn("mine"), Ok(None));
    run("UPDATE threads SET recency_at_ms = recency_at_ms + 3001 WHERE id = 'other'");
    assert_eq!(turn("mine"), Ok(Some(began)));
    run("UPDATE threads SET recency_at_ms = -5 WHERE id = 'mine'");
    assert_eq!(turn("mine"), Ok(None));
    run("UPDATE threads SET recency_at_ms = 5, thread_source = 'subagent'");
    assert_eq!(turn("mine"), Ok(None), "not the user's");
    assert_eq!(turn("x' OR '1'='1"), Ok(None));
}

#[test]
fn an_opencode_subagent_leads_to_the_session_that_started_it() {
    let host = Host::new();
    let limit = Duration::from_secs(5);
    let root = |id: &str| opencode_root_session(&host.environment(), id, limit).unwrap();
    assert_eq!(root("top"), None, "no store");
    let store = host.opencode();
    for id in ["top", "child", "grandchild", "loop"] {
        opencode_session(&store, id, 1, &host.work());
    }
    store
        .execute_batch(
            "UPDATE session_v2 SET parent_id = 'top' WHERE id = 'child';
             UPDATE session_v2 SET parent_id = 'child' WHERE id = 'grandchild';
             UPDATE session_v2 SET parent_id = 'loop' WHERE id = 'loop';",
        )
        .unwrap();
    for id in ["top", "child", "grandchild"] {
        assert_eq!(root(id).as_deref(), Some("top"), "{id}");
    }
    assert_eq!(root("loop").as_deref(), Some("loop"));
    assert_eq!(root("missing"), None);
    assert_eq!(root("x' OR '1'='1"), None);
}

#[test]
fn opencode_leaves_out_child_and_archived_sessions() {
    let host = Host::new();
    let store = host.opencode();
    for id in ["kept", "child", "archived"] {
        opencode_session(&store, id, 1, &host.work());
    }
    store
        .execute_batch(
            "UPDATE session_v2 SET parent_id = 'kept' WHERE id = 'child';
             UPDATE session_v2 SET time_archived = 1 WHERE id = 'archived';",
        )
        .unwrap();
    assert_eq!(host.ids(OpenCode), ["kept"]);
}

#[test]
fn grok_leaves_out_subagent_headless_and_empty_sessions() {
    let host = Host::new();
    host.grok("kept", 1, json!({"session_kind": "interactive"}));
    for kind in ["subagent", "subagent_resume", "headless"] {
        host.grok(kind, 2, json!({"session_kind": kind}));
    }
    host.grok("empty", 3, json!({"num_messages": 0}));
    // Its folder is what Grok resumes, so another identifier is not trusted.
    host.grok(
        "renamed",
        4,
        json!({"info": {"id": "other", "cwd": host.work()}}),
    );
    assert_eq!(host.ids(Grok), ["kept"]);
}

#[test]
fn antigravity_leaves_out_child_killed_and_archived_conversations() {
    let host = Host::new();
    let store = host.antigravity();
    let annotations = host.antigravity_root().join("annotations");
    fs::create_dir_all(&annotations).unwrap();
    for (id, annotation) in [
        ("kept", None),
        ("child", None),
        ("killed", None),
        ("archived", Some("pinned:false archived:true")),
        ("archived-too", Some("archived: true\n")),
        ("restored", Some("archived:false")),
        ("quoted", Some("note:\"archived:true\" unarchived:true")),
    ] {
        antigravity_session(&store, id, 1, &host.work());
        if let Some(annotation) = annotation {
            fs::write(annotations.join(format!("{id}.pbtxt")), annotation).unwrap();
        }
    }
    store
        .execute_batch(
            "UPDATE conversation_summaries SET parent_conversation_id = 'kept'
             WHERE conversation_id = 'child';
             UPDATE conversation_summaries SET parent_conversation_id = NULL
             WHERE conversation_id = 'kept';
             UPDATE conversation_summaries SET killed = 1 WHERE conversation_id = 'killed';",
        )
        .unwrap();
    assert_eq!(host.ids(Antigravity), ["kept", "quoted", "restored"]);
}

#[test]
fn hostile_identifiers_are_never_listed() {
    let host = Host::new();
    let work = host.work();
    let long = "a".repeat(200);
    let hostile = || HOSTILE_IDS.iter().copied().chain([long.as_str()]);
    let codex = host.codex();
    let opencode = host.opencode();
    let antigravity = host.antigravity();
    // More than a full list, so they must not crowd out the valid one.
    for number in 0..300 {
        codex_thread(&codex, &format!("bad id {number}"), 9, &work);
        opencode_session(&opencode, &format!("bad id {number}"), 9, &work);
        antigravity_session(&antigravity, &format!("bad id {number}"), 9, &work);
    }
    for id in hostile().chain(["good"]) {
        codex_thread(&codex, id, 1, &work);
        opencode_session(&opencode, id, 1, &work);
        antigravity_session(&antigravity, id, 1, &work);
    }
    for (number, id) in hostile().chain(["good"]).enumerate() {
        if !id.is_empty() && !id.contains('/') {
            host.claude(id, 1, &[user(&work, 1, "x", json!({}))]);
            host.grok(id, 1, json!({}));
        }
        host.grok(
            &format!("folder-{number}"),
            1,
            json!({"info": {"id": id, "cwd": work}}),
        );
    }
    for program in ALL {
        assert_eq!(host.ids(program), ["good"], "{program:?}");
    }
}

// Folders.

#[test]
fn claude_moved_and_first_folder() {
    let host = Host::new();
    let work = host.work();
    let moved = host.home.join("moved");
    fs::create_dir(&moved).unwrap();
    let moved = moved.to_str().unwrap();
    // The folder of the first message is the session's, not a later one.
    host.claude(
        "stayed",
        2,
        &[
            user(&work, 1, "x", json!({})),
            user(moved, 2, "y", json!({"gitBranch": "feature"})),
        ],
    );
    host.claude(
        "moved",
        1,
        &[
            user(&work, 1, "x", json!({})),
            json!({"type": "relocated", "relocatedCwd": moved}),
        ],
    );
    let records = host.records(Claude);
    assert_eq!(records[0].directory, work);
    assert_eq!(records[0].branch.as_deref(), Some("feature"));
    assert_eq!(records[1].directory, moved);
}

#[test]
fn folders_that_are_gone_or_not_absolute() {
    let host = Host::new();
    let gone = host.home.join("gone").to_str().unwrap().to_owned();
    let store = host.codex();
    codex_thread(&store, "gone", 1, &gone);
    codex_thread(&store, "relative", 2, "relative/path");
    codex_thread(&store, "long", 2, &format!("{gone}{}", "/x".repeat(3000)));
    let records = host.records(Codex);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].directory_state, DirectoryState::Missing);
}

#[test]
fn unlistable_folders_never_crowd_out_a_session() {
    let host = Host::new();
    let work = host.work();
    let store = host.codex();
    codex_thread(&store, "listed", 1, &work);
    for index in 0..210 {
        codex_thread(&store, &format!("odd{index}"), 2, &format!("{work}/../x"));
    }
    assert_eq!(host.ids(Codex), ["listed"]);
}

#[test]
fn folders_are_listed_in_the_plain_form_the_protocol_takes() {
    let host = Host::new();
    let work = host.work();
    let store = host.codex();
    codex_thread(&store, "slash", 3, &format!("{work}/"));
    // A second separator in the middle: a leading one is a server name on Windows.
    let doubled = Path::new(&work).parent().unwrap().display();
    codex_thread(&store, "double", 2, &format!("{doubled}//work"));
    codex_thread(&store, "parent", 1, &format!("{work}/../x"));
    codex_thread(&store, "escapes", 1, &format!("/{}", "\u{1}".repeat(4000)));
    let records = host.records(Codex);
    assert_eq!(records.len(), 2);
    for record in records {
        assert_eq!(record.directory, work);
        assert_eq!(record.directory_state, DirectoryState::Ready);
    }
}

#[test]
fn antigravity_takes_the_first_file_uri_decoded() {
    let host = Host::new();
    let folder = host.home.join("wörk #1 100%");
    fs::create_dir(&folder).unwrap();
    let uri = url::Url::from_file_path(&folder).unwrap().to_string();
    assert!(uri.contains("%23"));
    let store = host.antigravity();
    antigravity_session(&store, "one", 1, &host.work());
    let set = |uris: String| {
        store
            .execute(
                "UPDATE conversation_summaries SET workspace_uris = ?1",
                [uris],
            )
            .unwrap();
    };
    let other = url::Url::from_file_path(host.work()).unwrap().to_string();
    set(json!(["vscode-remote://ssh/x", uri, other]).to_string());
    let records = host.records(Antigravity);
    assert_eq!(records[0].directory, folder.to_str().unwrap());
    assert_eq!(records[0].directory_state, DirectoryState::Ready);
    set(json!(["https://example.invalid/x"]).to_string());
    assert_eq!(host.ids(Antigravity), [""; 0]);
}

#[test]
fn a_session_in_two_project_folders_is_listed_once() {
    let host = Host::new();
    let work = host.work();
    let copy = |folder: &str, minutes: i64, title: &str, sidechain: bool| {
        write_lines(
            &host
                .claude_root()
                .join(format!("projects/{folder}/same.jsonl")),
            minutes,
            &[
                user(&work, minutes, "x", json!({"isSidechain": sidechain})),
                json!({"type": "custom-title", "customTitle": title}),
            ],
        );
    };
    copy("-old", 1, "old", false);
    copy("-new", 2, "new", false);
    assert_eq!(host.title(Claude).as_deref(), Some("new"));
    copy("-new", 2, "new", true);
    assert_eq!(host.ids(Claude), [""; 0]);
}

#[test]
fn stores_follow_their_environment_variables() {
    let mut host = Host::new();
    let work = host.work();
    let other = host.root.join("other");
    write_lines(
        &other.join("claude/projects/-work/moved.jsonl"),
        1,
        &[user(&work, 1, "x", json!({}))],
    );
    codex_thread(
        &codex_store(&other.join("codex/state_5.sqlite")),
        "moved",
        1,
        &work,
    );
    grok_session(&other.join("grok"), "moved", 1, &work, json!({}));
    opencode_session(
        &opencode_store(&other.join("data/opencode/opencode.db")),
        "moved",
        1,
        &work,
    );
    // The default stores must not be read then.
    host.claude("default", 1, &[user(&work, 1, "x", json!({}))]);
    codex_thread(&host.codex(), "default", 1, &work);
    host.grok("default", 1, json!({}));
    opencode_session(&host.opencode(), "default", 1, &work);
    for program in [Claude, Codex, Grok, OpenCode] {
        assert_eq!(host.ids(program), ["default"], "{program:?}");
    }
    host.variables = vec![
        ("CLAUDE_CONFIG_DIR", other.join("claude")),
        ("CODEX_HOME", other.join("codex")),
        ("GROK_HOME", other.join("grok")),
        ("XDG_DATA_HOME", other.join("data")),
    ];
    for program in [Claude, Codex, Grok, OpenCode] {
        assert_eq!(host.ids(program), ["moved"], "{program:?}");
    }
}

// Failures.

#[test]
fn an_unknown_format_fails_that_program_alone() {
    for broken in ALL {
        let host = Host::new();
        let work = host.work();
        for program in ALL {
            let unknown = program == broken;
            match program {
                Claude if unknown => host.claude("one", 1, &[json!({"kind": "new"})]),
                Claude => host.claude("one", 1, &[user(&work, 1, "x", json!({}))]),
                Codex if unknown => {
                    let store = host.codex();
                    codex_thread(&store, "one", 1, &work);
                    store
                        .execute("ALTER TABLE threads RENAME COLUMN cwd TO folder", [])
                        .unwrap();
                }
                Codex => codex_thread(&host.codex(), "one", 1, &work),
                Grok if unknown => host.grok("one", 1, json!({"info": "new"})),
                Grok => host.grok("one", 1, json!({})),
                OpenCode if unknown => {
                    let path = host.home.join(".local/share/opencode/opencode.db");
                    database(&path, "CREATE TABLE session_v2 (id TEXT)");
                }
                OpenCode => opencode_session(&host.opencode(), "one", 1, &work),
                Antigravity if unknown => {
                    let root = host.antigravity_root();
                    fs::create_dir_all(&root).unwrap();
                    fs::write(
                        root.join("conversation_summaries.db"),
                        "not a database".repeat(500),
                    )
                    .unwrap();
                }
                Antigravity => antigravity_session(&host.antigravity(), "one", 1, &work),
            }
        }
        let list = host.read(&ALL);
        assert_eq!(list.failures, [(broken, SourceFailure::UnrecognizedFormat)]);
        assert_eq!(list.records.len(), 4, "{broken:?}");
    }
}

#[test]
fn columns_of_another_type_are_an_unknown_format() {
    let host = Host::new();
    let store = host.codex();
    codex_thread(&store, "one", 1, &host.work());
    store
        .execute("UPDATE threads SET recency_at_ms = 'today'", [])
        .unwrap();
    assert_eq!(host.failure(Codex), SourceFailure::UnrecognizedFormat);
    // One such row among good ones is only skipped.
    codex_thread(&store, "two", 1, &host.work());
    assert_eq!(host.ids(Codex), ["two"]);
}

#[test]
fn one_malformed_file_does_not_fail_the_others() {
    let host = Host::new();
    let work = host.work();
    host.claude("good", 1, &[user(&work, 1, "x", json!({}))]);
    host.grok("good", 1, json!({}));
    fs::write(host.claude_file("bad"), "\0\0garbage\n{\n").unwrap();
    let bad = host.home.join(".grok/sessions/%2Fwork/bad");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("summary.json"), "{").unwrap();
    assert_eq!(host.ids(Claude), ["good"]);
    assert_eq!(host.ids(Grok), ["good"]);
    fs::remove_file(host.claude_file("good")).unwrap();
    fs::remove_dir_all(host.home.join(".grok/sessions/%2Fwork/good")).unwrap();
    assert_eq!(host.failure(Claude), SourceFailure::UnrecognizedFormat);
    assert_eq!(host.failure(Grok), SourceFailure::UnrecognizedFormat);
}

#[test]
fn torn_lines_are_skipped() {
    let host = Host::new();
    let work = host.work();
    host.claude("one", 9, &[]);
    let line = user(&work, 3, "The prompt", json!({})).to_string();
    let answer = assistant(&work, 7, "x").to_string();
    fs::write(
        host.claude_file("one"),
        format!("{{\"type\":\n{line}\n{answer}\n{}", &answer[..60]),
    )
    .unwrap();
    let record = host.records(Claude).remove(0);
    assert_eq!(record.title.as_deref(), Some("The prompt"));
    assert_eq!(record.updated_ms, ms(7));
}

#[test]
fn claude_uses_the_file_time_without_a_message_time_in_the_tail() {
    let host = Host::new();
    let work = host.work();
    host.claude(
        "one",
        50,
        &[
            user(&work, 1, "x", json!({})),
            json!({"type": "attachment", "data": MARKER.repeat(20_000)}),
        ],
    );
    let record = host.records(Claude).remove(0);
    assert_eq!(record.updated_ms, ms(50));
    assert_eq!(record.created_ms, Some(ms(1)));
    assert_eq!(record.branch.as_deref(), Some("main"));
}

#[cfg(unix)]
#[test]
fn an_unreadable_store_is_reported_as_such() {
    use std::os::unix::fs::PermissionsExt;
    let host = Host::new();
    drop(host.codex());
    host.claude("one", 1, &[user(&host.work(), 1, "x", json!({}))]);
    let paths = [
        host.home.join(".codex/state_5.sqlite"),
        host.claude_root().join("projects"),
    ];
    for path in &paths {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    // The superuser reads them anyway.
    if fs::read_dir(&paths[1]).is_err() {
        assert_eq!(host.failure(Codex), SourceFailure::Unreadable);
        assert_eq!(host.failure(Claude), SourceFailure::Unreadable);
    }
    fs::set_permissions(&paths[1], fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn no_time_left_is_a_timeout() {
    let host = Host::new();
    let list = read_sessions_within(&ALL, &host.environment(), Duration::ZERO);
    assert_eq!(list.records, []);
    assert_eq!(
        list.failures,
        ALL.map(|program| (program, SourceFailure::TimedOut))
    );
}

// The database opening rule.

#[test]
fn a_cleanly_closed_database_is_read_without_creating_files() {
    let host = Host::new();
    codex_thread(&host.codex(), "one", 1, &host.work());
    let before = files(&host.home);
    assert_eq!(before.len(), 1, "{:?}", before.keys());
    assert_eq!(host.ids(Codex), ["one"]);
    assert_eq!(files(&host.home), before);
}

#[test]
fn a_database_without_a_write_ahead_log_is_read() {
    let host = Host::new();
    let store = host.codex();
    store.pragma_update(None, "journal_mode", "delete").unwrap();
    codex_thread(&store, "one", 1, &host.work());
    drop(store);
    let before = files(&host.home);
    assert_eq!(host.ids(Codex), ["one"]);
    assert_eq!(files(&host.home), before);
}

/// Leave the files of `store` as a program that died would.
fn crash(store: Connection, path: &Path) {
    let beside = |suffix: &str| PathBuf::from(format!("{}{suffix}", path.display()));
    let names = ["", "-wal", "-shm"];
    let copies = names.map(|suffix| fs::read(beside(suffix)).unwrap());
    drop(store);
    for (suffix, copy) in names.iter().zip(copies) {
        fs::write(beside(suffix), copy).unwrap();
    }
}

#[test]
fn a_log_left_by_a_dead_writer_is_read_and_kept() {
    let host = Host::new();
    let path = host.home.join(".codex/state_5.sqlite");
    let store = host.codex();
    codex_thread(&store, "in-the-log", 1, &host.work());
    crash(store, &path);
    let before = files(&host.home);
    assert_eq!(before.len(), 3);
    assert_eq!(host.ids(Codex), ["in-the-log"]);
    assert_eq!(files(&host.home), before);
}

#[test]
fn a_log_without_its_index_is_a_failed_read() {
    let host = Host::new();
    let path = host.home.join(".codex/state_5.sqlite");
    let store = host.codex();
    codex_thread(&store, "one", 1, &host.work());
    crash(store, &path);
    fs::remove_file(host.home.join(".codex/state_5.sqlite-shm")).unwrap();
    let before = files(&host.home);
    let started = Instant::now();
    assert_eq!(host.failure(Codex), SourceFailure::Unreadable);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(files(&host.home), before);
}

#[test]
fn a_rollback_journal_is_waited_for() {
    let host = Host::new();
    codex_thread(&host.codex(), "one", 1, &host.work());
    let journal = host.home.join(".codex/state_5.sqlite-journal");
    fs::write(&journal, "x").unwrap();
    let before = files(&host.home);
    let list = read_sessions_within(&[Codex], &host.environment(), Duration::from_millis(300));
    assert_eq!(list.failures, [(Codex, SourceFailure::TimedOut)]);
    assert_eq!(files(&host.home), before);
    let removal = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        fs::remove_file(journal).unwrap();
    });
    assert_eq!(host.ids(Codex), ["one"]);
    removal.join().unwrap();
}

/// Not a test of its own: the program that owns the database, in a process of
/// its own because SQLite shares locks inside one. It never waits for a lock,
/// so any interference fails it, and writes until its input closes.
#[test]
fn writer_process() {
    let Some(path) = std::env::var_os("MADE_TEST_WRITER") else {
        return;
    };
    let reopen = std::env::var_os("MADE_TEST_REOPEN").is_some();
    let work = std::env::var("MADE_TEST_WORK").unwrap();
    let open = || {
        let store = Connection::open(&path)?;
        store.busy_timeout(Duration::ZERO)?;
        Ok::<_, rusqlite::Error>(store)
    };
    let (stop, stopped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read_line(&mut String::new());
        let _ = stop.send(());
    });
    let mut store = Some(open().unwrap());
    let mut writes = 0;
    while stopped.try_recv().is_err() {
        if store.is_none() {
            store = Some(open().unwrap());
        }
        let id = format!("write-{writes}");
        store
            .as_ref()
            .unwrap()
            .execute(
                "INSERT INTO threads (id, title, cwd, updated_at_ms) VALUES (?1, ?1, ?2, ?3)",
                params![id, work, ms(1) + writes],
            )
            .unwrap();
        writes += 1;
        if writes == 1 {
            println!("\nwriting");
        }
        // Closed for a while, then open for a while, for reads to cross both.
        let pause = Duration::from_millis(if reopen { 15 } else { 1 });
        if reopen {
            std::thread::sleep(pause);
            store.take().unwrap().close().unwrap();
        }
        std::thread::sleep(pause);
    }
    println!("\nwrites {writes}");
}

fn start_writer(path: &Path, work: &str, reopen: bool) -> (Child, impl BufRead) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["writer_process", "--exact", "--nocapture"])
        .env("MADE_TEST_WRITER", path)
        .env("MADE_TEST_WORK", work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if reopen {
        command.env("MADE_TEST_REOPEN", "1");
    }
    let mut child = command.spawn().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    while line.trim() != "writing" {
        line.clear();
        assert_ne!(output.read_line(&mut line).unwrap(), 0, "writer ended");
    }
    (child, output)
}

fn stop_writer(mut child: Child, mut output: impl BufRead) -> i64 {
    drop(child.stdin.take());
    let mut text = String::new();
    output.read_to_string(&mut text).unwrap();
    assert!(child.wait().unwrap().success(), "the writer failed: {text}");
    text.lines()
        .find_map(|line| line.strip_prefix("writes "))
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn a_database_being_written_is_read_without_disturbing_its_writer() {
    let host = Host::new();
    let path = host.home.join(".codex/state_5.sqlite");
    drop(host.codex());
    let (child, output) = start_writer(&path, &host.work(), false);
    let mut newest = 0;
    for _ in 0..40 {
        // A write can take longer than the pause, so wait for a newer one.
        let limit = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let read = host.records(Codex)[0].updated_ms;
            assert!(read >= newest, "an older state came back");
            if read > newest {
                newest = read;
                break;
            }
            assert!(std::time::Instant::now() < limit, "a stale read");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let writes = stop_writer(child, output);
    // Nothing of it was lost.
    let store = Connection::open(&path).unwrap();
    let rows: i64 = store
        .query_row("SELECT count(*) FROM threads", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, writes);
}

#[test]
fn a_database_opened_and_closed_during_the_read_is_read_or_retried() {
    let host = Host::new();
    let path = host.home.join(".codex/state_5.sqlite");
    drop(host.codex());
    let (child, output) = start_writer(&path, &host.work(), true);
    for _ in 0..60 {
        assert!(!host.records(Codex).is_empty());
    }
    stop_writer(child, output);
}

// Links.

#[cfg(unix)]
#[test]
fn links_never_lead_outside_the_store() {
    use std::os::unix::fs::symlink;
    let host = Host::new();
    let work = host.work();
    let outside = host.root.join("outside");
    let lines = [user(&work, 1, "x", json!({}))];
    write_lines(&outside.join("project/linked-folder.jsonl"), 1, &lines);
    write_lines(&outside.join("linked-file.jsonl"), 1, &lines);
    grok_session(&outside, "linked", 1, &work, json!({}));
    // Links inside the store are the program's own.
    host.claude("inside", 1, &lines);
    let project = host.claude_root().join("projects/-work");
    symlink(outside.join("project"), project.with_file_name("-linked")).unwrap();
    symlink(
        outside.join("linked-file.jsonl"),
        project.join("linked-file.jsonl"),
    )
    .unwrap();
    symlink(project.join("inside.jsonl"), project.join("alias.jsonl")).unwrap();
    symlink(project.join("nowhere"), project.join("broken.jsonl")).unwrap();
    let mut ids = host.ids(Claude);
    ids.sort();
    assert_eq!(ids, ["alias", "inside"]);

    host.grok("inside", 1, json!({}));
    symlink(
        outside.join("sessions/%2Fwork/linked"),
        host.home.join(".grok/sessions/%2Fwork/linked"),
    )
    .unwrap();
    assert_eq!(host.ids(Grok), ["inside"]);

    // A whole store that is only a link outside cannot be read under the rule.
    codex_thread(&codex_store(&outside.join("codex.db")), "x", 1, &work);
    fs::create_dir_all(host.home.join(".codex")).unwrap();
    symlink(
        outside.join("codex.db"),
        host.home.join(".codex/state_5.sqlite"),
    )
    .unwrap();
    assert_eq!(host.failure(Codex), SourceFailure::Unreadable);

    // An archived marker that leads outside is not followed.
    let store = host.antigravity();
    antigravity_session(&store, "inside", 1, &work);
    antigravity_session(&store, "linked", 1, &work);
    let annotations = host.antigravity_root().join("annotations");
    fs::create_dir_all(&annotations).unwrap();
    fs::write(outside.join("note"), "archived:false").unwrap();
    symlink(outside.join("note"), annotations.join("linked.pbtxt")).unwrap();
    assert_eq!(host.ids(Antigravity), ["inside"]);

    // The data directory itself may be a link, as in a dotfiles setup.
    let dotfiles = host.root.join("dotfiles");
    fs::rename(host.claude_root(), &dotfiles).unwrap();
    symlink(&dotfiles, host.claude_root()).unwrap();
    assert!(host.ids(Claude).contains(&"inside".to_owned()));
}

// Bounds.

#[test]
fn a_giant_conversation_file_is_read_at_its_ends() {
    let host = Host::new();
    let work = host.work();
    host.claude("giant", 1, &[user(&work, 1, "The prompt", json!({}))]);
    let path = host.claude_file("giant");
    let mut file = fs::File::options().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(600 * 1024 * 1024)).unwrap();
    writeln!(file, "\n{}", assistant(&work, 40, MARKER)).unwrap();
    writeln!(file, "{}", json!({"type": "ai-title", "aiTitle": "Giant"})).unwrap();
    drop(file);
    let started = Instant::now();
    let record = host.records(Claude).remove(0);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(record.title.as_deref(), Some("Giant"));
    assert_eq!(record.updated_ms, ms(40));
    assert_eq!(record.created_ms, Some(ms(1)));
}

#[test]
fn claude_finds_a_folder_far_from_the_start() {
    let host = Host::new();
    let work = host.work();
    let lines = [
        json!({"type": "attachment", "data": "x".repeat(700 * 1024)}),
        user(&work, 1, "The prompt", json!({})),
        json!({"type": "attachment", "data": "x".repeat(700 * 1024)}),
    ];
    host.claude("one", 1, &lines);
    let record = host.records(Claude).remove(0);
    assert_eq!(record.directory, work);
    assert_eq!(record.title.as_deref(), Some("The prompt"));
}

#[test]
fn five_thousand_sessions_stay_within_the_limit() {
    let host = Host::new();
    let work = host.work();
    let mut codex = host.codex();
    let mut opencode = host.opencode();
    let mut antigravity = host.antigravity();
    let codex_rows = codex.transaction().unwrap();
    let opencode_rows = opencode.transaction().unwrap();
    let antigravity_rows = antigravity.transaction().unwrap();
    for number in 0..5000 {
        let id = format!("s-{number}");
        let minutes = number % 1440;
        host.claude(&id, minutes, &[user(&work, minutes, "x", json!({}))]);
        host.grok(&id, minutes, json!({}));
        codex_thread(&codex_rows, &id, minutes, &work);
        opencode_session(&opencode_rows, &id, minutes, &work);
        antigravity_session(&antigravity_rows, &id, minutes, &work);
    }
    codex_rows.commit().unwrap();
    opencode_rows.commit().unwrap();
    antigravity_rows.commit().unwrap();
    let started = Instant::now();
    let list = host.read(&ALL);
    assert!(started.elapsed() < SOURCE_DEADLINE);
    assert_eq!(list.failures, []);
    assert_eq!(list.records.len(), MAX_SESSIONS);
    assert!(list.truncated);
    for program in ALL {
        let list = host.read(&[program]);
        assert_eq!(list.records.len(), MAX_SESSIONS, "{program:?}");
        assert!(list.truncated, "{program:?}");
        // 200 of the newest: three or four sessions share each minute.
        assert!(list.records.iter().all(|r| r.updated_ms > ms(1360)));
    }
}

#[test]
fn exactly_a_full_list_is_not_truncated() {
    let host = Host::new();
    let store = host.codex();
    for number in 0..MAX_SESSIONS {
        codex_thread(&store, &format!("s-{number}"), 1, &host.work());
    }
    let list = host.read(&[Codex]);
    assert_eq!((list.records.len(), list.truncated), (MAX_SESSIONS, false));
    codex_thread(&store, "one-more", 1, &host.work());
    let list = host.read(&[Codex]);
    assert_eq!((list.records.len(), list.truncated), (MAX_SESSIONS, true));
}

// The boundary.

#[test]
fn conversations_never_surface_and_stores_stay_as_they_were() {
    let host = Host::new();
    let work = host.work();
    for (id, title) in [("titled", Some("Safe")), ("labeled", None)] {
        let first = if title.is_some() {
            MARKER
        } else {
            "Safe label"
        };
        let mut lines = vec![
            json!({"type": "summary", "summary": MARKER}),
            user(
                &work,
                1,
                first,
                json!({"toolUseResult": {"stdout": MARKER}}),
            ),
            assistant(&work, 2, MARKER),
            user(&work, 3, MARKER, json!({})),
            json!({"type": "last-prompt", "lastPrompt": MARKER}),
        ];
        lines.extend(title.map(|title| json!({"type": "custom-title", "customTitle": title})));
        host.claude(id, 4, &lines);
    }
    codex_thread(&host.codex(), "one", 1, &work);
    host.grok("one", 1, json!({}));
    let opencode = host.opencode();
    opencode_session(&opencode, "one", 1, &work);
    opencode
        .execute("INSERT INTO message VALUES ('m', ?1)", [MARKER])
        .unwrap();
    drop(opencode);
    antigravity_session(&host.antigravity(), "one", 1, &work);
    for file in [
        ".claude/.credentials.json",
        ".claude/history.jsonl",
        ".codex/auth.json",
        ".codex/sessions/rollout.jsonl",
        ".grok/auth.json",
        ".grok/sessions/%2Fwork/one/chat_history.jsonl",
        ".local/share/opencode/auth.json",
        ".gemini/oauth_creds.json",
        ".gemini/antigravity-cli/conversations/one.db",
    ] {
        let path = host.home.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, MARKER).unwrap();
    }
    let before = files(&host.root);
    let list = host.read(&ALL);
    assert_eq!(files(&host.root), before);
    assert_eq!(list.failures, []);
    assert_eq!(list.records.len(), 6);
    let text = serde_json::to_string(&list).unwrap();
    assert!(text.contains("Safe label"));
    assert!(!text.contains(MARKER));
    assert!(!format!("{list:?}").contains(MARKER));
}

// Deleting.

/// Identifiers of the shape Claude Code and Codex use.
const ONE: &str = "00000000-0000-4000-8000-000000000001";
const TWO: &str = "00000000-0000-4000-8000-000000000002";

#[test]
fn claude_deletes_one_conversation_and_its_folder_alone() {
    let host = Host::new();
    let work = host.work();
    for id in [ONE, TWO] {
        host.claude(id, 1, &[user(&work, 1, "prompt", json!({}))]);
        let data = host.claude_file(id).with_extension("").join("subagents");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("agent.jsonl"), "{}").unwrap();
    }
    // The same session under another project folder, as after a move.
    let copy = host
        .claude_root()
        .join(format!("projects/-moved/{ONE}.jsonl"));
    write_lines(&copy, 0, &[user(&work, 1, "prompt", json!({}))]);
    fs::write(
        host.claude_root()
            .join(format!("projects/-moved/{ONE}.txt")),
        "x",
    )
    .unwrap();
    let mut expected = files(&host.home);
    expected.retain(|path, _| {
        *path != copy
            && *path != host.claude_file(ONE)
            && !path.starts_with(host.claude_file(ONE).with_extension(""))
    });

    let delete = |id: &str| delete_session(Claude, id, None, &host.environment());
    assert_eq!(delete(ONE), SessionDeletion::Deleted);
    assert_eq!(files(&host.home), expected);
    assert!(!host.claude_file(ONE).with_extension("").exists());
    assert_eq!(host.ids(Claude), [TWO]);

    assert_eq!(delete(ONE), SessionDeletion::Failed, "nothing is left");
    // A stray file does not make a project's own folder a session.
    host.claude("memory", 1, &[user(&work, 1, "prompt", json!({}))]);
    let memory = host.claude_file("memory").with_extension("");
    fs::create_dir_all(&memory).unwrap();
    fs::write(memory.join("notes.md"), "x").unwrap();
    let expected = files(&host.home);
    for id in HOSTILE_IDS.into_iter().chain(["memory"]) {
        assert_eq!(delete(id), SessionDeletion::Failed, "{id:?}");
    }
    assert_eq!(files(&host.home), expected);
}

#[cfg(unix)]
#[test]
fn a_deletion_never_follows_a_link() {
    use std::os::unix::fs::symlink;
    const LINKED: &str = "00000000-0000-4000-8000-000000000003";
    const INSIDE: &str = "00000000-0000-4000-8000-000000000004";
    let host = Host::new();
    let outside = host.root.join("outside");
    // Beside the projects, still in the program's own folder.
    let inside = host.claude_root().join("keep");
    fs::create_dir_all(outside.join("data")).unwrap();
    fs::create_dir_all(&inside).unwrap();
    for file in [&format!("{LINKED}.jsonl"), "file.jsonl", "data/keep"] {
        fs::write(outside.join(file), "x").unwrap();
    }
    fs::write(inside.join(format!("{INSIDE}.jsonl")), "x").unwrap();
    host.claude(ONE, 1, &[user(&host.work(), 1, "p", json!({}))]);
    let project = host.claude_root().join("projects");
    symlink(outside.join("data"), project.join(format!("-work/{ONE}"))).unwrap();
    symlink(
        outside.join("file.jsonl"),
        project.join(format!("-work/{TWO}.jsonl")),
    )
    .unwrap();
    symlink(&outside, project.join("-linked")).unwrap();
    symlink(&inside, project.join("-inside")).unwrap();
    let before = (files(&outside), files(&inside));
    let delete = |id: &str| delete_session(Claude, id, None, &host.environment());
    assert_eq!(delete(LINKED), SessionDeletion::Failed);
    assert_eq!(delete(INSIDE), SessionDeletion::Failed);
    assert_eq!(delete(TWO), SessionDeletion::Failed);
    assert_eq!(delete(ONE), SessionDeletion::Deleted);
    assert_eq!((files(&outside), files(&inside)), before);
}

#[cfg(unix)]
#[test]
fn a_claude_deletion_that_removes_a_part_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let host = Host::new();
    let work = host.work();
    host.claude(ONE, 1, &[user(&work, 1, "prompt", json!({}))]);
    let locked = host.claude_root().join("projects/-locked");
    write_lines(
        &locked.join(format!("{ONE}.jsonl")),
        0,
        &[user(&work, 1, "prompt", json!({}))],
    );
    let mode = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o555);
    if fs::write(locked.join("probe"), "").is_ok() {
        // Root ignores the mode, so nothing can be made to fail.
        mode(0o755);
        return;
    }
    let delete = || delete_session(Claude, ONE, None, &host.environment());
    let (first, second) = (delete(), delete());
    mode(0o755);
    assert_eq!(first, SessionDeletion::Incomplete, "one copy is gone");
    assert_eq!(second, SessionDeletion::Failed, "nothing more was removed");
    assert_eq!(host.ids(Claude), [ONE], "it is still listed");
    assert_eq!(delete(), SessionDeletion::Deleted);
}

#[cfg(unix)]
#[test]
fn the_other_programs_run_their_own_deletion() {
    use std::os::unix::fs::PermissionsExt;
    let host = Host::new();
    let program = host.root.join("program");
    let script = |code: i32| {
        // Reading ends at once: nothing is there to answer.
        let text = format!(
            "#!/bin/sh\n[ \"$*\" = 'service status' ] && exec echo stopped\ncat\necho \"$PWD|$#|$*|$GIVEN|$PATH\" >> \"$HOME/runs\"\necho {MARKER}\nexit {code}\n"
        );
        fs::write(&program, text).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    };
    script(0);
    let mut environment = host.environment();
    environment.set("PATH", "/usr/bin:/bin");
    environment.set("GIVEN", "yes");
    let cases = [
        (Antigravity, "4|conversations clean --yes ID"),
        (Codex, "3|delete --force ID"),
        (Grok, "3|sessions delete ID"),
        (OpenCode, "3|session delete ID"),
    ];
    let home = fs::canonicalize(&host.home).unwrap();
    let mut expected = String::new();
    for (each, arguments) in cases {
        let outcome = delete_session(each, ONE, Some(&program), &environment);
        assert_eq!(outcome, SessionDeletion::Deleted, "{each:?}");
        let arguments = arguments.replace("ID", ONE);
        expected += &format!("{}|{arguments}|yes|/usr/bin:/bin\n", home.display());
    }
    // Codex would take a word for a session's title.
    for id in HOSTILE_IDS.into_iter().chain(["title"]) {
        assert_eq!(
            delete_session(Codex, id, Some(&program), &environment),
            SessionDeletion::Failed
        );
    }
    assert_eq!(
        fs::read_to_string(host.home.join("runs")).unwrap(),
        expected
    );
    script(1);
    assert_eq!(
        delete_session(Codex, ONE, Some(&program), &environment),
        SessionDeletion::Failed
    );
    for missing in [None, Some(host.root.join("absent"))] {
        assert_eq!(
            delete_session(Codex, ONE, missing.as_deref(), &environment),
            SessionDeletion::ProgramMissing
        );
    }
}

/// Antigravity skips a conversation that is open elsewhere and still exits
/// with success.
#[cfg(unix)]
#[test]
fn a_session_its_program_kept_is_not_reported_as_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let host = Host::new();
    let store = host.antigravity();
    antigravity_session(&store, ONE, 1, &host.work());
    let program = host.root.join("agy");
    fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let delete = |id| delete_session(Antigravity, id, Some(&program), &host.environment());
    assert_eq!(delete(ONE), SessionDeletion::Failed);
    store
        .execute("DELETE FROM conversation_summaries", [])
        .unwrap();
    assert_eq!(delete(ONE), SessionDeletion::Deleted);
    // Without a store to look in, nothing tells whether it went.
    store
        .execute("DROP TABLE conversation_summaries", [])
        .unwrap();
    assert_eq!(delete(ONE), SessionDeletion::NoAnswer);
}
