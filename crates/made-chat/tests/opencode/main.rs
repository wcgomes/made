//! The connection to OpenCode against a scripted service.

mod real;
mod rewind;
mod server;
mod servers;

use std::time::{Duration, Instant};

use made_chat::*;
use serde_json::{json, Value};
use server::{model, service_file, Server, User, FOLDER, PASSWORD, SESSION};

fn message(id: &str, text: &str) -> Value {
    json!({ "id": id, "type": "user", "text": text })
}

fn said(id: &str, text: &str) -> Value {
    json!({
        "id": id, "type": "assistant", "time": { "completed": 5 }, "finish": "stop",
        "content": [{ "type": "text", "text": text }],
    })
}

fn call(id: &str, name: &str, state: Value) -> Value {
    json!({ "type": "tool", "id": id, "name": name, "state": state })
}

fn step(message: &str) -> Value {
    json!({ "assistantMessageID": message })
}

fn text(message: &str, key: &str, text: &str) -> Value {
    json!({ "assistantMessageID": message, "ordinal": 0, key: text })
}

fn tool(message: &str, call: &str, rest: Value) -> Value {
    let mut data = json!({ "assistantMessageID": message, "id": call });
    for (key, value) in rest.as_object().unwrap() {
        data[key] = value.clone();
    }
    data
}

/// An open conversation without messages.
fn fresh(server: &Server) -> User {
    let mut user = User::open(server, Some(SESSION));
    assert_eq!(user.until_idle(), Outcome::None);
    user
}

/// The service takes the last message that was sent, and begins to answer.
fn deliver(server: &Server) -> String {
    let sent = server.wait_for("POST", &format!("/api/session/{SESSION}/prompt"));
    let id = sent.body["id"].as_str().unwrap().to_owned();
    let item = json!({ "type": "user", "payload": sent.body });
    server.says(
        "session.inbox.enqueued",
        json!({ "inboxID": id, "item": item }),
    );
    server.says("session.execution.started", json!({}));
    server.says("session.inbox.delivered", json!({ "inboxID": id }));
    id
}

fn begin_call(server: &Server, name: &str, input: Value) {
    server.says("session.step.started", step("m2"));
    server.says(
        "session.tool.input.started",
        tool("m2", "c1", json!({ "name": name })),
    );
    server.says(
        "session.tool.called",
        tool("m2", "c1", json!({ "input": input })),
    );
}

fn working(server: &Server) -> User {
    let mut user = fresh(server);
    server.says("session.execution.started", json!({}));
    user.until("work", |user| user.conversation.is_working());
    user
}

