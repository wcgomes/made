//! The MCP servers, and the times of a stored conversation.

use super::*;

use std::time::SystemTime;

/// Servers as the program tells them, with what nobody here shows.
fn told(servers: &[(&str, &str)]) -> Value {
    let server = |(name, status): &(&str, &str)| {
        json!({
            "name": name, "status": status, "scope": "project",
            "config": { "command": "MARKER-command", "env": { "KEY": "MARKER-key" } },
            "tools": [{ "name": "one" }, { "name": "two" }],
        })
    };
    json!({ "mcpServers": servers.iter().map(server).collect::<Vec<_>>() })
}

impl Chat {
    /// The next question about the servers.
    pub(super) fn asked_servers(&mut self) -> Value {
        while self.servers.is_none() {
            let message = self.hear_all();
            match message["request"]["subtype"].as_str() {
                Some("mcp_status") => self.servers = Some(message),
                Some("get_context_usage") => self.context = Some(message),
                Some("get_session_cost") => self.cost = Some(message),
                Some("generate_session_title") => self.naming.push(message),
                _ => panic!("{message}"),
            }
        }
        self.servers.take().unwrap()
    }

    /// Answers it, and waits for the list.
    fn tell_servers(&mut self, servers: &[(&str, &str)]) {
        let asked = self.asked_servers();
        assert_eq!(asked["request"], json!({ "subtype": "mcp_status" }));
        let before = self.lists();
        self.respond(&asked, told(servers));
        while self.lists() == before {
            self.next_event();
        }
    }

    fn next_event(&mut self) {
        let event = self.events.recv_timeout(LIMIT).expect("an event");
        self.seen.push(event.clone());
        self.conversation.apply(event);
    }

    /// How many lists were told.
    fn lists(&self) -> usize {
        let is_list = |event: &&Event| matches!(event, Event::Servers(_));
        self.seen.iter().filter(is_list).count()
    }

    fn server(&self, name: &str) -> &Server {
        let list = &self.conversation.servers().expect("a list").list;
        let is_it = |server: &&Server| server.name.as_str() == name;
        list.iter().find(is_it).expect("a known server")
    }

    fn switch(&mut self, name: &str, on: bool) -> Value {
        let action = self.conversation.switch_server(&name.into(), on);
        self.act(action.expect("may be switched"));
        self.hear()
    }

    /// Everything that was said before has arrived.
    fn mark(&mut self, title: &str) {
        self.system("session_title_changed", json!({ "title": title }));
        self.until(|chat| chat.title().is_some_and(|known| known.as_str() == title));
    }
}

fn with_servers(servers: &[(&str, &str)]) -> Chat {
    let mut chat = Chat::new();
    chat.tell_servers(servers);
    chat
}

#[test]
fn the_servers_are_told_after_the_opening() {
    let mut chat = Chat::new();
    assert!(
        chat.conversation.servers().is_none(),
        "nothing waits for it"
    );
    let asked = chat.asked_servers();
    let mut body = told(&[
        ("works", "connected"),
        ("starts", "pending"),
        ("closed", "needs-auth"),
        ("broken", "failed"),
        ("off", "disabled"),
        ("new", "hologram"),
    ]);
    body["mcpServers"][3]["error"] = "Connection closed".into();
    let list = body["mcpServers"].as_array_mut().unwrap();
    list.extend([
        json!({ "status": "failed" }),
        json!({ "name": "x" }),
        json!(7),
    ]);
    chat.respond(&asked, body);
    chat.until(|chat| chat.servers().is_some());
    let servers = chat.conversation.servers().unwrap();
    let kept = Kept::Project;
    assert_eq!(servers.switch, Some(Switch { kept }));
    let states: Vec<_> = servers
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
            ("off", ServerState::Off),
            ("new", ServerState::On),
        ]
    );
    let broken = chat.server("broken");
    assert_eq!(broken.error.as_ref().unwrap().as_str(), "Connection closed");
    assert!(broken.can_reconnect && !chat.server("works").can_reconnect);
    assert_eq!(chat.server("works").tools, Some(2));
    assert_eq!(broken.tools, None);
    let debug = format!("{:?}", chat.seen);
    for content in ["MARKER", "works", "Connection closed"] {
        assert!(!debug.contains(content), "{content}");
    }

    // It is asked again for the one that connects, without the user.
    chat.tell_servers(&[("starts", "connected")]);
    assert_eq!(chat.server("starts").state, ServerState::Connected);
    // And then no more, until something happens.
    std::thread::sleep(Duration::from_millis(1500));
    chat.ask("Work");
    assert!(chat.servers.is_none());
    let list = chat.conversation.list_servers().unwrap();
    chat.act(list);
    chat.tell_servers(&[]);
    assert!(chat.conversation.servers().unwrap().list.is_empty());
}

