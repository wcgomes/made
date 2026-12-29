//! The MCP servers, and the times of a stored conversation.

use std::time::SystemTime;

use super::*;

const LIST: &str = "GET /api/mcp";
const CONNECT: &str = "/api/experimental/mcp/a%20b%2Fc/connect";
const DISCONNECT: &str = "/api/experimental/mcp/a%20b%2Fc/disconnect";
/// A name that needs care in an address.
const NAME: &str = "a b/c";

fn list(servers: &[(&str, &str)]) -> (u16, Value) {
    let server = |(name, status): &(&str, &str)| json!({ "name": name, "status": { "status": status }, "url": "https://MARKER-address" });
    let list: Vec<_> = servers.iter().map(server).collect();
    (
        200,
        json!({ "location": { "directory": FOLDER }, "data": list }),
    )
}

fn has(server: &Server, servers: &[(&str, &str)]) {
    let answers = &mut server.state().answers;
    answers.insert(LIST.into(), list(servers));
}

fn told(user: &User) -> Vec<(String, ServerState)> {
    let servers = user.conversation.servers().expect("a list");
    let list = servers.list.iter();
    list.map(|server| (server.name.as_str().to_owned(), server.state))
        .collect()
}

/// An open conversation whose servers were told.
fn with_servers(server: &Server, servers: &[(&str, &str)]) -> User {
    has(server, servers);
    let mut user = fresh(server);
    user.until("the servers", |user| user.conversation.servers().is_some());
    user
}

fn first(user: &User) -> &made_chat::Server {
    &user.conversation.servers().unwrap().list[0]
}

/// Waits for the end of a change.
fn changed(user: &mut User) {
    user.until("the end of the change", |user| !first(user).is_changing());
}

#[test]
fn the_servers_are_told_after_the_opening() {
    let server = Server::new();
    has(
        &server,
        &[
            ("works", "connected"),
            ("starts", "pending"),
            ("off", "disabled"),
            ("broken", "failed"),
            ("closed", "needs_auth"),
            ("new", "hologram"),
        ],
    );
    {
        let mut state = server.state();
        let data = &mut state.answers.get_mut(LIST).unwrap().1["data"];
        data[3]["status"]["error"] = "Connection closed".into();
        let data = data.as_array_mut().unwrap();
        data.extend([json!({ "name": "x" }), json!({ "status": {} }), json!(7)]);
        // The opening does not wait for it.
        state.held.push(LIST.into());
    }
    let mut user = fresh(&server);
    assert!(user.conversation.servers().is_none());
    server.state().held.clear();
    user.until("the servers", |user| user.conversation.servers().is_some());
    assert_eq!(
        told(&user),
        [
            ("works".into(), ServerState::Connected),
            ("starts".into(), ServerState::Connecting),
            ("off".into(), ServerState::Off),
            ("broken".into(), ServerState::Failed),
            ("closed".into(), ServerState::NeedsSignIn),
            ("new".into(), ServerState::On),
        ]
    );
    let servers = user.conversation.servers().unwrap();
    let kept = Kept::UntilRestart;
    assert_eq!(servers.switch, Some(Switch { kept }));
    let broken = &servers.list[3];
    assert_eq!(broken.error.as_ref().unwrap().as_str(), "Connection closed");
    assert!(broken.can_reconnect && !servers.list[0].can_reconnect);
    assert_eq!(servers.list[0].tools, None, "OpenCode does not tell");
    let asked = &server.asked("GET", "/api/mcp")[0];
    let work = server.asked("GET", "/api/model")[0].query.clone();
    assert_eq!(asked.query, work, "for this folder");
    let debug = format!("{:?}", user.log);
    for content in ["MARKER", "works", "Connection closed"] {
        assert!(!debug.contains(content), "{content}");
    }
}

