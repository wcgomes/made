//! The MCP servers, and the times of a stored conversation.

use std::time::{Duration, SystemTime};

use super::*;

/// A server as Codex tells it, with what nobody here shows.
fn server(name: &str, status: Value) -> Value {
    json!({
        "name": name, "runtimeStatus": status, "authStatus": "unsupported",
        "httpUrl": "https://MARKER-address/mcp", "toolsError": null,
        "tools": { "one": { "name": "one" }, "two": { "name": "two" } },
    })
}

fn servers(servers: &[(&str, &str)]) -> Value {
    let list = servers
        .iter()
        .map(|(name, status)| server(name, json!(status)));
    json!({ "data": list.collect::<Vec<_>>(), "nextCursor": null })
}

impl Chat {
    /// The next question about the servers.
    fn asked_servers(&mut self) -> Value {
        if let Some(asked) = self.servers.take() {
            return asked;
        }
        let asked = self.peer.hear().expect("the connection ended");
        assert_eq!(asked["method"], "mcpServerStatus/list");
        asked
    }

    fn state(&self, name: &str) -> Option<ServerState> {
        let servers = self.conversation.servers()?;
        let mut list = servers.list.iter();
        let server = list.find(|server| server.name.as_str() == name)?;
        Some(server.state)
    }
}

#[test]
fn the_servers_are_told_after_the_opening() {
    let mut chat = Chat::new();
    assert!(
        chat.conversation.servers().is_none(),
        "nothing waits for it"
    );
    let asked = chat.asked_servers();
    assert_eq!(
        asked["params"],
        json!({ "threadId": THREAD, "detail": "toolsAndAuthOnly" })
    );
    let mut first = servers(&[
        ("works", "connected"),
        ("starts", "starting"),
        ("closed", "authenticationRequired"),
        ("broken", "failed"),
    ]);
    first["data"][3]["toolsError"] = "Connection closed".into();
    first["data"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "x": 1 }));
    first["nextCursor"] = "page-2".into();
    chat.answer(&asked, first);
    let asked = chat.asked_servers();
    assert_eq!(asked["params"]["cursor"], "page-2");
    let mut second = servers(&[
        ("given-up", "cancelled"),
        ("off", "disabled"),
        ("later", "notStarted"),
        ("new", "hologram"),
    ]);
    let unknown = server("unknown", Value::Null);
    second["data"].as_array_mut().unwrap().push(unknown);
    chat.answer(&asked, second);
    chat.until(|chat| chat.servers().is_some());
    let told = chat.conversation.servers().unwrap();
    assert_eq!(told.switch, None, "Codex has none");
    let states: Vec<_> = told
        .list
        .iter()
        .map(|server| (server.name.as_str(), server.state))
        .collect();
    assert_eq!(
        states,
        [
            ("works", ServerState::Connected),
            ("starts", ServerState::Connecting),
            ("closed", ServerState::NeedsSignIn),
            ("broken", ServerState::Failed),
            ("given-up", ServerState::Failed),
            ("off", ServerState::Off),
            ("later", ServerState::On),
            ("new", ServerState::On),
            ("unknown", ServerState::On),
        ]
    );
    assert_eq!(told.list[0].tools, Some(2));
    assert_eq!(told.list[3].tools, None);
    let error = told.list[3].error.as_ref().unwrap();
    assert_eq!(error.as_str(), "Connection closed");
    assert!(told.list.iter().all(|server| !server.can_reconnect));
    let debug = format!("{:?}", chat.seen);
    for content in ["MARKER", "works", "Connection closed"] {
        assert!(!debug.contains(content), "{content}");
    }
}

#[test]
fn codex_says_when_one_changed() {
    let mut chat = Chat::new();
    let asked = chat.asked_servers();
    chat.answer(&asked, servers(&[("a", "starting"), ("b", "starting")]));
    chat.until(|chat| chat.servers().is_some());
    let changed = |chat: &mut Chat, name: &str, status: &str, error: Value| {
        let params = json!({ "name": name, "status": status, "error": error });
        chat.say("mcpServer/startupStatus/updated", params);
    };
    // Those of another conversation are not told here.
    chat.say(
        "mcpServer/startupStatus/updated",
        json!({ "threadId": "other", "name": "a", "status": "failed", "error": "Other" }),
    );
    changed(&mut chat, "a", "ready", Value::Null);
    changed(&mut chat, "b", "failed", json!("No such program"));
    let asked = chat.asked_servers();
    chat.answer(&asked, servers(&[("a", "connected"), ("b", "failed")]));
    chat.until(|chat| chat.servers().unwrap().list[1].state == ServerState::Failed);
    assert_eq!(chat.state("a"), Some(ServerState::Connected));
    let list = &chat.conversation.servers().unwrap().list;
    assert_eq!(list[1].error.as_ref().unwrap().as_str(), "No such program");
    // One question for both.
    chat.ask("Go");
    assert!(chat.servers.is_none());

    let list = chat.conversation.list_servers().unwrap();
    chat.act(list);
    let asked = chat.asked_servers();
    chat.answer(&asked, servers(&[]));
    chat.until(|chat| chat.servers().unwrap().list.is_empty());
}