fn wait_for_more(server: &Server, method: &str, path: &str, count: usize) {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if server.asked(method, path).len() > count {
            return;
        }
        assert!(
            Instant::now() < until,
            "no more {method} {path} than {count}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn tool_item(user: &User) -> &Tool {
    let items = user.conversation.items(None).iter();
    let mut tools = items.filter_map(|item| match &item.kind {
        ItemKind::Tool(tool) => Some(&**tool),
        _ => None,
    });
    tools.next_back().expect("a tool call")
}

fn permission(user: &mut User) -> Permission {
    user.until("a request", |user| user.conversation.needs_attention());
    match &user.conversation.requests()[0].kind {
        RequestKind::Permission(permission) => permission.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_new_conversation_begins_with_its_first_message() {
    let server = Server::new();
    let mut user = User::open(&server, None);
    user.until_idle();
    assert_eq!(user.conversation.id(), None);
    assert_eq!(user.conversation.version().unwrap().as_str(), "2.6.7");
    assert!(user.conversation.capabilities().prompt_during_answer);
    assert!(
        server.asked("POST", "/api/session").is_empty(),
        "no empty session"
    );
    assert_eq!(
        user.count(|event| matches!(event, Event::History { .. })),
        0
    );

    let action = user
        .conversation
        .set_option(OptionKind::Mode, &"plan".into());
    user.act(action.unwrap());
    user.say("hello");
    deliver(&server);
    let made = server.wait_for("POST", "/api/session").body;
    assert_eq!(made["location"]["directory"], FOLDER);
    assert_eq!(made["agent"], "plan");
    user.until("the message", |user| user.conversation.queue().is_empty());
    assert_eq!(user.conversation.id().unwrap().as_str(), SESSION);

    server.says("session.renamed", json!({ "title": "Greeting" }));
    server.says("session.step.started", step("m2"));
    server.says("session.reasoning.started", text("m2", "x", ""));
    server.says("session.reasoning.delta", text("m2", "delta", "Hm"));
    server.says("session.text.started", text("m2", "x", ""));
    server.says("session.reasoning.ended", text("m2", "text", "Hmm"));
    server.says("session.text.delta", text("m2", "delta", "Good "));
    server.says("session.text.delta", text("m2", "delta", "day"));
    user.until("the text", |user| {
        user.lines().last().is_some_and(|line| line.contains("day"))
    });
    assert_eq!(
        user.lines(),
        [
            "user: hello Done",
            "thinking: Hmm Done",
            "answer: Good day Running"
        ]
    );
    server.says("session.text.ended", text("m2", "text", "Good day!"));
    server.says("session.execution.succeeded", json!({}));
    assert_eq!(user.until_idle(), Outcome::Completed);
    assert_eq!(user.lines()[2], "answer: Good day! Done");
    assert_eq!(user.conversation.title().unwrap().as_str(), "Greeting");
}

#[test]
fn instructions_reach_the_conversation_before_its_next_message() {
    let path = format!("/api/experimental/session/{SESSION}/instructions/entries/made-browser");
    let desktop = path.replace("made-browser", "made-desktop");
    let instructions = ["made-browser", "made-desktop"].map(|key| opencode::Instruction {
        key,
        text: format!("Read the skill of {key}."),
    });
    // A new conversation gets it once there is one.
    let server = Server::new();
    let mut user = User::instructing(&server, None, instructions.to_vec());
    user.until_idle();
    assert!(server.asked("PUT", &path).is_empty());
    user.say("hello");
    deliver(&server);
    let order: Vec<String> = {
        let state = server.state();
        let asked = state.asked.iter().filter(|asked| asked.method != "GET");
        asked.map(|asked| asked.path.clone()).collect()
    };
    let prompts = format!("/api/session/{SESSION}/prompt");
    assert_eq!(order, ["/api/session", &path, &desktop, &prompts]);
    let given = server.asked("PUT", &path)[0].body.clone();
    assert_eq!(given, json!({ "value": "Read the skill of made-browser." }));
    let given = server.asked("PUT", &desktop)[0].body.clone();
    assert_eq!(given, json!({ "value": "Read the skill of made-desktop." }));
    user.until("the message", |user| user.conversation.queue().is_empty());
    server.says("session.execution.succeeded", json!({}));
    user.until_idle();
    user.say("again");
    user.settle();
    assert_eq!(server.asked("PUT", &path).len(), 1, "once");

    // One that exists gets them when it opens. A service that refuses one, or
    // knows nothing of it, goes on as without it.
    let server = Server::new();
    let refusal = (404, json!({ "message": "no such address" }));
    server
        .state()
        .answers
        .insert(format!("PUT {path}"), refusal);
    let mut user = User::instructing(&server, Some(SESSION), instructions.to_vec());
    assert_eq!(user.until_idle(), Outcome::None);
    server.wait_for("PUT", &path);
    server.wait_for("PUT", &desktop);
    user.say("hello");
    deliver(&server);
    user.until("the message", |user| user.conversation.queue().is_empty());
}

#[test]
fn history_comes_newest_first_in_pages() {
    let server = Server::new();
    let messages = (0..120)
        .map(|n| message(&format!("m{n}"), &format!("{n}")))
        .collect();
    server.state().messages.insert(SESSION.into(), messages);
    let mut user = User::open(&server, Some(SESSION));
    user.until_idle();
    assert_eq!(user.lines().len(), 50);
    assert_eq!(user.lines()[49], "user: 119 Done");
    assert_eq!(user.conversation.title().unwrap().as_str(), "Rain");
    assert_eq!(
        user.conversation.directory().unwrap().as_path(),
        std::path::Path::new(FOLDER)
    );
    let order: Vec<_> = user
        .log
        .iter()
        .filter_map(|event| match event {
            Event::Opened(_) => Some("opened"),
            Event::Activity(Activity::Loading) => Some("loading"),
            Event::History { .. } => Some("history"),
            Event::Activity(Activity::Idle(_)) => Some("idle"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["opened", "loading", "history", "idle"]);

    for wanted in [100, 120] {
        let action = user.conversation.load_older(None).expect("more");
        user.act(action);
        user.until("a page", |user| user.lines().len() == wanted);
    }
    assert_eq!(user.lines()[0], "user: 0 Done");
    assert!(user.conversation.load_older(None).is_none());
}

#[test]
fn every_kind_of_stored_message_has_its_item() {
    let server = Server::new();
    let messages = json!([
        { "id": "a", "type": "system", "description": "New instructions" },
        { "id": "b", "type": "user", "text": "/pdf read it", "skills": [
            { "id": "pdf", "name": "pdf", "mention": { "start": 0, "end": 4, "text": "/pdf" } } ],
          "files": [ { "mime": "image/png", "data": "AQID", "source": { "type": "inline" } } ] },
        { "id": "c", "type": "assistant", "time": { "completed": 1 }, "content": [
            { "type": "reasoning", "text": "Hm" },
            call("1", "shell", json!({ "status": "completed", "input": { "command": "ls" },
                "content": [{ "type": "text", "text": "a\n" }, { "type": "text", "text": "Exit code: 1" }],
                "metadata": { "exit": 1 } })),
            call("2", "edit", json!({ "status": "completed", "input": { "path": "a.rs" },
                "metadata": { "files": [{ "file": "a.rs", "patch": "@@", "status": "modified" }] } })),
            call("3", "write", json!({ "status": "error", "input": { "path": "b.rs", "content": "x" },
                "error": { "type": "permission.rejected", "message": "no" } })),
            call("4", "read", json!({ "status": "completed", "input": { "path": "i.png" },
                "content": [{ "type": "file", "mime": "image/png", "uri": "data:image/png;base64,AQID" }] })),
            call("5", "acme_find", json!({ "status": "completed", "input": { "deep": 1 } })),
            { "type": "hologram" },
          ] },
        { "id": "d", "type": "assistant", "content": [ call("6", "question", json!({
            "status": "completed",
            "input": { "questions": [{ "question": "Tea?", "options": [{ "label": "Yes" }] }] },
            "metadata": { "answers": [["Yes", "with milk"]] } })) ],
          "error": { "type": "provider.rate-limit", "message": "slow down" } },
        { "id": "e", "type": "synthetic", "description": "Plan approved" },
        { "id": "f", "type": "compaction", "status": "completed", "summary": "long" },
        { "id": "g", "type": "shell", "command": "pwd", "status": "exited", "exit": 0,
          "output": { "output": "/work\n" } },
        message("h", "again"),
        { "id": "i", "type": "idle", "outcome": "failed", "error": { "type": "provider", "message": "gone" } },
        { "id": "j", "type": "novelty" },
        { "id": "k", "type": "synthetic", "text": "for the model" },
    ]);
    let messages = messages.as_array().unwrap().clone();
    server.state().messages.insert(SESSION.into(), messages);
    let mut user = User::open(&server, Some(SESSION));
    user.until_idle();
    assert_eq!(
        user.lines(),
        [
            "user: read it Done",
            "thinking: Hm Done",
            "tool: $ ls Failed",
            "tool: edit a.rs Done",
            "tool: edit b.rs Refused",
            "tool: read i.png Done",
            "tool: other acme_find Done",
            "unknown: hologram Done",
            "question: 1 Done",
            "Limit: slow down Done",
            "Information: Plan approved Done",
            "Compaction:  Done",
            "tool: $ pwd Done",
            "user: again Done",
            "Error: gone Done",
            "unknown: novelty Done",
        ]
    );
    let items: Vec<&ItemKind> = user
        .conversation
        .items(None)
        .iter()
        .map(|item| &item.kind)
        .collect();
    let ItemKind::User(first) = items[0] else {
        panic!()
    };
    assert_eq!(first.command.as_ref().unwrap().as_str(), "skill:pdf");
    assert!(
        matches!(&first.images[0].source, ImageSource::Data { bytes, .. } if **bytes == [1, 2, 3])
    );
    let ItemKind::Tool(shell) = items[2] else {
        panic!()
    };
    assert_eq!(
        (shell.output.head(), shell.exit_code),
        ("a\nExit code: 1", Some(1))
    );
    let ItemKind::Tool(edit) = items[3] else {
        panic!()
    };
    assert_eq!(edit.changes[0].diff, Diff::Patch("@@".into()));
    let ItemKind::Tool(read) = items[5] else {
        panic!()
    };
    assert_eq!(read.images.len(), 1);
    let ItemKind::Tool(other) = items[6] else {
        panic!()
    };
    assert!(other.input.as_ref().unwrap().contains("deep"));
    let ItemKind::Question(asked) = items[8] else {
        panic!()
    };
    assert_eq!(asked.replies[0].selected[0].as_str(), "Yes");
    assert_eq!(
        asked.replies[0].written.as_ref().unwrap().as_str(),
        "with milk"
    );
}

#[test]
fn a_command_is_shown_with_the_output_that_it_writes() {
    let server = Server::new();
    let output = json!({ "data": { "output": "tick\n", "cursor": 5, "size": 5 } });
    server
        .state()
        .answers
        .insert("GET /api/shell/sh_1/output".into(), (200, output));
    let mut user = working(&server);
    begin_call(
        &server,
        "shell",
        json!({ "command": "make", "description": "Builds" }),
    );
    let progress = json!({ "metadata": { "shellID": "sh_1" } });
    server.says("session.tool.progress", tool("m2", "c1", progress));
    user.until("output", |user| {
        !user.lines().is_empty() && !tool_item(user).output.is_empty()
    });
    assert_eq!(user.lines(), ["tool: $ make Running"]);
    assert_eq!(tool_item(&user).output.head(), "tick\n");
    assert_eq!(
        tool_item(&user).description.as_ref().unwrap().as_str(),
        "Builds"
    );
    server.says(
        "session.tool.success",
        tool(
            "m2",
            "c1",
            json!({
                "content": [{ "type": "text", "text": "tick\ntock\n" }],
                "metadata": { "status": "completed", "exit": 0 },
            }),
        ),
    );
    user.until("the end", |user| user.lines() == ["tool: $ make Done"]);
    assert_eq!(tool_item(&user).output.head(), "tick\ntock\n");
    assert_eq!(tool_item(&user).exit_code, Some(0));

    server.says("session.execution.interrupted", json!({ "reason": "user" }));
    assert_eq!(user.until_idle(), Outcome::Stopped);
    // Connected and idle, it asks for nothing.
    let before = server.state().asked.len();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(server.state().asked.len(), before);
}

#[test]
fn a_permission_shows_the_whole_command_and_what_always_saves() {
    let server = Server::new();
    let mut user = working(&server);
    begin_call(
        &server,
        "shell",
        json!({ "command": "for i in 1 2; do echo $i; done" }),
    );
    let asked = json!({
        "id": "per_1", "action": "shell", "resources": ["echo $i"], "save": ["echo *"],
        "source": { "type": "tool", "messageID": "m2", "id": "c1" },
    });
    server.says("permission.asked", asked.clone());
    let shown = permission(&mut user);
    assert_eq!(shown.incomplete, None);
    let Subject::Command { command, directory } = &shown.subjects[0] else {
        panic!()
    };
    assert_eq!(command.as_str(), "for i in 1 2; do echo $i; done");
    assert_eq!(
        directory.as_ref().unwrap().as_path(),
        std::path::Path::new(FOLDER)
    );
    let always = shown
        .choices
        .iter()
        .find(|choice| choice.lasts == Lasts::Always)
        .unwrap();
    assert_eq!(always.covers, [Cover::Rule("shell echo *".into())]);
    assert!(always.stored.is_some());
    let request = user.conversation.requests()[0].clone();
    assert_eq!(
        request.item,
        Some(user.conversation.items(None)[0].id.clone())
    );

    user.choose("always");
    let reply = format!("/api/session/{SESSION}/permission/per_1/reply");
    assert_eq!(
        server.wait_for("POST", &reply).body,
        json!({ "decision": "always" })
    );
    user.until("the end of it", |user| !user.conversation.needs_attention());
    server.says(
        "permission.replied",
        json!({ "requestID": "per_1", "reply": "always" }),
    );
    server.says("permission.asked", asked);
    user.settle();
    assert_eq!(user.count(|event| matches!(event, Event::Request(_))), 1);
    assert_eq!(
        user.count(|event| matches!(event, Event::RequestEnded(_))),
        1
    );
    let late = Action::Answer {
        request: request.id,
        answer: Answer::Skip,
    };
    let error = user.connection.as_ref().unwrap().send(late).unwrap_err();
    assert_eq!(*error.reason(), Reason::Withdrawn);
}

#[test]
fn refusing_gives_the_agent_a_reason_or_stops_it() {
    let server = Server::new();
    let mut user = working(&server);
    let ask = |id: &str| {
        server.says(
            "permission.asked",
            json!({
                "id": id, "action": "webfetch", "resources": ["https://example.com/a"],
            }),
        );
    };
    let sent = |id: &str| {
        let path = format!("/api/session/{SESSION}/permission/{id}/reply");
        server.wait_for("POST", &path).body
    };
    ask("per_1");
    let shown = permission(&mut user);
    assert_eq!(
        shown.subjects,
        [Subject::Address("https://example.com/a".into())]
    );
    assert!(shown
        .choices
        .iter()
        .all(|choice| choice.lasts != Lasts::Always));
    user.answer(Answer::Choice {
        choice: "refuse".into(),
        reason: Some("not there".into()),
    });
    assert_eq!(
        sent("per_1"),
        json!({ "decision": "reject", "message": "not there" })
    );
    user.until("the end", |user| !user.conversation.needs_attention());

    ask("per_2");
    permission(&mut user);
    user.choose("refuse");
    let body = sent("per_2");
    assert!(
        !body["message"].as_str().unwrap().is_empty(),
        "or the agent stops"
    );
    user.until("the end", |user| !user.conversation.needs_attention());

    ask("per_3");
    permission(&mut user);
    user.choose("refuse-and-stop");
    assert_eq!(sent("per_3"), json!({ "decision": "reject" }));
}

#[test]
fn what_is_not_known_completely_cannot_be_approved() {
    let server = Server::new();
    let mut user = working(&server);
    // The call is not in the message that the service gives.
    server.says(
        "permission.asked",
        json!({
            "id": "per_1", "action": "shell", "resources": ["rm x"], "save": ["rm *"],
            "source": { "type": "tool", "messageID": "m9", "id": "c9" },
        }),
    );
    let shown = permission(&mut user);
    assert_eq!(shown.incomplete, Some(Incomplete::Missing));
    let request = user.conversation.requests()[0].clone();
    assert!(request
        .choices()
        .all(|choice| choice.effect != Effect::Allow));
    // Not even when something asks for it past the view.
    let answer = Answer::Choice {
        choice: "once".into(),
        reason: None,
    };
    let action = Action::Answer {
        request: request.id,
        answer,
    };
    user.connection.as_ref().unwrap().send(action).unwrap();
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::AnswerRefused { .. })) == 1
    });
    assert!(server
        .asked(
            "POST",
            &format!("/api/session/{SESSION}/permission/per_1/reply")
        )
        .is_empty());

    // A tool that a program of the agent calls.
    begin_call(&server, "execute", json!({ "code": "acme.drop()" }));
    server.says(
        "permission.asked",
        json!({
            "id": "per_2", "action": "acme_drop", "resources": ["*"],
            "source": { "type": "tool", "messageID": "m2", "id": "c1" },
        }),
    );
    user.until("two", |user| user.conversation.requests().len() == 2);
    let RequestKind::Permission(nested) = &user.conversation.requests()[1].kind else {
        panic!()
    };
    assert_eq!(nested.incomplete, Some(Incomplete::Missing));

    // An edit whose changes do not cover all files.
    server.says(
        "permission.asked",
        json!({
            "id": "per_3", "action": "edit", "resources": ["a.rs", "b.rs"],
            "metadata": { "files": [{ "file": "a.rs", "patch": "@@", "status": "modified" }] },
        }),
    );
    user.until("three", |user| user.conversation.requests().len() == 3);
    let RequestKind::Permission(edit) = &user.conversation.requests()[2].kind else {
        panic!()
    };
    assert_eq!(edit.incomplete, Some(Incomplete::Missing));
}

/// Whether the user can allow what is asked for.
fn may_allow(asked: Value, call: Option<(&str, Value)>) -> bool {
    let server = Server::new();
    let mut user = working(&server);
    let mut asked = asked;
    asked["id"] = "per_1".into();
    if let Some((name, input)) = call {
        begin_call(&server, name, input);
        asked["source"] = json!({ "type": "tool", "messageID": "m2", "id": "c1" });
    }
    server.says("permission.asked", asked);
    let shown = permission(&mut user);
    let allows = user.conversation.requests()[0]
        .choices()
        .any(|choice| choice.effect == Effect::Allow);
    assert_eq!(shown.incomplete, (!allows).then_some(Incomplete::Missing));
    allows
}

fn edit(files: Value) -> Value {
    json!({ "action": "edit", "resources": ["a.rs"], "metadata": { "files": files } })
}

#[test]
fn what_does_not_say_what_it_does_cannot_be_allowed() {
    let of = |action: &str, resources: Value| json!({ "action": action, "resources": resources });
    let whole = json!({ "file": "a.rs", "patch": "@@ -1 +1", "status": "modified" });
    for (asked, call) in [
        (of("webfetch", json!([])), None),
        (of("webfetch", json!([""])), None),
        (of("webfetch", json!([7])), None),
        (
            of("webfetch", json!(["https://a.example", { "url": "b" }])),
            None,
        ),
        (json!({ "action": "webfetch" }), None),
        (of("read", json!([])), None),
        (of("read", json!([null])), None),
        (of("glob", json!([])), None),
        (of("grep", json!([" "])), None),
        (of("websearch", json!([])), None),
        (of("edit", json!([])), None),
        (
            edit(json!([{ "file": "a.rs", "status": "modified" }])),
            None,
        ),
        (
            edit(json!([{ "file": "a.rs", "patch": "", "status": "modified" }])),
            None,
        ),
        (edit(json!([whole, { "patch": "@@ -2 +2" }])), None),
        (edit(json!([whole, { "file": "b.rs" }])), None),
        (of("external_directory", json!([])), None),
        (
            of("external_directory", json!(["/x/*"])),
            Some(("shell", json!({}))),
        ),
        (
            of("shell", json!(["rm x"])),
            Some(("shell", json!({ "command": " " }))),
        ),
        (
            of("acme_drop", json!(["*"])),
            Some(("acme_drop", Value::Null)),
        ),
        (
            of("read", json!(["a.rs"])),
            Some(("execute", json!({ "code": "" }))),
        ),
    ] {
        let told = format!("{asked} {call:?}");
        assert!(!may_allow(asked, call), "{told}");
    }
}

#[test]
fn what_says_everything_can_be_allowed() {
    let of = |action: &str, resources: Value| json!({ "action": action, "resources": resources });
    for (asked, call) in [
        (of("webfetch", json!(["https://a.example"])), None),
        (of("read", json!(["a.rs"])), None),
        (of("glob", json!(["*"])), None),
        (of("websearch", json!(["rain"])), None),
        // A new file without content has only the head of a patch.
        (
            edit(json!([{ "file": "a.rs", "patch": "Index: a.rs\n", "status": "added" }])),
            None,
        ),
        (
            of("external_directory", json!(["/x/*"])),
            Some(("shell", json!({ "command": "ls /x" }))),
        ),
        (
            of("external_directory", json!(["/x/*"])),
            Some(("read", json!({ "path": "/x/a" }))),
        ),
        (
            of("shell", json!(["ls"])),
            Some(("shell", json!({ "command": "ls" }))),
        ),
        // A tool of a server may take nothing.
        (
            of("clock_now", json!(["*"])),
            Some(("clock_now", json!({}))),
        ),
        (
            of("read", json!(["a.rs"])),
            Some(("execute", json!({ "code": "read()" }))),
        ),
    ] {
        let told = format!("{asked} {call:?}");
        assert!(may_allow(asked, call), "{told}");
    }
}

#[test]
fn an_edit_shows_its_changes_before_it_is_allowed() {
    let server = Server::new();
    let mut user = working(&server);
    server.says(
        "permission.asked",
        json!({
            "id": "per_1", "action": "edit", "resources": ["a.rs"], "save": ["*"],
            "metadata": { "files": [{ "file": "a.rs", "patch": "@@ -1 +1", "status": "added" }] },
        }),
    );
    let shown = permission(&mut user);
    assert_eq!(shown.incomplete, None);
    let Subject::Changes(changes) = &shown.subjects[0] else {
        panic!()
    };
    assert_eq!(changes[0].kind, FileChangeKind::Added);
    assert_eq!(changes[0].diff, Diff::Patch("@@ -1 +1".into()));
}

fn form(fields: Value) -> Value {
    json!({ "form": {
        "id": "frm_1", "sessionID": SESSION, "title": "Settings", "fields": fields,
    } })
}

#[test]
fn a_form_is_answered_with_values_of_its_types() {
    let server = Server::new();
    let mut user = working(&server);
    let options = json!([{ "value": "a", "label": "A" }, { "value": "b", "label": "B" }]);
    server.says(
        "form.created",
        form(json!([
            { "key": "one", "title": "One", "type": "string", "options": options, "custom": true },
            { "key": "many", "title": "Many", "type": "multiselect", "options": options },
            { "key": "count", "title": "Count", "type": "integer", "required": true },
            { "key": "sure", "title": "Sure", "type": "boolean" },
        ])),
    );
    user.until("a request", |user| user.conversation.needs_attention());
    let RequestKind::Questions(asked) = &user.conversation.requests()[0].kind else {
        panic!()
    };
    assert_eq!(asked.text.as_ref().unwrap().as_str(), "Settings");
    assert_eq!(asked.questions[0].written, Written::Text);
    assert!(asked.questions[1].multiple);
    assert_eq!(asked.questions[2].written, Written::Number);
    assert_eq!(asked.questions[3].options.len(), 2);
    assert_eq!(user.lines(), ["question: 4 Running"]);
    let reply = |question: &str, selected: &[&str], written: Option<&str>| Reply {
        question: question.into(),
        selected: selected.iter().map(|id| (*id).into()).collect(),
        written: written.map(Into::into),
    };
    let replies = vec![
        reply("one", &[], Some("own")),
        reply("many", &["a", "b"], None),
        reply("count", &[], Some("3")),
        reply("sure", &["true"], None),
    ];
    let path = format!("/api/session/{SESSION}/form/frm_1/reply");
    let refusal = (400, json!({ "message": "count is too small" }));
    server
        .state()
        .answers
        .insert(format!("POST {path}"), refusal);
    user.answer(Answer::Replies(replies.clone()));
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::AnswerRefused { .. })) == 1
    });
    assert!(user.conversation.needs_attention());

    server.state().answers.clear();
    user.answer(Answer::Replies(replies));
    user.until("the end", |user| user.lines() == ["question: 4 Done"]);
    let answer = json!({ "one": "own", "many": ["a", "b"], "count": 3, "sure": true });
    assert_eq!(
        server.wait_for("POST", &path).body,
        json!({ "answer": answer })
    );
    let ItemKind::Question(record) = &user.conversation.items(None)[0].kind else {
        panic!()
    };
    assert_eq!(record.replies.len(), 4);
}