#[test]
fn a_server_is_turned_off_and_on() {
    let mut chat = with_servers(&[("a b", "connected"), ("other", "connected")]);
    for (on, status, state) in [
        (false, "disabled", ServerState::Off),
        (true, "connected", ServerState::Connected),
    ] {
        let asked = chat.switch("a b", on);
        assert_eq!(
            asked["request"],
            json!({ "subtype": "mcp_toggle", "serverName": "a b", "enabled": on })
        );
        assert!(chat.server("a b").is_changing());
        chat.respond(&asked, Value::Null);
        chat.tell_servers(&[("a b", status), ("other", "connected")]);
        assert!(!chat.server("a b").is_changing());
        assert_eq!(chat.server("a b").state, state);
    }

    // A list that was asked for before a change says nothing about it.
    let list = chat.conversation.list_servers().unwrap();
    chat.act(list);
    let early = chat.asked_servers();
    let asked = chat.switch("a b", false);
    let lists = chat.lists();
    chat.respond(&early, told(&[("a b", "connected")]));
    chat.mark("Early");
    assert_eq!(chat.lists(), lists);
    assert!(chat.server("a b").is_changing());
    chat.respond(&asked, Value::Null);
    chat.tell_servers(&[("a b", "disabled")]);
    assert_eq!(chat.server("a b").state, ServerState::Off);
}

#[test]
fn a_change_that_fails_leaves_the_server_as_it_was() {
    let mut chat = with_servers(&[("gone", "connected"), ("broken", "failed")]);
    let asked = chat.switch("gone", false);
    chat.respond_error(&asked, "Server not found: gone");
    chat.until(|chat| !chat.servers().unwrap().list[0].is_changing());
    let error = chat.server("gone").refused().expect("why");
    assert_eq!(*error.reason(), Reason::Refused);
    assert_eq!(error.detail().unwrap().as_str(), "Server not found: gone");
    assert_eq!(chat.server("gone").state, ServerState::Connected);

    let reconnect = |chat: &mut Chat| {
        let action = chat.conversation.reconnect_server(&"broken".into());
        chat.act(action.expect("may be connected again"));
        let asked = chat.hear();
        assert_eq!(
            asked["request"],
            json!({ "subtype": "mcp_reconnect", "serverName": "broken" })
        );
        asked
    };
    let asked = reconnect(&mut chat);
    chat.respond_error(&asked, "Connection closed");
    chat.until(|chat| !chat.servers().unwrap().list[1].is_changing());
    assert!(chat.server("broken").refused().is_some());
    let asked = reconnect(&mut chat);
    chat.respond(&asked, Value::Null);
    chat.tell_servers(&[("gone", "connected"), ("broken", "connected")]);
    assert_eq!(chat.server("broken").state, ServerState::Connected);
    assert!(chat.server("broken").refused().is_none());

    // It was done, but nobody knows what came of it.
    let asked = chat.switch("gone", false);
    chat.respond(&asked, Value::Null);
    let asked = chat.asked_servers();
    chat.respond(&asked, json!({ "mcpServers": "none" }));
    chat.until(|chat| !chat.servers().unwrap().list[0].is_changing());
    let error = chat.server("gone").refused().expect("why");
    assert_eq!(*error.reason(), Reason::Protocol);
}