#[test]
fn a_sign_of_the_service_leads_to_another_look() {
    let server = Server::new();
    let mut user = with_servers(&server, &[]);
    assert!(told(&user).is_empty(), "it has not read them yet");
    has(&server, &[("a", "connected")]);
    let changed = json!({ "server": "a" });
    server.says_of("/other", "mcp.status.changed", changed.clone());
    std::thread::sleep(Duration::from_millis(1200));
    user.settle();
    assert_eq!(server.asked("GET", "/api/mcp").len(), 1, "another folder");
    server.says_of(FOLDER, "mcp.status.changed", changed);
    user.until("the server", |user| !told(user).is_empty());

    has(&server, &[("a", "failed")]);
    let action = user.conversation.list_servers().unwrap();
    user.act(action);
    user.until("the failure", |user| {
        first(user).state == ServerState::Failed
    });
}

#[test]
fn a_server_is_turned_off_and_on() {
    let server = Server::new();
    let mut user = with_servers(&server, &[(NAME, "connected"), ("other", "connected")]);
    let off = user.conversation.switch_server(&NAME.into(), false);
    server.state().held.push(format!("POST {DISCONNECT}"));
    user.act(off.unwrap());
    let asked = server.wait_for("POST", DISCONNECT);
    assert_eq!(asked.query, server.asked("GET", "/api/mcp")[0].query);
    // While it takes its time, the conversation goes on, and a list from
    // before ends nothing.
    server.says_of(FOLDER, "mcp.status.changed", json!({ "server": NAME }));
    server.says("session.renamed", json!({ "title": "Meanwhile" }));
    user.until("the title", |user| {
        user.conversation.title() == Some(&"Meanwhile".into())
    });
    assert!(first(&user).is_changing());
    has(&server, &[(NAME, "disabled"), ("other", "connected")]);
    server.state().held.clear();
    changed(&mut user);
    assert_eq!(first(&user).state, ServerState::Off);
    assert_eq!(told(&user)[1].1, ServerState::Connected);
    assert!(first(&user).refused().is_none());

    has(&server, &[(NAME, "failed")]);
    let on = user.conversation.switch_server(&NAME.into(), true);
    user.act(on.unwrap());
    server.wait_for("POST", CONNECT);
    changed(&mut user);
    // The service says nothing about it when it is asked to connect.
    assert_eq!(first(&user).state, ServerState::Failed);

    has(&server, &[(NAME, "connected")]);
    let again = user.conversation.reconnect_server(&NAME.into());
    user.act(again.unwrap());
    changed(&mut user);
    assert_eq!(first(&user).state, ServerState::Connected);
    assert_eq!(server.asked("POST", CONNECT).len(), 2);
}

#[test]
fn a_change_that_fails_leaves_the_server_as_it_was() {
    let server = Server::new();
    let mut user = with_servers(&server, &[(NAME, "connected")]);
    let missing = json!({ "_tag": "McpServerNotFoundError", "message": "MCP server not found" });
    let address = format!("POST {DISCONNECT}");
    server
        .state()
        .answers
        .insert(address.clone(), (404, missing));
    let off = user.conversation.switch_server(&NAME.into(), false);
    user.act(off.unwrap());
    changed(&mut user);
    let error = first(&user).refused().expect("why");
    assert_eq!(*error.reason(), Reason::Refused);
    assert_eq!(error.detail().unwrap().as_str(), "MCP server not found");
    assert_eq!(first(&user).state, ServerState::Connected);

    // The service goes away in the middle and comes back.
    server.state().answers.remove(&address);
    server.state().hang_up.push(address);
    let off = user.conversation.switch_server(&NAME.into(), false);
    user.act(off.unwrap());
    changed(&mut user);
    assert_eq!(*first(&user).refused().unwrap().reason(), Reason::Ended);
    has(&server, &[(NAME, "disabled")]);
    server.drop_streams();
    user.until("the state", |user| first(user).state == ServerState::Off);
}