#[test]
fn a_form_that_cannot_be_shown_whole_is_only_refused() {
    for field in [
        json!({ "key": "a", "type": "string", "when": { "key": "b", "is": 1 } }),
        json!({ "key": "a", "type": "external", "url": "https://example.com" }),
        json!({ "key": "a", "type": "string", "hidden": true }),
        json!({ "key": "a", "type": "hologram" }),
    ] {
        let server = Server::new();
        let mut user = working(&server);
        server.says(
            "form.created",
            form(json!([{ "key": "ok", "type": "string" }, field])),
        );
        user.until("a request", |user| user.conversation.needs_attention());
        let request = &user.conversation.requests()[0];
        assert!(
            matches!(request.kind, RequestKind::Unknown { .. }),
            "{field}"
        );
        assert!(request
            .choices()
            .all(|choice| choice.effect != Effect::Allow));
        user.choose("skip");
        let sent = server.wait_for("DELETE", &format!("/api/session/{SESSION}/form/frm_1"));
        assert!(
            sent.query.starts_with("message=The%20user"),
            "or the agent stops"
        );
        user.until("the end", |user| !user.conversation.needs_attention());
    }
}

#[test]
fn stopping_takes_back_what_the_agent_has_not_read_and_ends_requests() {
    let server = Server::new();
    let mut user = fresh(&server);
    user.say("first");
    deliver(&server);
    user.until("the message", |user| user.conversation.queue().is_empty());
    begin_call(
        &server,
        "question",
        json!({ "questions": [{ "question": "Tea?", "options": [] }] }),
    );
    server.says(
        "form.created",
        json!({ "form": {
        "id": "frm_1", "sessionID": SESSION, "title": "Questions",
        "metadata": { "kind": "question", "tool": { "messageID": "m2", "id": "c1" } },
        "fields": [{ "key": "q0", "description": "Tea?", "type": "string", "custom": true }],
    } }),
    );
    user.until("a question", |user| user.conversation.needs_attention());
    assert_eq!(user.lines().last().unwrap(), "question: 1 Running");

    user.say("and this");
    let prompts = format!("/api/session/{SESSION}/prompt");
    user.settle();
    let second = server.asked("POST", &prompts)[1].body.clone();
    assert_eq!(second["delivery"], "steer");
    let id = second["id"].as_str().unwrap().to_owned();

    let action = user.conversation.stop().unwrap();
    user.act(action);
    server.wait_for("POST", &format!("/api/session/{SESSION}/interrupt"));
    server.wait_for("DELETE", &format!("/api/session/{SESSION}/inbox/{id}"));
    let error = json!({ "type": "aborted", "message": "Tool execution interrupted" });
    server.says(
        "session.tool.failed",
        tool("m2", "c1", json!({ "error": error })),
    );
    server.says(
        "session.step.failed",
        json!({ "assistantMessageID": "m2", "error": error }),
    );
    server.says("session.execution.interrupted", json!({ "reason": "user" }));
    server.says("session.inbox.cancelled", json!({ "inboxID": id }));
    assert_eq!(user.until_idle(), Outcome::Stopped);
    user.settle();
    assert!(!user.conversation.needs_attention());
    assert_eq!(
        user.conversation.queue().len(),
        1,
        "back in the user's hands"
    );
    assert_eq!(
        user.lines(),
        ["user: first Done", "question: 1 Interrupted"]
    );
}

#[test]
fn a_message_during_an_answer_belongs_to_it() {
    let server = Server::new();
    let mut user = fresh(&server);
    user.say("first");
    deliver(&server);
    user.until("the message", |user| user.conversation.queue().is_empty());
    user.say("second");
    user.settle();
    let sent = server.asked("POST", &format!("/api/session/{SESSION}/prompt"));
    server.says(
        "session.inbox.delivered",
        json!({ "inboxID": sent[1].body["id"] }),
    );
    user.until("the second", |user| user.lines().len() == 2);
    server.says("session.execution.succeeded", json!({}));
    user.until_idle();
    assert_eq!(user.lines(), ["user: first Done", "user: second Done"]);
    assert_eq!(
        user.count(|event| matches!(event, Event::PromptAccepted(_))),
        2
    );
    let idle = |event: &Event| matches!(event, Event::Activity(Activity::Idle(Outcome::Completed)));
    assert_eq!(user.count(idle), 1);
}

#[test]
fn images_and_files_go_with_the_message() {
    let server = Server::new();
    let mut user = fresh(&server);
    let limits = user.conversation.capabilities().images.clone().unwrap();
    assert!(limits.media_types.contains(&"image/png"));
    let path = std::path::Path::new(FOLDER).join("a b.rs");
    user.write(Prompt {
        text: "é @a b.rs?".into(),
        command: None,
        mentions: vec![Mention {
            path: path.into(),
            folder: false,
            at: 3..10,
        }],
        images: vec![Image {
            source: ImageSource::Data {
                media_type: "image/png".into(),
                bytes: vec![1, 2, 3].into(),
            },
            name: Some("shot.png".into()),
        }],
    });
    deliver(&server);
    let files = server
        .wait_for("POST", &format!("/api/session/{SESSION}/prompt"))
        .body["files"]
        .clone();
    assert!(files[0]["uri"]
        .as_str()
        .unwrap()
        .ends_with("/work/a%20b.rs"));
    assert_eq!(
        files[0]["mention"],
        json!({ "start": 2, "end": 9, "text": "@a b.rs" })
    );
    assert_eq!(
        files[1],
        json!({ "uri": "data:image/png;base64,AQID", "name": "shot.png" })
    );
}

#[test]
fn an_image_that_is_not_there_keeps_the_message_back() {
    let server = Server::new();
    let mut user = fresh(&server);
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a b.png");
    std::fs::write(&file, [1, 2, 3]).unwrap();
    let with = |source: ImageSource| Prompt {
        text: "Look".into(),
        images: vec![Image { source, name: None }],
        ..Prompt::default()
    };
    for source in [
        ImageSource::Missing,
        ImageSource::Remote("https://example.com/a.png".into()),
        ImageSource::File(folder.path().join("gone.png").into()),
        ImageSource::File(folder.path().to_owned().into()),
    ] {
        let id = user.write(with(source));
        user.until("a refusal", |user| !user.conversation.is_working());
        let queued = &user.conversation.queue()[0];
        assert!(matches!(queued.state(),
            QueuedState::Refused(error) if *error.reason() == Reason::Refused));
        user.conversation.remove_queued(id);
    }
    // Not even an empty conversation was made.
    assert!(server.state().asked.iter().all(|one| one.method == "GET"));

    user.write(with(ImageSource::File(file.into())));
    let sent = server.wait_for("POST", &format!("/api/session/{SESSION}/prompt"));
    let uri = sent.body["files"][0]["uri"].as_str().unwrap();
    assert!(uri.starts_with("file://") && uri.ends_with("a%20b.png"));
}

#[test]
fn a_message_of_another_window_is_not_what_a_command_became() {
    let server = Server::new();
    let mut user = fresh(&server);
    // It takes a while before it makes its message.
    let path = format!("/api/session/{SESSION}/command");
    user.write(Prompt {
        text: "the 'old diff'".into(),
        command: Some("command:review".into()),
        ..Prompt::default()
    });
    server.wait_for("POST", &path);
    let appears = |id: &str, text: &str| {
        let stored = message(id, text);
        let mut state = server.state();
        let messages = state.messages.entry(SESSION.into()).or_default();
        messages.push(stored.clone());
        drop(state);
        server.says(
            "session.inbox.enqueued",
            json!({ "inboxID": id, "item": { "type": "user", "payload": stored } }),
        );
        server.says("session.inbox.delivered", json!({ "inboxID": id }));
    };
    server.says("session.execution.started", json!({}));
    appears("msg_8", "What is the weather?");
    user.until("the other message", |user| user.lines().len() == 1);
    assert_eq!(user.lines(), ["user: What is the weather? Done"]);
    assert_eq!(*user.conversation.queue()[0].state(), QueuedState::Sending);
    appears("msg_9", "You are a reviewer. the 'old diff'");
    user.until("the command", |user| user.conversation.queue().is_empty());
    assert_eq!(
        user.lines(),
        [
            "user: What is the weather? Done",
            "user: the 'old diff' Done"
        ]
    );
}

#[test]
fn a_command_whose_message_leaves_its_words_out_shows_once() {
    let server = Server::new();
    let mut user = fresh(&server);
    user.write(Prompt {
        text: "123".into(),
        command: Some("command:review".into()),
        ..Prompt::default()
    });
    server.wait_for("POST", &format!("/api/session/{SESSION}/command"));
    // The words went to a program, and only what it wrote is in the message.
    let stored = message("msg_9", "Review this change: Fix the parser");
    server
        .state()
        .messages
        .insert(SESSION.into(), vec![stored.clone()]);
    server.says(
        "session.inbox.enqueued",
        json!({ "inboxID": "msg_9", "item": { "type": "user", "payload": stored } }),
    );
    server.says("session.execution.started", json!({}));
    server.says("session.inbox.delivered", json!({ "inboxID": "msg_9" }));
    user.until("the command", |user| user.conversation.queue().is_empty());
    server.says("session.execution.succeeded", json!({}));
    user.until_idle();
    user.settle();
    assert_eq!(user.lines(), ["user: 123 Done"]);
}

#[test]
fn a_command_whose_answer_fails_at_once_leaves_the_chat_idle() {
    let server = Server::new();
    let mut user = fresh(&server);
    user.write(Prompt {
        text: "123".into(),
        command: Some("command:review".into()),
        ..Prompt::default()
    });
    server.wait_for("POST", &format!("/api/session/{SESSION}/command"));
    let stored = message("msg_9", "Review this change: Fix the parser");
    server
        .state()
        .messages
        .insert(SESSION.into(), vec![stored.clone()]);
    server.says(
        "session.inbox.enqueued",
        json!({ "inboxID": "msg_9", "item": { "type": "user", "payload": stored } }),
    );
    server.says("session.execution.started", json!({}));
    server.says("session.inbox.delivered", json!({ "inboxID": "msg_9" }));
    let error = json!({ "type": "quota", "message": "No quota" });
    server.says("session.execution.failed", json!({ "error": error }));
    user.until("the command", |user| user.conversation.queue().is_empty());
    assert_eq!(user.until_idle(), Outcome::Failed);
}