#[test]
fn nothing_can_be_switched_or_connected_again() {
    let mut chat = Chat::new();
    let asked = chat.asked_servers();
    chat.answer(&asked, servers(&[("a", "failed")]));
    chat.until(|chat| chat.servers().is_some());
    assert!(chat
        .conversation
        .switch_server(&"a".into(), false)
        .is_none());
    assert!(chat.conversation.reconnect_server(&"a".into()).is_none());
    let server = ServerId::from("a");
    for action in [
        Action::SwitchServer {
            server: server.clone(),
            on: false,
        },
        Action::ReconnectServer(server),
    ] {
        let before = chat.seen.len();
        chat.act(action);
        chat.sync();
        let refused = |event: &&Event| matches!(event, Event::ServerRefused { .. });
        assert_eq!(chat.seen[before..].iter().filter(refused).count(), 1);
    }
}

#[test]
fn without_a_list_the_conversation_goes_on() {
    for answer in [
        None,
        Some(json!({})),
        Some(json!({ "data": { "a": 1 } })),
        Some(json!({ "data": [], "filler": "x".repeat(9 << 20) })),
    ] {
        let mut chat = Chat::new();
        let asked = chat.asked_servers();
        match answer {
            None => chat.refuse(&asked, "Invalid request: unknown variant"),
            Some(answer) => chat.answer(&asked, answer),
        }
        chat.sync();
        assert!(chat.conversation.servers().is_none());
        chat.ask("Go");
        chat.act(Action::ListServers);
        let asked = chat.asked_servers();
        chat.answer(&asked, servers(&[("late", "connected")]));
        chat.until(|chat| chat.servers().is_some());
    }
}

#[test]
fn a_list_whose_pages_never_end_is_told_all_the_same() {
    let mut chat = Chat::new();
    for page in 0..2 {
        let asked = chat.asked_servers();
        let list = (0..150).map(|at| server(&format!("s{page}-{at}"), json!("connected")));
        let list: Vec<_> = list.collect();
        chat.answer(&asked, json!({ "data": list, "nextCursor": "again" }));
    }
    chat.until(|chat| chat.servers().is_some());
    assert_eq!(chat.conversation.servers().unwrap().list.len(), 200);
}

#[test]
fn a_history_says_when_things_were_said_and_done() {
    let at = |ms: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_millis(ms));
    let (mut chat, page) = Chat::resuming(|_| {});
    let user = |id: &str| {
        json!({ "type": "userMessage", "id": id, "clientId": null,
                "content": [{ "type": "text", "text": "Hi" }] })
    };
    let times = json!({ "startedAtMs": 1_500_000, "completedAtMs": 1_600_000 });
    let turns = json!([
        { "id": "t3", "status": "completed", "items": [user("u3"), message("a3", "No time")] },
        { "id": "t2", "status": "failed", "startedAt": 1000, "completedAt": 2000,
          "error": { "message": "Too much" },
          "items": [
            user("u2"),
            command("c1", "completed", times.clone()),
            command("c2", "inProgress", json!({})),
            message("a2", "Done"),
            with(user("j2"), times),
          ] },
    ]);
    chat.answer(&page, json!({ "data": turns, "nextCursor": "older" }));
    chat.expect("thread/backgroundTerminals/list");
    chat.idle(Outcome::None);
    for (id, time) in [
        ("u2", at(1_000_000)),
        ("c1", at(1_600_000)),
        ("c2", None),
        ("a2", at(2_000_000)),
        ("j2", at(1_500_000)),
        ("error-t2", at(2_000_000)),
        ("u3", None),
        ("a3", None),
    ] {
        assert_eq!(chat.shown(id).at, time, "{id}");
    }
    let action = chat.conversation.load_older(None).unwrap();
    chat.act(action);
    let page = chat.expect("thread/turns/list");
    let old = json!({ "id": "t1", "status": "completed", "startedAt": 5, "completedAt": 6,
        "items": [user("u1"), message("a1", "Old")] });
    chat.answer(&page, json!({ "data": [old], "nextCursor": null }));
    chat.until(|chat| chat.item(&"u1".into()).is_some());
    assert_eq!(chat.shown("u1").at, at(5000));
    assert_eq!(chat.shown("a1").at, at(6000));
}