#[test]
fn without_a_list_the_conversation_goes_on() {
    for answer in [
        (404, json!({ "message": "nothing here" })),
        (500, json!({ "message": "broken" })),
        (200, json!({ "data": { "a": 1 } })),
        (200, json!([])),
        (200, json!("x")),
    ] {
        let server = Server::new();
        server.state().answers.insert(LIST.into(), answer);
        let mut user = fresh(&server);
        server.wait_for("GET", "/api/mcp");
        user.settle();
        assert!(user.conversation.servers().is_none());
        assert_eq!(server.state().streams_begun, 1, "nothing was lost");
        user.say("hello");
        deliver(&server);
        user.until("the message", |user| user.conversation.queue().is_empty());
        has(&server, &[("late", "connected")]);
        user.act(Action::ListServers);
        user.until("the servers", |user| user.conversation.servers().is_some());
    }
}

#[test]
fn its_own_command_shows_them_once() {
    let server = Server::new();
    let commands = json!({ "data": [{ "name": "mcps" }, { "name": "review" }] });
    let address = "GET /api/command".to_owned();
    server.state().answers.insert(address, (200, commands));
    let user = fresh(&server);
    let names = user.conversation.commands().iter();
    let names: Vec<_> = names.map(|command| command.name.as_str()).collect();
    assert_eq!(names, ["compact", "rename", "review", "pdf"]);
    let own = Typed::Own {
        function: Function::Servers,
        name: None,
    };
    assert_eq!(user.conversation.typed("/mcps"), own);
}

#[test]
fn a_history_says_when_things_were_said_and_done() {
    let at = |ms: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_millis(ms));
    let timed = |mut message: Value, time: Value| {
        message["time"] = time;
        message
    };
    let server = Server::new();
    let done = |id: &str| call(id, "read", json!({ "status": "completed", "input": {} }));
    let mut answer = said("m2", "Done");
    let parts = answer["content"].as_array_mut().unwrap();
    parts.push(timed(
        done("c1"),
        json!({ "created": 1, "completed": 3500 }),
    ));
    parts.push(done("c2"));
    parts.push(call(
        "c3",
        "read",
        json!({ "status": "running", "input": {} }),
    ));
    let thought = json!({ "type": "reasoning", "text": "Hm", "time": { "completed": 3200 } });
    parts.push(thought);
    let shell = json!({ "id": "m3", "type": "shell", "command": "ls", "status": "exited",
        "time": { "created": 5000, "completed": 6000 } });
    let mut messages: Vec<_> = (0..60)
        .map(|n| timed(message(&format!("o{n}"), "old"), json!({ "created": n })))
        .collect();
    messages.extend([
        timed(message("m1", "one"), json!({ "created": 2000 })),
        timed(answer, json!({ "created": 3000, "completed": 4000 })),
        shell,
        json!({ "id": "m4", "type": "compaction", "status": "completed", "time": { "created": 7000 } }),
        message("m5", "no time"),
        timed(message("m6", "odd"), json!({ "created": "soon" })),
    ]);
    server.state().messages.insert(SESSION.into(), messages);
    let mut user = fresh(&server);
    let time = |user: &User, id: &str| user.conversation.item(&id.into()).expect("an item").at;
    for (id, wanted) in [
        ("m1", at(2000)),
        ("m2/text/0", at(4000)),
        ("m2/thinking/0", at(3200)),
        ("m2/call/c1", at(3500)),
        ("m2/call/c2", at(4000)),
        ("m2/call/c3", None),
        ("m3", at(6000)),
        ("m4", at(7000)),
        ("m5", None),
        ("m6", None),
    ] {
        assert_eq!(time(&user, id), wanted, "{id}");
    }
    let older = user.conversation.load_older(None).unwrap();
    user.act(older);
    user.until("the older ones", |user| {
        user.conversation.item(&"o0".into()).is_some()
    });
    assert_eq!(time(&user, "o7"), at(7));
}