#[test]
fn a_stop_takes_back_a_command_but_no_message_of_another_window() {
    for others in [0, 1] {
        let server = Server::new();
        let mut user = fresh(&server);
        user.write(Prompt {
            text: "123".into(),
            command: Some("command:review".into()),
            ..Prompt::default()
        });
        server.wait_for("POST", &format!("/api/session/{SESSION}/command"));
        user.settle();
        let ids = ["msg_8", "msg_9"];
        for id in &ids[1 - others..] {
            let stored = message(id, "Fix the parser");
            server.says(
                "session.inbox.enqueued",
                json!({ "inboxID": id, "item": { "type": "user", "payload": stored } }),
            );
        }
        user.settle();
        user.act(Action::Stop);
        server.wait_for("POST", &format!("/api/session/{SESSION}/interrupt"));
        user.settle();
        let withdrawn = |id: &str| {
            server
                .asked("DELETE", &format!("/api/session/{SESSION}/inbox/{id}"))
                .len()
        };
        assert_eq!(withdrawn("msg_8"), 0);
        assert_eq!(withdrawn("msg_9"), 1 - others);
    }
}

#[test]
fn a_stop_with_a_command_that_has_its_message_keeps_the_chat_alive() {
    for own in [true, false] {
        let server = Server::new();
        let mut user = fresh(&server);
        let run = |user: &mut User, text: &str| {
            user.write(Prompt {
                text: text.into(),
                command: Some("command:review".into()),
                ..Prompt::default()
            });
        };
        let path = format!("/api/session/{SESSION}/command");
        let arrives = |id: &str, text: &str| {
            let stored = message(id, text);
            server.says(
                "session.inbox.enqueued",
                json!({ "inboxID": id, "item": { "type": "user", "payload": stored } }),
            );
        };
        user.say("Begin");
        server.says("session.execution.started", json!({}));
        user.until("work", |user| {
            *user.conversation.activity() == Activity::Working
        });
        user.settle();
        run(&mut user, "alpha");
        server.wait_for("POST", &path);
        user.settle();
        arrives("msg_a", "Review alpha");
        run(&mut user, "123");
        user.settle();
        arrives("msg_8", "Fix the parser");
        if !own {
            arrives("msg_9", "Something else");
        }
        user.settle();
        user.act(Action::Stop);
        server.wait_for("DELETE", &format!("/api/session/{SESSION}/inbox/msg_a"));
        user.settle();
        let inbox = |id: &str| format!("/api/session/{SESSION}/inbox/{id}");
        assert_eq!(
            server.asked("DELETE", &inbox("msg_8")).len(),
            usize::from(own)
        );
        assert!(server.asked("DELETE", &inbox("msg_9")).is_empty());
        // The chat still hears the service.
        server.says("session.renamed", json!({ "title": "Alive" }));
        user.until("the new title", |user| {
            user.count(|event| matches!(event, Event::Title(_))) > 0
        });
    }
}

#[test]
fn the_name_of_a_file_is_not_repeated_in_its_difference() {
    let hunk = "@@ -1 +1 @@\n-1\n+2\n";
    let named = format!("Index: a.rs\n=====\n--- a.rs\n+++ a.rs\t\n{hunk}");
    // Anything else before the change is shown.
    let more = format!("--- a.rs\tand more\n+++ a.rs\n{hunk}");
    let other = format!("--- b.rs\n+++ a.rs\n{hunk}");
    for (patch, shown) in [(&named, hunk), (&more, &more), (&other, &other)] {
        let server = Server::new();
        let mut user = working(&server);
        begin_call(&server, "edit", json!({ "path": "a.rs" }));
        server.says(
            "permission.asked",
            json!({
                "id": "per_1", "action": "edit", "resources": ["a.rs"],
                "source": { "type": "tool", "messageID": "m2", "id": "c1" },
                "metadata": {
                    "files": [{ "file": "a.rs", "patch": patch, "status": "modified" }],
                },
            }),
        );
        let asked = permission(&mut user);
        let [Subject::Changes(changes)] = &asked.subjects[..] else {
            panic!("{:?}", asked.subjects);
        };
        assert_eq!(changes[0].diff, Diff::Patch(shown.into()));
    }
}

#[test]
fn a_patch_with_two_changes_of_one_file_names_the_right_one_as_moved() {
    for (first, status) in [("Delete", "deleted"), ("Update", "modified")] {
        let server = Server::new();
        let mut user = working(&server);
        let patch = format!(
            "*** Begin Patch\n*** {first} File: b.rs\n*** Update File: a.rs\n*** Move to: b.rs\n@@\n-1\n+2\n"
        );
        begin_call(&server, "patch", json!({ "patchText": patch }));
        server.says(
            "permission.asked",
            json!({
                "id": "per_1", "action": "edit", "resources": ["b.rs", "a.rs"],
                "source": { "type": "tool", "messageID": "m2", "id": "c1" },
                "metadata": { "files": [
                    { "file": "b.rs", "patch": "@@ -1 +0,0 @@\n-1", "status": status },
                    { "file": "b.rs", "patch": "@@ -1 +1 @@\n-1\n+2", "status": "modified" }
                ] },
            }),
        );
        let shown = permission(&mut user);
        assert_eq!(shown.incomplete, None);
        let [Subject::Changes(changes)] = &shown.subjects[..] else {
            panic!("{:?}", shown.subjects);
        };
        assert!(!matches!(&changes[0].kind, FileChangeKind::Moved { .. }));
        assert!(matches!(&changes[1].kind, FileChangeKind::Moved { .. }));
    }
}

#[test]
fn a_patch_that_moves_a_file_can_be_allowed_and_says_so() {
    let server = Server::new();
    let mut user = working(&server);
    let patch = "*** Begin Patch\n*** Update File: a.rs\n*** Move to: b.rs\n@@\n-1\n+2\n";
    begin_call(&server, "patch", json!({ "patchText": patch }));
    let asked = |resources: Value| {
        json!({
            "id": "per_1", "action": "edit", "resources": resources,
            "source": { "type": "tool", "messageID": "m2", "id": "c1" },
            "metadata": { "files": [
                { "file": "b.rs", "patch": "@@ -1 +1 @@\n-1\n+2", "status": "modified" }
            ] },
        })
    };
    server.says("permission.asked", asked(json!(["a.rs", "b.rs"])));
    let shown = permission(&mut user);
    assert_eq!(shown.incomplete, None);
    let [Subject::Changes(changes)] = &shown.subjects[..] else {
        panic!("{:?}", shown.subjects);
    };
    assert!(matches!(&changes[0].kind,
        FileChangeKind::Moved { from } if from.ends_with("a.rs")));
}

#[test]
fn commands_and_skills_are_shown_as_typed() {
    let server = Server::new();
    let mut user = fresh(&server);
    let known: Vec<_> = user
        .conversation
        .commands()
        .iter()
        .map(|one| one.id.as_str())
        .collect();
    assert_eq!(
        known,
        [
            "builtin:compact",
            "builtin:rename",
            "command:init",
            "command:review",
            "command:goal",
            "command:automation",
            "skill:pdf"
        ]
    );
    let typed = |command: &str, text: &str| Prompt {
        text: text.into(),
        command: Some(command.into()),
        ..Prompt::default()
    };
    user.write(typed("command:review", "the diff"));
    let sent = server
        .wait_for("POST", &format!("/api/session/{SESSION}/command"))
        .body;
    assert_eq!(
        (&sent["name"], &sent["text"]),
        (&json!("review"), &json!("the diff"))
    );
    // The command makes its message only later.
    let stored = message("msg_9", "You are a reviewer. the diff");
    server
        .state()
        .messages
        .insert(SESSION.into(), vec![stored.clone()]);
    server.says(
        "session.inbox.enqueued",
        json!({
            "inboxID": "msg_9", "item": { "type": "user", "payload": stored },
        }),
    );
    server.says("session.execution.started", json!({}));
    server.says("session.inbox.delivered", json!({ "inboxID": "msg_9" }));
    server.says("session.execution.succeeded", json!({}));
    user.until("the message", |user| user.conversation.queue().is_empty());
    user.until_idle();
    user.settle();
    assert_eq!(user.lines(), ["user: the diff Done"]);

    // A skill with words is a message, one without is used by itself.
    user.write(typed("skill:pdf", "read it"));
    let sent = server
        .wait_for("POST", &format!("/api/session/{SESSION}/prompt"))
        .body;
    assert_eq!(sent["skills"], json!([{ "id": "pdf" }]));
    deliver(&server);
    server.says("session.execution.succeeded", json!({}));
    user.until("the message", |user| user.conversation.queue().is_empty());
    user.until_idle();
    assert_eq!(user.lines()[1], "user: read it Done");

    user.write(typed("skill:pdf", ""));
    server.wait_for(
        "POST",
        &format!("/api/experimental/session/{SESSION}/skill"),
    );
    let skill = json!({ "id": "msg_a", "type": "skill", "skill": "pdf", "name": "pdf" });
    server
        .state()
        .messages
        .get_mut(SESSION)
        .unwrap()
        .push(skill);
    server.says("session.skill.activated", json!({ "id": "pdf" }));
    server.says("session.execution.started", json!({}));
    server.says("session.execution.succeeded", json!({}));
    user.until("the skill", |user| user.conversation.queue().is_empty());
    user.until_idle();
    assert_eq!(user.lines().len(), 3);
}

#[test]
fn a_command_without_a_message_ends_by_itself() {
    let server = Server::new();
    let mut user = fresh(&server);
    user.write(Prompt {
        command: Some("command:review".into()),
        ..Prompt::default()
    });
    user.until("the command", |user| user.conversation.queue().is_empty());
    assert_eq!(user.until_idle(), Outcome::Completed);
    assert_eq!(user.lines(), ["user:  Done"]);

    let missing = (404, json!({ "message": "Command not found" }));
    let path = format!("POST /api/session/{SESSION}/command");
    server.state().answers.insert(path, missing);
    user.write(Prompt {
        command: Some("command:review".into()),
        ..Prompt::default()
    });
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::PromptRefused { .. })) == 1
    });
}

#[test]
fn compact_and_rename_are_builtin_commands() {
    let server = Server::new();
    let mut user = fresh(&server);

    user.write(Prompt {
        command: Some("builtin:compact".into()),
        ..Prompt::default()
    });
    let sent = server.wait_for("POST", &format!("/api/session/{SESSION}/compact"));
    assert_eq!(sent.body["delivery"], json!("steer"));
    assert!(
        sent.body["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("msg_")),
        "{:?}",
        sent.body
    );
    user.until("the compact command", |user| {
        user.conversation.queue().is_empty()
    });
    assert_eq!(user.lines(), ["user:  Done"]);
    server.says("session.compaction.started", json!({ "reason": "manual" }));
    user.until("the compaction", |user| user.conversation.is_compacting());
    server.says(
        "session.compaction.ended",
        json!({ "reason": "manual", "text": "Short" }),
    );
    assert_eq!(user.until_idle(), Outcome::Completed);
    assert!(!user.conversation.is_compacting());

    let before = server
        .asked("POST", &format!("/api/session/{SESSION}/compact"))
        .len();
    for prompt in [
        Prompt {
            text: "now".into(),
            command: Some("builtin:compact".into()),
            ..Prompt::default()
        },
        Prompt {
            text: "".into(),
            command: Some("builtin:compact".into()),
            mentions: vec![Mention {
                path: "/work/a.rs".into(),
                folder: false,
                at: 0..0,
            }],
            ..Prompt::default()
        },
    ] {
        let id = user.write(prompt);
        user.until("a refusal", |user| {
            matches!(
                user.conversation.queue()[0].state(),
                QueuedState::Refused(error) if *error.reason() == Reason::Refused
            )
        });
        user.conversation.remove_queued(id);
    }
    assert_eq!(
        server
            .asked("POST", &format!("/api/session/{SESSION}/compact"))
            .len(),
        before
    );

    user.write(Prompt {
        text: "Another name".into(),
        command: Some("builtin:rename".into()),
        ..Prompt::default()
    });
    let sent = server.wait_for("PATCH", &format!("/api/session/{SESSION}"));
    assert_eq!(sent.body, json!({ "title": "Another name" }));
    user.until("the rename", |user| user.conversation.queue().is_empty());
    assert_eq!(user.until_idle(), Outcome::Completed);
    server.says("session.renamed", json!({ "title": "Another name" }));
    user.until("the new title", |user| {
        user.conversation.title() == Some(&"Another name".into())
    });

    let before = server
        .asked("PATCH", &format!("/api/session/{SESSION}"))
        .len();
    user.write(Prompt {
        text: "  ".into(),
        command: Some("builtin:rename".into()),
        ..Prompt::default()
    });
    user.until("the refusal", |user| {
        matches!(
            user.conversation.queue()[0].state(),
            QueuedState::Refused(error) if *error.reason() == Reason::Refused
        )
    });
    assert_eq!(
        server
            .asked("PATCH", &format!("/api/session/{SESSION}"))
            .len(),
        before
    );
}

#[test]
fn opencode_commands_and_skills_are_deduplicated_and_trimmed() {
    let server = Server::new();
    {
        let mut state = server.state();
        let long = "word ".repeat(100);
        state.commands = vec![
            json!({ "name": " review ", "description": "  Reviews\n changes  " }),
            json!({ "name": "Review", "description": "Second review" }),
            json!({ "name": "compact", "description": "Owned by Made" }),
            json!({ "name": "MCPS", "description": "Owned by Made" }),
            json!({ "name": "two words", "description": "Cannot be typed" }),
            json!({ "name": "long", "description": long }),
        ];
        state.skills = vec![
            json!({
                "id": "REVIEW", "description": "Namesake skill", "content": "hidden",
            }),
            json!({
                "id": "pdf", "description": "  PDF\n skills  ", "content": "Read PDFs.",
            }),
            json!({ "id": "PDF", "description": "Duplicate", "content": "hidden" }),
            json!({ "id": "Rename", "description": "Owned by Made", "content": "hidden" }),
        ];
    }
    let user = fresh(&server);
    let commands = user.conversation.commands();
    let ids: Vec<_> = commands.iter().map(|one| one.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "builtin:compact",
            "builtin:rename",
            "command:review",
            "command:long",
            "skill:pdf"
        ]
    );
    let find = |id: &str| commands.iter().find(|one| one.id.as_str() == id).unwrap();
    assert_eq!(find("command:review").name.as_str(), "review");
    assert_eq!(
        find("command:review").description.as_str(),
        "Reviews changes"
    );
    let long = find("command:long").description.as_str();
    assert!(
        long.chars().count() <= 300 && long.chars().count() > 250,
        "{long:?}"
    );
    assert_eq!(long, long.trim());
    assert!(!long.contains('\n'));
    assert_eq!(find("skill:pdf").description.as_str(), "PDF skills");
}