#[test]
fn the_end_of_an_answer_shows_what_changed() {
    let mut chat = with_servers(&[("a", "connected")]);
    let sent = chat.ask("Work");
    chat.begin();
    chat.fate(&sent, "completed");
    chat.finish(json!({}));
    chat.idle(Outcome::Completed);
    let asked = chat.asked_servers();
    let lists = chat.lists();
    chat.respond(&asked, told(&[("a", "connected")]));
    chat.mark("Same");
    assert_eq!(chat.lists(), lists, "the same is not told again");
    let sent = chat.ask("More");
    chat.begin();
    chat.fate(&sent, "completed");
    chat.finish(json!({}));
    chat.tell_servers(&[("a", "failed")]);
    assert_eq!(chat.server("a").state, ServerState::Failed);
}

#[test]
fn without_a_list_the_conversation_goes_on() {
    for answer in [
        None,
        Some(json!({})),
        Some(json!({ "mcpServers": { "a": 1 } })),
        Some(json!({ "mcpServers": [], "filler": "x".repeat(9 << 20) })),
    ] {
        let mut chat = Chat::new();
        let asked = chat.asked_servers();
        match answer {
            None => chat.respond_error(&asked, "Unsupported control request subtype"),
            Some(body) => chat.respond(&asked, body),
        }
        chat.mark("On");
        assert!(chat.conversation.servers().is_none());
        let sent = chat.ask("Work");
        chat.begin();
        chat.fate(&sent, "completed");
        chat.finish(json!({}));
        chat.idle(Outcome::Completed);
        chat.ask("More");
        assert!(chat.servers.is_none(), "it is not asked in vain");
        chat.act(Action::ListServers);
        chat.tell_servers(&[("late", "connected")]);
        assert_eq!(chat.lists(), 1);
    }
}

#[test]
fn its_own_command_shows_them_once() {
    let mut chat = Chat::start(|_| {});
    chat.greet(json!({ "commands": [
        { "name": "mcp", "description": "Manage", "builtin": true },
        { "name": "compact", "description": "", "builtin": true },
    ] }));
    chat.until(|chat| !chat.commands().is_empty());
    let names: Vec<_> = chat.conversation.commands().iter().collect();
    assert_eq!(names.len(), 1, "only the other one");
    let function = Function::Servers;
    let own = Typed::Own {
        function,
        name: None,
    };
    assert_eq!(chat.conversation.typed("/mcp"), own);
    assert_eq!(chat.conversation.typed("/mcp add x"), Typed::OnlyThere);
}

fn at(second: u64) -> Option<SystemTime> {
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600 + second))
}

fn dated(second: u64, line: Value) -> Value {
    let time = format!("2026-01-01T00:{:02}:{:02}.000Z", second / 60, second % 60);
    with(line, json!({ "timestamp": time }))
}

#[test]
fn a_history_says_when_things_were_said_and_done() {
    let mut store = Store::new();
    let user =
        |text: &str| json!({ "type": "user", "message": { "role": "user", "content": text } });
    let text = |id: &str| answer(id, json!({ "type": "text", "text": "So" }));
    for number in 0..200 {
        store.add(&format!("old-{number}"), dated(number, user("Old")));
    }
    store.add("u1", dated(300, user("One")));
    store.add("a1", dated(301, text("a1")));
    for call in ["t1", "t2"] {
        let block = called(call, "Bash", json!({ "command": "ls" }));
        store.add(&format!("a-{call}"), dated(302, answer(call, block)));
    }
    store.add("r1", dated(309, result("t1", "files", json!({}))));
    let queued = json!({ "type": "attachment", "attachment": {
        "type": "queued_command", "prompt": "Also", "commandMode": "prompt", "source_uuid": "q1" } });
    store.add("x1", dated(310, queued));
    let compacted = json!({ "type": "system", "subtype": "compact_boundary", "content": "Short" });
    store.add("c1", dated(311, compacted));
    store.add("u2", with(user("No time"), json!({ "timestamp": null })));
    store.add("u3", with(user("No time"), json!({ "timestamp": "soon" })));
    let mut chat = store.open();
    for (id, time) in [
        ("u1", at(300)),
        ("a1:0", at(301)),
        ("t1", at(309)),
        ("t2", None),
        ("q1", at(310)),
        ("c1", at(311)),
        ("u2", None),
        ("u3", None),
    ] {
        assert_eq!(chat.item(id).at, time, "{id}");
    }
    chat.load_all();
    assert_eq!(chat.item("old-0").at, at(0));
    assert_eq!(chat.item("old-61").at, at(61));
}
