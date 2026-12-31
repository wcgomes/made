//! The shared server of Codex, which the connection finds and never runs.

use std::net::TcpListener;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::Arc;

use made_chat::*;
use serde_json::{json, Value};

use crate::peer::{open_in, with, Chat, Peer, LIMIT, THREAD};

/// A server where Codex would have its own, with a link to a short name as
/// Codex leaves it.
fn listen(home: &Path) -> UnixListener {
    let socket = codex::server::socket(&home.join("codex"));
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let short = home.join("s");
    let listener = UnixListener::bind(&short).unwrap();
    std::os::unix::fs::symlink(&short, &socket).unwrap();
    listener
}

fn accept(listener: &UnixListener) -> Peer {
    let (stream, _): (UnixStream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    Peer::Server(Box::new(tungstenite::accept(stream).unwrap()))
}

pub fn joined(conversation: Option<&str>) -> (Chat, UnixListener) {
    let home = tempfile::tempdir().unwrap();
    let listener = listen(home.path());
    // A program would connect here.
    let mut open = open_in(home.path(), 1);
    open.program = "/nowhere/codex".into();
    open.conversation = conversation.map(Into::into);
    let (sender, events) = channel();
    let connection = codex::open(open, sender, Arc::new(|_| {})).unwrap();
    let peer = accept(&listener);
    let mut chat = Chat::with(home, connection, events, peer);
    chat.greet();
    (chat, listener)
}

/// Codex as a script: `starts` is what its server's start does, and all else
/// is the scripted program.
fn program(home: &Path, starts: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let program = home.join("codex-program");
    let agent = env!("CARGO_BIN_EXE_made-chat-scripted-agent");
    let script = format!(
        "#!/bin/sh\nif [ \"$1 $2 $3\" = \"app-server daemon start\" ]; then\n{starts}\nfi\n\
         exec '{agent}' \"$@\"\n"
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    program
}

#[test]
fn a_lasting_conversation_has_codex_start_its_server() {
    let home = tempfile::tempdir().unwrap();
    let mut open = open_in(home.path(), 1);
    // It gets Codex's folder and nothing of the conversation.
    let told = home.path().join("told");
    open.program = program(
        home.path(),
        &format!(
            "echo \"$CODEX_HOME $MADE_TEST_PORT.\" > '{0}.new'; mv '{0}.new' '{0}'\n\
             while [ ! -e \"$CODEX_HOME/app-server-control/app-server-control.sock\" ]; \
             do sleep 0.01; done; exit 0",
            told.display()
        ),
    );
    let (sender, events) = channel();
    let connection = codex::open_lasting(open, sender, Arc::new(|_| {})).unwrap();
    let deadline = std::time::Instant::now() + LIMIT;
    while !told.exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let listener = listen(home.path());
    let peer = accept(&listener);
    let codex = home.path().join("codex");
    assert_eq!(
        std::fs::read_to_string(told).unwrap(),
        format!("{} .\n", codex.display())
    );
    let mut chat = Chat::with(home, connection, events, peer);
    chat.greet();
    chat.expect("thread/start");
    assert!(chat.connection.as_ref().unwrap().outlives_tab());
}

#[test]
fn a_lasting_conversation_runs_in_its_own_process_where_no_server_starts() {
    let home = tempfile::tempdir().unwrap();
    let agent = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut open = open_in(home.path(), agent.local_addr().unwrap().port());
    open.program = program(home.path(), "exit 1");
    let (sender, _events) = channel();
    let connection = codex::open_lasting(open, sender, Arc::new(|_| {})).unwrap();
    let (program, _) = agent.accept().unwrap();
    let mut start = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(program), &mut start).unwrap();
    let start: Value = serde_json::from_str(&start).unwrap();
    assert_eq!(start["arguments"], json!(["-c", "made=1", "app-server"]));
    assert!(!connection.outlives_tab());
}

fn others(chat: &mut Chat) {
    for (method, params) in [
        ("turn/started", json!({ "turn": { "id": "other" } })),
        (
            "item/completed",
            json!({ "item": { "type": "agentMessage", "id": "o1", "text": "x" } }),
        ),
        ("warning", json!({ "message": "of another" })),
    ] {
        chat.say(method, with(params, json!({ "threadId": "other" })));
    }
    for (id, method) in [
        (90, "item/commandExecution/requestApproval"),
        (91, "item/new/request"),
    ] {
        chat.request(
            json!(id),
            method,
            json!({ "threadId": "other", "command": "ls", "itemId": "x" }),
        );
    }
    chat.peer
        .say(&json!({ "id": 92, "method": "attestation/generate", "params": {} }));
}

#[test]
fn a_server_that_runs_is_used_and_only_left() {
    let (mut chat, _listener) = joined(None);
    let asked = chat.expect("thread/start");
    chat.begin_thread(&asked, json!({}));
    chat.lists();
    chat.idle(Outcome::None);
    chat.ask("Hello");
    others(&mut chat);
    chat.item(
        "completed",
        json!({ "type": "agentMessage", "id": "a1", "text": "Good day" }),
    );
    // A message of another window on the same conversation.
    chat.item(
        "completed",
        json!({ "type": "userMessage", "id": "u5", "clientId": "tui-1",
                "content": [{ "type": "text", "text": "From there" }] }),
    );
    chat.request(
        json!(7),
        "item/commandExecution/requestApproval",
        json!({ "command": "ls", "itemId": "c1" }),
    );
    chat.until(|chat| chat.needs_attention());
    assert_eq!(chat.conversation.items(None).len(), 3);
    assert_eq!(chat.conversation.requests().len(), 1);
    chat.choose("allow");
    // The next thing it hears: nothing was answered for the others.
    assert_eq!(chat.hear()["id"], 7);

    // Leaving answers nothing and stops nothing.
    chat.request(
        json!(8),
        "item/commandExecution/requestApproval",
        json!({ "command": "ls", "itemId": "c2" }),
    );
    chat.until(|chat| chat.needs_attention());
    let connection = chat.connection.take().unwrap();
    let closing = std::thread::spawn(move || connection.close(LIMIT));
    assert_eq!(
        chat.expect("thread/unsubscribe")["params"],
        json!({ "threadId": THREAD })
    );
    let Peer::Server(server) = &mut chat.peer else {
        panic!("not the server");
    };
    assert!(matches!(server.read(), Ok(tungstenite::Message::Close(_))));
    drop(chat.peer);
    closing.join().unwrap();
}

#[test]
fn a_running_conversation_is_joined_with_its_requests_and_tasks() {
    let (mut chat, _listener) = joined(Some(THREAD));
    let page = chat.resume(json!({ "type": "active", "activeFlags": ["waitingOnApproval"] }));
    chat.request(
        json!(3),
        "item/commandExecution/requestApproval",
        json!({ "itemId": "c1", "command": "make test" }),
    );
    let items: Value = json!([
        { "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "Go" }] },
        { "type": "subAgentActivity", "id": "s1", "kind": "started",
          "agentThreadId": "agent-1", "agentPath": "/root/helper" },
        { "type": "agentMessage", "id": "q1", "text": "x", "delivery": "async",
          "questions": [{ "title": "Which?", "options": ["A", "B"] }] },
        { "type": "commandExecution", "id": "c1", "command": "make test", "cwd": "/work",
          "status": "inProgress", "commandActions": [] },
    ]);
    chat.answer(
        &page,
        json!({ "data": [{ "id": "turn-1", "status": "inProgress", "items": items }] }),
    );
    let read = chat.expect("thread/read");
    chat.answer(
        &read,
        json!({ "thread": { "id": "agent-1", "status": { "type": "active", "activeFlags": [] } } }),
    );
    let terminals = chat.expect("thread/backgroundTerminals/list");
    chat.answer(
        &terminals,
        json!({ "data": [{ "itemId": "old", "processId": "9", "command": "serve", "cwd": "/" }] }),
    );
    let join = chat.expect("thread/resume");
    assert_eq!(join["params"]["threadId"], "agent-1");
    chat.answer(
        &join,
        json!({ "thread": { "id": "agent-1", "status": { "type": "active" } } }),
    );
    let steps = chat.expect("thread/turns/list");
    chat.answer(
        &steps,
        json!({ "data": [{ "id": "x1", "status": "inProgress", "items": [
            { "type": "agentMessage", "id": "m1", "text": "Looking" }] }] }),
    );
    let task = TaskId::from("agent-1");
    chat.until(|chat| chat.items(Some(&task)).len() == 1 && chat.tasks().len() == 2);
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    assert_eq!(
        chat.conversation.requests().len(),
        2,
        "permission and question"
    );
    let helper = chat.conversation.task(&task).unwrap();
    assert!(helper.state == TaskState::Running && helper.can_stop);
    assert!(chat.conversation.task(&"old".into()).unwrap().can_stop);
    assert_eq!(chat.shown("c1").state, ItemState::Running);

    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    assert_eq!(chat.expect("turn/interrupt")["params"]["turnId"], "turn-1");
    chat.finish("interrupted");
    chat.idle(Outcome::Stopped);
}

#[test]
fn a_lost_server_ends_the_connection() {
    let (mut chat, _listener) = joined(None);
    let asked = chat.expect("thread/start");
    chat.begin_thread(&asked, json!({}));
    chat.lists();
    chat.idle(Outcome::None);
    let Peer::Server(server) = &mut chat.peer else {
        panic!("not the server");
    };
    server.get_mut().shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(*chat.ended().reason(), Reason::Ended);
    chat.connection.take().unwrap().close(LIMIT);
}

#[test]
fn without_an_answer_a_process_of_its_own_is_used() {
    let home = tempfile::tempdir().unwrap();
    // The socket stayed and nobody listens.
    drop(listen(home.path()));
    let program = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let open = open_in(home.path(), program.local_addr().unwrap().port());
    let (sender, events) = channel();
    let connection = codex::open(open, sender, Arc::new(|_| {})).unwrap();
    let peer = Chat::accept(&program);
    let mut chat = Chat::with(home, connection, events, peer);
    chat.start = chat.hear();
    chat.greet();
    let asked = chat.expect("thread/start");
    chat.begin_thread(&asked, json!({}));
    chat.lists();
    chat.idle(Outcome::None);
    chat.peer.order("child");
    let _child = chat.hear();
    chat.connection.take().unwrap().close(LIMIT);

    // Without either, the reason arrives as an event.
    let home = tempfile::tempdir().unwrap();
    drop(listen(home.path()));
    let mut open = open_in(home.path(), 1);
    open.program = "/nowhere/codex".into();
    let (sender, events) = channel();
    let _connection = codex::open(open, sender, Arc::new(|_| {})).unwrap();
    match events.recv_timeout(LIMIT).unwrap() {
        Event::Activity(Activity::Ended(error)) => assert_eq!(*error.reason(), Reason::NotStarted),
        _ => panic!("not the end"),
    }
}

#[test]
fn a_look_from_outside_reads_and_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let mut open = open_in(home.path(), 1);
    open.program = "/nowhere/codex".into();
    open.conversation = Some(THREAD.into());
    assert!(codex::look(&open).is_none(), "no server runs");

    let listener = listen(home.path());
    let looking = std::thread::spawn(move || codex::look(&open));
    let mut peer = accept(&listener);
    let asked = peer.hear().unwrap();
    assert_eq!(asked["method"], "initialize");
    peer.say(&json!({ "id": asked["id"], "result": {} }));
    assert_eq!(peer.hear().unwrap()["method"], "initialized");
    let asked = peer.hear().unwrap();
    assert_eq!(asked["method"], "thread/turns/list");
    assert_eq!(asked["params"]["threadId"], THREAD);
    let said = json!({ "type": "agentMessage", "id": "a", "text": "[page](page.html)" });
    let turn = json!({ "id": "t", "status": "completed", "items": [said] });
    peer.say(&json!({ "id": asked["id"], "result": { "data": [turn], "nextCursor": null } }));
    let found = looking.join().unwrap().unwrap();
    assert_eq!((found.items.len(), found.whole), (1, true));
    assert!(peer.hear().is_none(), "it asked for more");
}