#[test]
fn skill_content_does_not_resend_the_command_list() {
    let server = Server::new();
    let mut user = fresh(&server);
    let lists = |user: &User| user.count(|event| matches!(event, Event::Commands(_)));
    let initial = lists(&user);
    let reads = server.asked("GET", "/api/skill").len();
    server
        .state()
        .skills
        .iter_mut()
        .find(|one| one["id"] == "pdf")
        .unwrap()["content"] = json!("The same skill, with another body.");
    server.says("skill.updated", json!({}));
    wait_for_more(&server, "GET", "/api/skill", reads);
    user.settle();
    assert_eq!(lists(&user), initial, "only the skill's body changed");

    server
        .state()
        .skills
        .iter_mut()
        .find(|one| one["id"] == "pdf")
        .unwrap()["description"] = json!("PDF and more");
    server.says("skill.updated", json!({}));
    user.until("the new command list", |user| lists(user) > initial);
    assert_eq!(lists(&user), initial + 1);
    let commands = user.conversation.commands();
    let pdf = commands
        .iter()
        .find(|one| one.id.as_str() == "skill:pdf")
        .unwrap();
    assert_eq!(pdf.description.as_str(), "PDF and more");
}

#[test]
fn opencode_commands_that_arrive_after_a_cold_location_are_listed() {
    let server = Server::new();
    let commands = std::mem::take(&mut server.state().commands);
    let mut user = fresh(&server);
    let ids = |user: &User| -> Vec<String> {
        user.conversation
            .commands()
            .iter()
            .map(|one| one.id.as_str().to_owned())
            .collect()
    };
    assert_eq!(
        ids(&user),
        [
            "builtin:compact",
            "builtin:rename",
            "skill:review",
            "skill:pdf"
        ]
    );

    server.state().commands = commands;
    server.says("command.updated", json!({}));
    user.until("the commands", |user| {
        user.conversation
            .commands()
            .iter()
            .any(|one| one.id.as_str() == "command:goal")
    });
    assert_eq!(
        ids(&user),
        [
            "builtin:compact",
            "builtin:rename",
            "command:init",
            "command:review",
            "command:goal",
            "command:automation",
            "skill:pdf"
        ]
    );
}

#[test]
fn a_command_error_from_the_service_reaches_the_chat() {
    let server = Server::new();
    let mut user = fresh(&server);
    let path = format!("POST /api/session/{SESSION}/command");
    server.state().answers.insert(
        path,
        (
            500,
            json!({ "message": "Usage: /goal <objective> | pause | resume | clear" }),
        ),
    );
    user.write(Prompt {
        command: Some("command:goal".into()),
        ..Prompt::default()
    });
    user.until("the refusal", |user| {
        user.count(|event| matches!(event, Event::PromptRefused { .. })) == 1
    });
    let error = user
        .log
        .iter()
        .find_map(|event| match event {
            Event::PromptRefused { error, .. } => Some(error),
            _ => None,
        })
        .unwrap();
    assert_eq!(*error.reason(), Reason::Refused);
    assert_eq!(
        error.detail().map(|detail| detail.as_str()),
        Some("Usage: /goal <objective> | pause | resume | clear")
    );
}

#[test]
fn a_compaction_failure_from_the_service_is_shown_once() {
    let server = Server::new();
    let mut user = fresh(&server);
    let failed = json!({
        "id": "msg_7", "type": "compaction", "status": "failed",
        "reason": "manual", "error": { "type": "provider", "message": "No room" },
    });
    server.state().messages.insert(SESSION.into(), vec![failed]);
    server.says(
        "session.compaction.failed",
        json!({
            "reason": "manual", "inputID": "msg_7",
            "error": { "type": "provider", "message": "No room" },
        }),
    );
    user.until("the failure", |user| {
        user.lines() == ["Error: No room Failed"]
    });
    user.settle();
    assert_eq!(user.lines(), ["Error: No room Failed"]);
    assert_eq!(user.count(|event| matches!(event, Event::Item(_))), 1);
    assert_eq!(user.until_idle(), Outcome::Failed);
    assert!(!user.conversation.is_compacting());
}

#[test]
fn a_compaction_failure_without_a_stored_message_is_shown() {
    let server = Server::new();
    let mut user = fresh(&server);
    server.says(
        "session.compaction.failed",
        json!({
            "reason": "auto",
            "error": { "type": "provider", "message": "Out of context" },
        }),
    );
    user.until("the failure", |user| {
        user.lines() == ["Error: Out of context Failed"]
    });
    user.settle();
    assert_eq!(user.lines(), ["Error: Out of context Failed"]);
    assert_eq!(user.count(|event| matches!(event, Event::Item(_))), 1);
    assert_eq!(user.until_idle(), Outcome::Failed);
    assert!(!user.conversation.is_compacting());
}

#[test]
fn an_older_compaction_failure_does_not_hide_a_new_one() {
    let server = Server::new();
    let old = json!({
        "id": "msg_old", "type": "compaction", "status": "failed",
        "reason": "auto", "error": { "type": "provider", "message": "Old error" },
    });
    server.state().messages.insert(SESSION.into(), vec![old]);
    let mut user = fresh(&server);
    user.until("the old failure", |user| {
        user.lines() == ["Error: Old error Failed"]
    });
    server.says_with_id(
        "evt_new",
        "session.compaction.failed",
        json!({
            "reason": "auto",
            "error": { "type": "provider", "message": "New error" },
        }),
    );
    user.until("the new failure", |user| user.lines().len() == 2);
    assert_eq!(
        user.lines(),
        ["Error: Old error Failed", "Error: New error Failed"]
    );
}

#[test]
fn an_auto_compaction_failure_takes_the_running_message_id() {
    let server = Server::new();
    let seed = json!({ "id": "msg_seed", "type": "user", "text": "hello" });
    let old = json!({
        "id": "msg_old", "type": "compaction", "status": "failed",
        "reason": "auto", "error": { "type": "provider", "message": "Old error" },
    });
    server
        .state()
        .messages
        .insert(SESSION.into(), vec![seed.clone(), old.clone()]);
    let mut user = fresh(&server);
    user.until("the first messages", |user| {
        user.lines() == ["user: hello Done", "Error: Old error Failed"]
    });
    server.says_with_id(
        "evt_start",
        "session.compaction.started",
        json!({ "reason": "auto" }),
    );
    user.until("the compaction", |user| user.conversation.is_compacting());
    server.says_with_id(
        "evt_fail",
        "session.compaction.failed",
        json!({
            "reason": "auto",
            "error": { "type": "provider", "message": "Out of context" },
        }),
    );
    user.until("the failure", |user| {
        user.lines()
            == [
                "user: hello Done",
                "Error: Old error Failed",
                "Error: Out of context Failed",
            ]
    });
    let items = user.conversation.items(None);
    assert_eq!(items.len(), 3);
    assert_eq!(items[2].id.as_str(), "msg_start");

    let item_events = user.count(|event| matches!(event, Event::Item(_)));
    server.state().messages.insert(
        SESSION.into(),
        vec![
            seed,
            old,
            json!({
                "id": "msg_start", "type": "compaction", "status": "failed",
                "reason": "auto", "error": { "type": "provider", "message": "Out of context" },
            }),
        ],
    );
    server.says_with_id(
        "evt_more",
        "session.skill.activated",
        json!({ "id": "pdf" }),
    );
    user.until("the stored failure", |user| {
        user.count(|event| matches!(event, Event::Item(_))) == item_events + 1
    });
    assert_eq!(
        user.lines(),
        [
            "user: hello Done",
            "Error: Old error Failed",
            "Error: Out of context Failed",
        ]
    );
    let items = user.conversation.items(None);
    assert_eq!(items.len(), 3);
    assert_eq!(items[2].id.as_str(), "msg_start");
    assert_eq!(user.until_idle(), Outcome::Failed);
}

#[test]
fn model_effort_and_mode_are_checked_before_they_are_sent() {
    let server = Server::new();
    let kept = vec![
        (OptionKind::Model, "acme/big/one".into()),
        (OptionKind::Effort, "high".into()),
    ];
    let mut user = User::open_with(&server, Some(SESSION), kept);
    let effort = |user: &User| {
        let option = user.conversation.option(OptionKind::Effort);
        option.and_then(|option| option.current.as_ref().map(|id| id.as_str().to_owned()))
    };
    user.until("the effort", |user| effort(user).as_deref() == Some("high"));
    let path = format!("/api/session/{SESSION}/model");
    let sent = server.wait_for("POST", &path).body;
    assert_eq!(
        sent["model"],
        json!({ "id": "big/one", "providerID": "acme", "variant": "high" })
    );

    let values = |user: &User, kind| -> Vec<String> {
        let option = user.conversation.option(kind).unwrap();
        option
            .values
            .iter()
            .map(|value| value.id.as_str().to_owned())
            .collect()
    };
    assert_eq!(
        values(&user, OptionKind::Model),
        ["acme/big/one", "acme/small"]
    );
    assert_eq!(
        values(&user, OptionKind::Effort),
        ["default", "low", "high"]
    );
    assert_eq!(values(&user, OptionKind::Mode), ["build", "plan"]);
    assert!(user.conversation.option(OptionKind::Permission).is_none());

    let action = user
        .conversation
        .set_option(OptionKind::Model, &"acme/small".into());
    user.act(action.unwrap());
    user.until("no efforts", |user| {
        user.conversation.option(OptionKind::Effort).is_none()
    });

    let bad = Action::SetOption {
        option: OptionKind::Model,
        value: "acme/none".into(),
    };
    let before = server.asked("POST", &path).len();
    user.act(bad);
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::OptionRefused { .. })) == 1
    });
    assert_eq!(server.asked("POST", &path).len(), before);

    server.says("session.agent.selected", json!({ "agent": "plan" }));
    server.state().models.push(model("third", &[]));
    server.says("model.updated", json!({}));
    user.until("the new list", |user| {
        values(user, OptionKind::Model).len() == 3
    });
    let mode = user.conversation.option(OptionKind::Mode).unwrap();
    assert_eq!(mode.current.as_ref().unwrap().as_str(), "plan");
}

/// A model as `GET /api/model` tells it.
fn listed(provider: &str, id: &str, name: &str, context: u64, cost: Value) -> Value {
    json!({
        "id": id, "modelID": id, "providerID": provider, "type": "chat", "name": name,
        "package": "@opencode/ai/providers/openai-compatible",
        "capabilities": { "tools": true, "input": ["text"], "output": ["text"] },
        "variants": [], "time": { "released": 1_790_000_000_000_u64 }, "cost": cost,
        "status": "active", "enabled": true, "limit": { "context": context, "output": 64_000 },
    })
}

fn cost(input: f64, output: f64) -> Value {
    json!({ "input": input, "output": output, "cache": { "read": 0, "write": 0 } })
}

fn above(size: u64, input: f64, output: f64) -> Value {
    let mut cost = cost(input, output);
    cost["tier"] = json!({ "type": "context", "size": size });
    cost
}

fn provider(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "activation": "auto", "package": "x",
        "settings": { "apiKey": "key" } })
}

#[test]
fn many_providers_have_their_models_with_what_opencode_tells() {
    let server = Server::new();
    {
        let mut old = listed("opencode", "old", "Old", 8_000, json!([cost(1.0, 2.0)]));
        old["status"] = "deprecated".into();
        let mut off = listed("opencode", "off", "Off", 8_000, json!([]));
        off["enabled"] = false.into();
        let mut pickle = listed("own", "pickle", "Pickle", 0, json!([]));
        pickle.as_object_mut().unwrap().remove("cost");
        let mut capped = listed("own", "capped", "Capped", 1_000_000, Value::Null);
        capped["cost"] = json!([cost(2.0, 8.0), above(200_000, 4.0, 16.0)]);
        capped["limit"]["input"] = 200_000.into();
        capped["family"] = "claude-sonnet".into();
        let mut own = provider("own", "Work");
        own["canonical"] = "anthropic".into();
        let zen = json!([cost(3.0, 15.0), above(200_000, 6.0, 22.5)]);
        let mut state = server.state();
        state.models = vec![
            pickle,
            listed(
                "github-copilot",
                "claude-sonnet-5-6",
                "Claude Sonnet 5.6",
                200_000,
                json!([]),
            ),
            listed(
                "opencode",
                "claude-sonnet-5-6",
                "Claude Sonnet 5.6",
                1_000_000,
                zen,
            ),
            old,
            off,
            listed(
                "opencode",
                "deepseek-v4.1",
                "DeepSeek V4.1",
                200_000,
                json!([cost(0.0, 0.0)]),
            ),
            capped,
            listed("lab", "x/half", "Half", 1_000, json!([cost(0.0, 0.0375)])),
        ];
        // `lab` is not told.
        state.providers = vec![
            own,
            provider("github-copilot", "GitHub Copilot"),
            provider("opencode", "OpenCode Zen"),
        ];
    }
    let kept = vec![(OptionKind::Model, "opencode/claude-sonnet-5-6".into())];
    let mut user = User::open_with(&server, Some(SESSION), kept);
    user.until("the model", |user| {
        let option = user.conversation.option(OptionKind::Model);
        option.is_some_and(|option| option.current == Some("opencode/claude-sonnet-5-6".into()))
    });
    let told: Vec<_> = user
        .conversation
        .option(OptionKind::Model)
        .unwrap()
        .values
        .iter()
        .map(|value| {
            let facts = &value.model;
            let name = facts.provider.as_ref().unwrap().name.as_str();
            (
                name,
                value.id.as_str(),
                facts.maker,
                facts.context,
                facts.price,
            )
        })
        .collect();
    let price = |input, output, from| {
        Some(Price::Tokens {
            input,
            output,
            from,
        })
    };
    let anthropic = Some(Maker::Anthropic);
    assert_eq!(
        told,
        [
            (
                "OpenCode Zen",
                "opencode/deepseek-v4.1",
                Some(Maker::DeepSeek),
                Some(200_000),
                Some(Price::Free),
            ),
            (
                "OpenCode Zen",
                "opencode/claude-sonnet-5-6",
                anthropic,
                Some(1_000_000),
                price(3_000_000, 15_000_000, true),
            ),
            (
                "GitHub Copilot",
                "github-copilot/claude-sonnet-5-6",
                anthropic,
                Some(200_000),
                None,
            ),
            (
                "lab",
                "lab/x/half",
                None,
                Some(1_000),
                price(0, 37_500, false)
            ),
            ("Work", "own/pickle", None, None, None),
            // No request gets as large as the second tier.
            (
                "Work",
                "own/capped",
                anthropic,
                Some(1_000_000),
                price(2_000_000, 8_000_000, false),
            ),
        ]
    );
    let models = user.conversation.option(OptionKind::Model).unwrap();
    let work = models.values[4].model.provider.as_ref().unwrap();
    assert_eq!(work.known_as.as_ref().unwrap().as_str(), "anthropic");

    // The same model of the other provider is another choice.
    let other = "github-copilot/claude-sonnet-5-6";
    let action = user
        .conversation
        .set_option(OptionKind::Model, &other.into());
    user.act(action.unwrap());
    let path = format!("/api/session/{SESSION}/model");
    user.until("the change", |user| {
        let option = user.conversation.option(OptionKind::Model);
        option.is_some_and(|option| option.current == Some(other.into()))
    });
    assert_eq!(
        server.wait_for("POST", &path).body["model"],
        json!({ "id": "claude-sonnet-5-6", "providerID": "github-copilot" })
    );
}

#[test]
fn a_deprecated_model_is_listed_only_while_it_is_in_use() {
    let server = Server::new();
    server.state().models[1]["status"] = "deprecated".into();
    let ids = |user: &User| -> Vec<String> {
        let option = user.conversation.option(OptionKind::Model).unwrap();
        let ids = option.values.iter().map(|value| value.id.as_str());
        ids.map(str::to_owned).collect()
    };
    let mut user = User::open(&server, Some(SESSION));
    user.until_idle();
    assert_eq!(ids(&user), ["acme/big/one"]);
    let kept = vec![(OptionKind::Model, "acme/small".into())];
    let mut user = User::open_with(&server, Some(SESSION), kept);
    user.until("both", |user| {
        user.conversation.option(OptionKind::Model).is_some() && ids(user).len() == 2
    });
}

#[test]
fn subagents_are_sessions_of_their_own() {
    let server = Server::new();
    let mut user = working(&server);
    begin_call(
        &server,
        "subagent",
        json!({ "agent": "general", "description": "Look", "prompt": "Look around" }),
    );
    server.says(
        "session.created",
        json!({
            "sessionID": "ses_2", "parentID": SESSION, "title": "Look", "agent": "general",
            "model": { "id": "big/one", "providerID": "acme", "variant": "high" },
        }),
    );
    server.says(
        "session.tool.progress",
        tool(
            "m2",
            "c1",
            json!({
                "metadata": { "sessionID": "ses_2", "status": "running" },
            }),
        ),
    );
    let child = TaskId::from("ses_2");
    user.until("the prompt", |user| {
        user.conversation
            .task(&child)
            .is_some_and(|task| task.prompt.is_some())
    });
    assert_eq!(
        facts(&user, "ses_2"),
        told("general", "BIG/ONE", "high", true)
    );
    let mut said_there = text("n1", "text", "found it");
    said_there["sessionID"] = "ses_2".into();
    server.says("session.text.ended", said_there);
    server.says(
        "permission.asked",
        json!({
            "id": "per_1", "sessionID": "ses_2", "action": "read", "resources": ["/etc/hosts"],
        }),
    );
    permission(&mut user);
    assert_eq!(user.conversation.requests()[0].task, Some(child.clone()));
    user.choose("once");
    server.wait_for("POST", "/api/session/ses_2/permission/per_1/reply");
    assert!(user.lines_of(Some(&child)).is_empty());

    let stored = vec![message("n0", "Look around"), said("n1", "found it")];
    server.state().messages.insert("ses_2".into(), stored);
    user.act(Action::Follow {
        task: child.clone(),
        open: true,
    });
    user.until("its steps", |user| user.lines_of(Some(&child)).len() == 2);
    let mut more = text("n2", "text", "and more");
    more["sessionID"] = "ses_2".into();
    server.says("session.text.ended", more);
    user.until("a new step", |user| user.lines_of(Some(&child)).len() == 3);
    assert_eq!(user.lines(), ["tool: delegate Look Running"]);

    // A message goes to its session and stands there once it has it.
    let prompt = Prompt {
        text: "Look there".into(),
        ..Prompt::default()
    };
    let action = user.conversation.tell(&child, prompt);
    user.act(action.unwrap());
    let sent = server.wait_for("POST", "/api/session/ses_2/prompt");
    assert_eq!(sent.body["text"], "Look there");
    let id = sent.body["id"].clone();
    server.says(
        "session.inbox.delivered",
        json!({ "sessionID": "ses_2", "inboxID": id }),
    );
    user.until("the message", |user| {
        user.lines_of(Some(&child)).len() == 4 && user.conversation.told(&child).count() == 0
    });
    assert_eq!(user.lines(), ["tool: delegate Look Running"]);

    let action = user.conversation.stop_task(&child).unwrap();
    user.act(action);
    server.wait_for("POST", "/api/experimental/job/ses_2/cancel");
    server.says(
        "session.tool.success",
        tool(
            "m2",
            "c1",
            json!({
                "content": [{ "type": "text", "text": "It is there." }],
                "metadata": { "sessionID": "ses_2", "status": "completed" },
            }),
        ),
    );
    user.until("the result", |user| {
        user.conversation
            .task(&child)
            .is_some_and(|task| task.result.is_some())
    });
    assert_eq!(
        user.conversation.task(&child).unwrap().state,
        TaskState::Done
    );
}

/// The name, model and effort of a task, and whether it is in the background.
fn facts(user: &User, id: &str) -> ([Option<String>; 3], bool) {
    let task = user.conversation.task(&id.into()).expect("a known task");
    let own = [&task.name, &task.model, &task.effort];
    let own = own.map(|text| text.as_ref().map(|text| text.as_str().to_owned()));
    (own, task.background)
}

fn told(name: &str, model: &str, effort: &str, background: bool) -> ([Option<String>; 3], bool) {
    let own = [name, model, effort].map(|text| (!text.is_empty()).then(|| text.to_owned()));
    (own, background)
}

#[test]
fn a_subagent_tells_its_model_when_it_answers() {
    let server = Server::new();
    let mut user = working(&server);
    server.says(
        "session.created",
        json!({ "sessionID": "ses_2", "parentID": SESSION, "title": "Look" }),
    );
    user.until("the subagent", |user| !user.conversation.tasks().is_empty());
    assert_eq!(facts(&user, "ses_2"), told("", "", "", true));
    let mut begun = step("n1");
    begun["sessionID"] = "ses_2".into();
    begun["agent"] = "explore".into();
    begun["model"] = json!({ "id": "gone", "providerID": "acme", "variant": "default" });
    server.says("session.step.started", begun);
    user.until("the model", |user| {
        user.conversation.tasks()[0].model.is_some()
    });
    assert_eq!(
        facts(&user, "ses_2"),
        told("explore", "acme/gone", "", true)
    );
    // A report without them takes nothing away.
    server.says(
        "experimental.job.updated",
        json!({ "info": { "kind": "subagent", "id": "ses_2", "sessionID": SESSION,
            "childSessionID": "ses_2", "agent": "explore", "description": "Look",
            "status": "completed", "time": { "started": 1, "completed": 2 } } }),
    );
    user.until("its end", |user| {
        user.conversation.tasks()[0].state == TaskState::Done
    });
    assert_eq!(
        facts(&user, "ses_2"),
        told("explore", "acme/gone", "", true)
    );
}

#[test]
fn a_stored_subagent_is_asked_for_its_model() {
    let server = Server::new();
    let call = |id: &str, input: Value, status: &str| {
        json!({ "type": "tool", "id": id, "name": "subagent", "time": { "created": 1 }, "state": {
            "status": "completed", "input": input, "content": [{ "type": "text", "text": "x" }],
            "metadata": { "sessionID": format!("ses_{id}"), "status": status } } })
    };
    let input = |agent: &str| json!({ "agent": agent, "description": "Look", "prompt": "Look" });
    let answer = json!({ "id": "m2", "type": "assistant", "agent": "build",
        "model": { "id": "small", "providerID": "acme" }, "time": { "created": 1, "completed": 2 },
        "content": [call("a", input("explore"), "running"), call("b", input("general"), "completed")] });
    let info = json!({ "data": { "id": "ses_a", "parentID": SESSION, "agent": "explore",
        "model": { "id": "small", "providerID": "acme", "variant": "low" } } });
    {
        let mut state = server.state();
        let stored = vec![message("m1", "Delegate"), answer];
        state.messages.insert(SESSION.into(), stored);
        state
            .answers
            .insert("GET /api/session/ses_a".into(), (200, info));
        let gone = json!({ "message": "gone" });
        state
            .answers
            .insert("GET /api/session/ses_b".into(), (404, gone));
    }
    let user = fresh(&server);
    assert_eq!(facts(&user, "ses_a"), told("explore", "SMALL", "low", true));
    // The model of the main conversation is not taken for it.
    assert_eq!(facts(&user, "ses_b"), told("general", "", "", false));
    assert_eq!(server.asked("GET", "/api/session/ses_a").len(), 1);
}

#[test]
fn a_command_in_the_background_is_a_task_that_outlives_the_answer() {
    let server = Server::new();
    let output = json!({ "data": { "output": "up\n", "cursor": 3 } });
    server
        .state()
        .answers
        .insert("GET /api/shell/sh_1/output".into(), (200, output));
    let mut user = working(&server);
    begin_call(
        &server,
        "shell",
        json!({ "command": "serve", "background": true }),
    );
    server.says(
        "session.tool.success",
        tool(
            "m2",
            "c1",
            json!({
                "content": [{ "type": "text", "text": "moved to the background" }],
                "metadata": { "status": "running", "shellID": "sh_1" },
            }),
        ),
    );
    server.says("session.execution.succeeded", json!({}));
    user.until_idle();
    let id = TaskId::from("sh_1");
    let task = user.conversation.task(&id).unwrap();
    assert_eq!((task.state, task.can_stop), (TaskState::Running, true));
    assert!(task.background);
    assert_eq!(tool_item(&user).task, Some(id.clone()));
    user.act(Action::Follow {
        task: id.clone(),
        open: true,
    });
    user.until("output", |user| {
        user.conversation
            .task(&id)
            .is_some_and(|task| task.output.head() == "up\n")
    });
    let result = json!({
        "type": "synthetic", "payload": {
            "text": "<background-result id=\"sh_1\">\nup\ndown\n</background-result>",
            "metadata": { "source": "shell", "shellID": "sh_1", "state": "completed" } },
    });
    server.says(
        "session.inbox.enqueued",
        json!({ "inboxID": "s1", "item": result }),
    );
    server.says("session.execution.started", json!({}));
    server.says("session.inbox.delivered", json!({ "inboxID": "s1" }));
    user.until("its end", |user| {
        user.conversation
            .task(&id)
            .is_some_and(|task| task.state == TaskState::Done)
    });
    assert_eq!(user.lines(), ["tool: $ serve Done"]);
}

#[test]
fn a_lost_stream_loses_and_doubles_nothing() {
    let server = Server::new();
    server.state().messages.insert(
        SESSION.into(),
        vec![message("m0", "old"), said("m1", "yes")],
    );
    let mut user = fresh(&server);
    user.say("go on");
    let sent = deliver(&server);
    server.says("session.step.started", step("m2"));
    server.says("session.text.started", text("m2", "x", ""));
    server.says("session.text.delta", text("m2", "delta", "one "));
    user.until("a piece", |user| user.lines().len() == 4);
    server.says(
        "permission.asked",
        json!({ "id": "per_1", "action": "glob", "resources": ["*"] }),
    );
    user.until("a request", |user| user.conversation.needs_attention());

    // While it is away: more text, the request ends, another begins.
    let mut partial = said("m2", "one two ");
    partial["time"] = json!({});
    {
        let mut state = server.state();
        let messages = state.messages.get_mut(SESSION).unwrap();
        messages.extend([message(&sent, "go on"), partial]);
        state.active = vec![SESSION.into()];
        state.permissions = vec![json!({
            "id": "per_2", "sessionID": SESSION, "action": "glob", "resources": ["b"],
        })];
        state.refuse_streams = 2;
    }
    server.drop_streams();
    user.until("the loss", |user| {
        *user.conversation.activity() == Activity::Connecting
    });
    user.until("the return", |user| {
        *user.conversation.activity() == Activity::Working
    });
    assert_eq!(server.state().streams_begun, 2);
    let expected = [
        "user: old Done",
        "answer: yes Done",
        "user: go on Done",
        "answer: one two  Running",
    ];
    assert_eq!(user.lines(), expected);
    assert_eq!(user.conversation.requests()[0].id.as_str(), "per_2");
    assert_eq!(user.conversation.requests().len(), 1);

    // A piece may be in what was read already, so the message is read again.
    server.says("session.text.delta", text("m2", "delta", "two "));
    server.state().messages.get_mut(SESSION).unwrap()[3]["content"][0]["text"] =
        "one two three".into();
    user.until("the text", |user| user.lines()[3].contains("three"));
    server.state().permissions.clear();
    server.says("session.text.ended", text("m2", "text", "one two three."));
    server.says("session.execution.succeeded", json!({}));
    user.until_idle();
    assert_eq!(user.lines()[3], "answer: one two three. Done");
    assert_eq!(user.lines().len(), 4);
    assert_eq!(
        user.count(|event| matches!(event, Event::History { .. })),
        1
    );
    assert_eq!(
        user.count(|event| matches!(event, Event::PromptAccepted(_))),
        1
    );
}

#[test]
fn a_message_whose_answer_was_lost_is_sent_again_with_its_identifier() {
    let server = Server::new();
    let mut user = fresh(&server);
    let path = format!("/api/session/{SESSION}/prompt");
    server.state().hang_up.push(format!("POST {path}"));
    user.say("hello");
    user.until("the loss", |user| {
        *user.conversation.activity() == Activity::Connecting
    });
    user.until_idle();
    deliver(&server);
    user.until("the message", |user| user.conversation.queue().is_empty());
    assert_eq!(user.lines(), ["user: hello Done"]);
    let sent = server.asked("POST", &path);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body["id"], sent[1].body["id"]);

    // One that the service had and that is nowhere now comes back.
    user.say("and this");
    user.settle();
    server.says("session.execution.succeeded", json!({}));
    let stored = message(sent[0].body["id"].as_str().unwrap(), "hello");
    server.state().messages.insert(SESSION.into(), vec![stored]);
    server.drop_streams();
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::PromptRefused { .. })) == 1
    });
    assert_eq!(server.asked("POST", &path).len(), 3);
}

#[test]
fn taking_back_messages_reloads_the_conversation() {
    let server = Server::new();
    let stored = vec![
        message("m0", "a"),
        said("m1", "b"),
        message("m2", "c"),
        said("m3", "d"),
    ];
    server.state().messages.insert(SESSION.into(), stored);
    let mut user = fresh(&server);
    assert_eq!(user.lines().len(), 4);
    server.says(
        "session.revert.staged",
        json!({ "revert": { "messageID": "m2" } }),
    );
    user.until("two", |user| {
        user.lines() == ["user: a Done", "answer: b Done"]
    });
    server.says("session.revert.cleared", json!({}));
    user.until("four", |user| user.lines().len() == 4);
}

#[test]
fn title_folder_and_end_follow_the_session() {
    let server = Server::new();
    let mut user = working(&server);
    server.says("session.renamed", json!({ "title": "New" }));
    server.says(
        "session.moved",
        json!({ "location": { "directory": "/other" } }),
    );
    server.says(
        "session.retry.scheduled",
        json!({
            "assistantMessageID": "m2", "attempt": 1, "at": 5,
            "error": { "type": "provider.rate-limit", "message": "busy" },
        }),
    );
    server.says(
        "session.execution.failed",
        json!({
            "error": { "type": "provider.auth", "message": "no key" },
        }),
    );
    assert_eq!(user.until_idle(), Outcome::Failed);
    assert_eq!(user.conversation.title().unwrap().as_str(), "New");
    assert_eq!(
        user.conversation.directory().unwrap().as_path(),
        std::path::Path::new("/other")
    );
    assert_eq!(user.lines(), ["Limit: busy Done", "Error: no key Done"]);
    server.says("session.deleted", json!({}));
    assert_eq!(*user.until_ended().reason(), Reason::NotFound);
    let error = user
        .connection
        .as_ref()
        .unwrap()
        .send(Action::Stop)
        .unwrap_err();
    assert_eq!(*error.reason(), Reason::Ended);
}

#[test]
fn an_opening_that_fails_says_why() {
    let server = Server::new();
    let missing = (404, json!({ "message": "Session not found" }));
    server
        .state()
        .answers
        .insert(format!("GET /api/session/{SESSION}"), missing);
    let error = User::open(&server, Some(SESSION)).until_ended();
    assert_eq!(*error.reason(), Reason::NotFound);

    let server = Server::new();
    server.state().version = "2.6.6".into();
    let error = User::open(&server, None).until_ended();
    let too_old = Reason::TooOld {
        needed: "2.6.7",
        installed: "2.6.6".into(),
    };
    assert_eq!(*error.reason(), too_old);

    let server = Server::new();
    server.state().models.clear();
    let error = User::open(&server, None).until_ended();
    assert_eq!(*error.reason(), Reason::SignedOut);
}

#[test]
fn closing_leaves_the_answer_and_the_requests_alone() {
    let server = Server::new();
    let mut user = working(&server);
    server.says(
        "permission.asked",
        json!({ "id": "per_1", "action": "glob", "resources": ["*"] }),
    );
    user.until("a request", |user| user.conversation.needs_attention());
    let reads = |server: &Server| {
        server
            .state()
            .asked
            .iter()
            .filter(|one| one.method != "GET")
            .count()
    };
    let before = std::time::Instant::now();
    user.connection
        .take()
        .unwrap()
        .close(Duration::from_secs(5));
    assert!(before.elapsed() < Duration::from_secs(2));
    assert_eq!(reads(&server), 0);
    user.settle();
    assert_eq!(
        user.count(|event| matches!(event, Event::RequestEnded(_))),
        0
    );
}

fn open_at(state: &tempfile::TempDir, program: &str) -> Open {
    Open {
        program: program.into(),
        arguments: Vec::new(),
        folder: state.path().into(),
        environment: vec![
            ("XDG_STATE_HOME".into(), state.path().into()),
            ("XDG_CONFIG_HOME".into(), state.path().join("config").into()),
        ],
        conversation: None,
        branch: None,
        options: Vec::new(),
    }
}

#[test]
fn only_a_private_file_that_names_this_computer_is_trusted() {
    let (state, _) = service_file("http://192.0.2.1:4096", "2.6.7");
    let open = open_at(&state, "no-such-program");
    let error = User::from(open, state).until_ended();
    assert_eq!(*error.reason(), Reason::NotStarted);

    let empty = tempfile::tempdir().unwrap();
    let open = open_at(&empty, "no-such-program");
    assert_eq!(
        *User::from(open, empty).until_ended().reason(),
        Reason::NotStarted
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let server = Server::new();
        let (state, file) = service_file(&server.url, "2.6.7");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let open = open_at(&state, "no-such-program");
        assert_eq!(
            *User::from(open, state).until_ended().reason(),
            Reason::NotStarted
        );
        assert!(server.state().asked.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn the_password_goes_to_no_address_of_a_service_that_ended() {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let ended = child.id();
    child.wait().unwrap();
    let server = Server::new();
    server.state().pid = ended;
    let (state, file) = service_file(&server.url, "2.6.7");
    let mut recorded: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    recorded["pid"] = ended.into();
    std::fs::write(&file, recorded.to_string()).unwrap();
    let open = open_at(&state, "no-such-program");
    let error = User::from(open, state).until_ended();
    assert_eq!(*error.reason(), Reason::NotStarted);
    assert_eq!(server.state().connections, 0);
}

#[cfg(unix)]
#[test]
fn a_service_is_started_when_none_runs() {
    use std::os::unix::fs::PermissionsExt;

    let server = Server::new();
    let (state, file) = service_file(&server.url, "2.6.7");
    let ready = state.path().join("ready.json");
    std::fs::rename(&file, &ready).unwrap();
    let program = state.path().join("opencode-program");
    let script = |version: &str| {
        let text = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'opencode v{version}'; exit; fi\n\
             echo \"$* $OPENCODE_FLAGS\" >> '{0}/started'\nmv '{1}' '{2}'\nsleep 2\ntouch '{0}/outlived'\n",
            state.path().display(),
            ready.display(),
            file.display(),
        );
        std::fs::write(&program, text).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    script("2.6.7");
    let folder = state.path().to_owned();
    let open = open_at(&state, program.to_str().unwrap());
    let mut user = User::from(open, state);
    user.until_idle();
    user.connection
        .take()
        .unwrap()
        .close(Duration::from_secs(5));
    let started = std::fs::read_to_string(folder.join("started")).unwrap();
    assert_eq!(started, "serve --service todo\n");
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while !folder.join("outlived").exists() {
        assert!(std::time::Instant::now() < until, "it was stopped");
        std::thread::sleep(Duration::from_millis(50));
    }

    let state = tempfile::tempdir().unwrap();
    let old = state.path().join("old");
    std::fs::write(&old, "#!/bin/sh\necho 1.18.3\n").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
    let open = open_at(&state, old.to_str().unwrap());
    let error = User::from(open, state).until_ended();
    assert!(matches!(error.reason(), Reason::TooOld { .. }));
}

#[test]
fn neither_content_nor_the_password_reaches_debug_or_errors() {
    const MARKER: &str = "MARKER-content-7f3a";
    let server = Server::new();
    {
        let mut state = server.state();
        state.session["title"] = MARKER.into();
        let mut broken = said("m1", MARKER);
        broken["error"] = json!({ "type": "provider", "message": MARKER });
        state
            .messages
            .insert(SESSION.into(), vec![message("m0", MARKER), broken]);
    }
    let mut user = User::open(&server, Some(SESSION));
    user.until_idle();
    let refusal = (400, json!({ "message": format!("{MARKER} {PASSWORD}") }));
    let path = format!("POST /api/session/{SESSION}/prompt");
    server.state().answers.insert(path, refusal);
    user.say(MARKER);
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::PromptRefused { .. })) == 1
    });
    server.says("session.execution.started", json!({}));
    begin_call(
        &server,
        "shell",
        json!({ "command": MARKER, "description": MARKER }),
    );
    server.says(
        "session.tool.progress",
        tool("m2", "c1", json!({ "metadata": { "note": MARKER } })),
    );
    server.says(
        "permission.asked",
        json!({
            "id": "per_1", "action": "shell", "resources": [MARKER], "save": [MARKER],
            "message": MARKER, "source": { "type": "tool", "messageID": "m2", "id": "c1" },
        }),
    );
    server.says(
        "form.created",
        form(json!([{ "key": "a", "title": MARKER, "type": "string" }])),
    );
    user.until("two requests", |user| {
        user.conversation.requests().len() == 2
    });
    server.says(
        "session.execution.failed",
        json!({ "error": { "type": "x", "message": MARKER } }),
    );
    user.until_idle();
    let failed = (404, json!({ "message": format!("{MARKER} {PASSWORD}") }));
    server
        .state()
        .answers
        .insert("GET /api/model".into(), failed);
    server.says(
        "session.moved",
        json!({ "location": { "directory": format!("/{MARKER}") } }),
    );
    let error = user.until_ended();
    let text = format!(
        "{:?} {:?} {error} {error:?}",
        user.log,
        user.conversation.requests()
    );
    assert!(!text.contains("MARKER"), "{text}");
}

#[test]
fn an_answer_tells_what_wrote_it() {
    let server = Server::new();
    let made_by = |id: &str| {
        let mut message = said(id, "yes");
        message["time"] = json!({ "created": 1_000, "streamed": 3_000, "completed": 9_000 });
        message["tokens"] = json!({ "output": 30, "reasoning": 10, "input": 5 });
        message["model"] = json!({ "id": "unlisted", "providerID": "acme", "variant": "low" });
        message
    };
    let told = made_chat::Made {
        model: Some("acme/unlisted".into()),
        effort: Some("low".into()),
        written: Some((40, Duration::from_secs(2))),
    };
    server
        .state()
        .messages
        .insert(SESSION.into(), vec![message("m0", "old"), made_by("m1")]);
    let mut user = fresh(&server);
    assert_eq!(user.conversation.items(None)[1].made, Some(told.clone()));

    // A live one, once its step is over.
    user.say("go on");
    let sent = deliver(&server);
    server.says("session.step.started", step("m2"));
    server.says("session.text.started", text("m2", "x", ""));
    server.says("session.text.ended", text("m2", "text", "yes"));
    let messages = [message(&sent, "go on"), made_by("m2")];
    let stored = |state: &mut std::collections::HashMap<String, Vec<Value>>| {
        state.get_mut(SESSION).unwrap().extend(messages);
    };
    stored(&mut server.state().messages);
    server.says("session.step.ended", step("m2"));
    user.until("what wrote it", |user| {
        user.conversation.items(None).back().unwrap().made == Some(told.clone())
    });
}

#[test]
fn a_look_back_finds_files_before_the_loaded_messages() {
    let server = Server::new();
    let mut messages = vec![
        message("m", "Make a page"),
        said("n", "It is [here](page.html)."),
    ];
    messages.extend((0..150).map(|turn| said(&format!("m{turn}"), "Nothing new.")));
    server.state().messages.insert(SESSION.into(), messages);
    let mut user = fresh(&server);
    let loaded = user.lines().len();
    let action = user.conversation.look_back().unwrap();
    user.act(action);
    user.until("what was found", |user| {
        matches!(
            user.conversation.earlier(),
            made_chat::Earlier::Found { .. }
        )
    });
    let made_chat::Earlier::Found { items, whole } = user.conversation.earlier() else {
        unreachable!()
    };
    assert_eq!((items.len(), *whole), (1, true));
    assert_eq!(user.lines().len(), loaded);

    // From outside, with the service that runs.
    let (_state, open) = User::opening(&server, Some(SESSION), Vec::new());
    let found = opencode::look(&open).unwrap();
    assert_eq!((found.items.len(), found.whole), (1, true));
}

#[test]
fn go_quota_uses_the_effective_model_and_disappears_on_provider_change() {
    let server = Server::new();
    let endpoint = "/api/rpc/made-provider-usage/read";
    {
        let mut state = server.state();
        let mut go = model("go-model", &[]);
        go["providerID"] = "opencode-go".into();
        state.models.insert(0, go);
        state.answers.insert(
            format!("POST {endpoint}"),
            (
                200,
                json!({"output":{"windows":{
                    "rolling":{"percent":25,"resetsAt":"2027-01-01T00:00:00Z"},
                    "weekly":{"percent":50},
                    "monthly":{"percent":75}
                },"private":"do-not-forward"}}),
            ),
        );
    }
    let mut user = fresh(&server);
    let request = server.wait_for("POST", endpoint);
    assert_eq!(
        request.body,
        json!({"input":{"providerID":"opencode-go","modelID":"go-model"}}),
    );
    user.until("Go quota", |user| {
        user.conversation.provider_usage().is_some()
    });
    let usage = user.conversation.provider_usage().unwrap();
    assert_eq!(usage.windows.len(), 3);
    assert_eq!(usage.windows[0].remaining_percent, Some(75.0));
    assert!(!serde_json::to_string(usage)
        .unwrap()
        .contains("do-not-forward"));

    server.state().answers.insert(
        format!("POST {endpoint}"),
        (
            200,
            json!({"output":{"windows":{"rolling":{"percent":41}}}}),
        ),
    );
    server.says_of(FOLDER, "provider.updated", json!({}));
    user.until("old configuration cleared", |user| {
        user.conversation.provider_usage().is_none()
    });
    user.until("replacement quota", |user| {
        user.conversation
            .provider_usage()
            .is_some_and(|usage| usage.windows[0].remaining_percent == Some(59.0))
    });

    let changed = user
        .conversation
        .set_option(OptionKind::Model, &"acme/small".into())
        .unwrap();
    user.act(changed);
    user.until("old quota cleared", |user| {
        user.conversation.provider_usage().is_none()
    });
}

const LIMITS: &str = "/api/experimental/usage/limits";

/// A service whose Go is paid by an account, in the workspace `org_1`.
fn with_an_account_of_go() -> Server {
    let server = Server::new();
    let mut state = server.state();
    let mut go = model("go-model", &[]);
    go["providerID"] = "opencode-go".into();
    state.models.insert(0, go);
    state.providers.push(json!({
        "id": "opencode-go",
        "name": "OpenCode Go",
        "integrationID": "opencode",
        "settings": {"baseURL": "https://opencode.ai/inference/go/openai/v1"},
        "headers": {"x-opencode-org-id": "org_1"}
    }));
    drop(state);
    server
}

fn tell_limits(server: &Server, workspace: &str, rolling: u8) {
    let window = |percent: u8| json!({"percent": percent, "resetsAt": 1_798_621_259_000_u64});
    let go = json!({"rolling": window(rolling), "weekly": window(8), "monthly": window(5)});
    let answer = json!({"data": {"workspace": {"id": workspace}, "go": go, "budgets": []}});
    let mut state = server.state();
    state.answers.insert(format!("GET {LIMITS}"), (200, answer));
}

fn rolling_left(user: &User) -> Option<f64> {
    user.conversation.provider_usage()?.windows[0].remaining_percent
}

/// The service tells these itself, also one that Made did not start.
#[test]
fn go_quota_of_an_account_needs_no_plugin() {
    let server = with_an_account_of_go();
    tell_limits(&server, "org_1", 0);
    let mut user = fresh(&server);
    user.until("Go quota", |user| {
        user.conversation.provider_usage().is_some()
    });
    let usage = user.conversation.provider_usage().unwrap();
    let left = usage.windows.iter().map(|window| window.remaining_percent);
    assert!(left.eq([Some(100.0), Some(92.0), Some(95.0)]));

    // Another workspace pays from now on.
    server.state().providers.last_mut().unwrap()["headers"]["x-opencode-org-id"] = "org_2".into();
    tell_limits(&server, "org_2", 30);
    server.says_of(FOLDER, "provider.updated", json!({}));
    user.until("old workspace cleared", |user| rolling_left(user).is_none());
    user.until("quota of the new workspace", |user| {
        rolling_left(user) == Some(70.0)
    });

    let changed = user
        .conversation
        .set_option(OptionKind::Model, &"acme/small".into())
        .unwrap();
    user.act(changed);
    user.until("old quota cleared", |user| {
        user.conversation.provider_usage().is_none()
    });
}

#[test]
fn a_late_go_quota_is_not_told_of_the_next_model() {
    let server = with_an_account_of_go();
    tell_limits(&server, "org_1", 10);
    server.state().held.push(format!("GET {LIMITS}"));
    let mut user = fresh(&server);
    server.wait_for("GET", LIMITS);
    let choose = |user: &mut User, model: &str| {
        let changed = user
            .conversation
            .set_option(OptionKind::Model, &model.into())
            .unwrap();
        user.act(changed);
    };
    choose(&mut user, "acme/small");
    server.state().held.clear();
    std::thread::sleep(Duration::from_millis(300));
    tell_limits(&server, "org_1", 40);
    choose(&mut user, "opencode-go/go-model");
    user.until("Go quota", |user| rolling_left(user).is_some());
    assert_eq!(rolling_left(&user), Some(60.0));
    let told = user.count(|event| matches!(event, Event::ProviderUsage(Some(_))));
    assert_eq!(told, 1, "not the late one");
}

#[test]
fn a_service_without_the_limits_shows_no_go_quota() {
    let server = with_an_account_of_go();
    let mut user = fresh(&server);
    // It asks again only once it has the first answer.
    wait_for_more(&server, "GET", LIMITS, 1);
    user.until_idle();
    assert!(user.conversation.provider_usage().is_none());
}

#[test]
fn a_task_list_shows_as_steps_and_later_ones_renew_it() {
    let server = Server::new();
    let mut user = fresh(&server);
    server.says("session.step.started", step("m2"));
    for (call, state) in [("c1", "in_progress"), ("c2", "completed")] {
        let todos = json!([
            { "content": "red", "status": state, "priority": "high" },
            { "content": "blue", "status": "cancelled", "priority": "low" },
        ]);
        let started = tool("m2", call, json!({ "name": "todowrite" }));
        server.says("session.tool.input.started", started);
        let input = tool("m2", call, json!({ "input": { "todos": todos } }));
        server.says("session.tool.called", input);
        let content = json!([{ "type": "text", "text": "[]" }]);
        let done = tool("m2", call, json!({ "content": content, "metadata": {} }));
        server.says("session.tool.success", done);
    }
    let steps = |user: &User| -> Vec<Vec<StepState>> {
        let items = user.conversation.items(None).iter();
        let plans = items.map(|item| match &item.kind {
            ItemKind::Plan(plan) => plan.steps.iter().map(|step| step.state).collect(),
            other => panic!("{other:?}"),
        });
        plans.collect()
    };
    user.until("the list", |user| {
        steps(user) == [[StepState::Done, StepState::Dropped]]
    });

    let todos = json!([{ "content": "green", "status": "pending" }]);
    let input = tool("m2", "c3", json!({ "name": "todowrite" }));
    server.says("session.tool.input.started", input);
    let input = tool("m2", "c3", json!({ "input": { "todos": todos } }));
    server.says("session.tool.called", input);
    let error = json!({ "error": { "type": "unknown", "message": "No" } });
    server.says("session.tool.failed", tool("m2", "c3", error));
    user.until("the failure", |user| {
        user.conversation.items(None).len() == 2
    });
    let items = user.conversation.items(None);
    assert_eq!(items[1].state, ItemState::Failed);
    assert!(matches!(&items[0].kind, ItemKind::Plan(plan) if plan.steps.len() == 2));
}
