//! The connection to Codex, against a program and a server that say what the
//! test wants.

mod peer;
#[cfg(unix)]
mod real;
mod rewind;
mod servers;
#[cfg(unix)]
mod shared;

use made_chat::*;
use peer::{settings, text_prompt, with, Chat, THREAD};
use serde_json::{json, Value};

fn message(id: &str, text: &str) -> Value {
    json!({ "type": "agentMessage", "id": id, "text": text, "phase": "final_answer" })
}

fn command(id: &str, status: &str, more: Value) -> Value {
    with(
        json!({
            "type": "commandExecution", "id": id, "command": "/bin/zsh -lc 'make test'",
            "cwd": "/work", "processId": "77", "source": "unifiedExecStartup", "status": status,
            "commandActions": [{ "type": "unknown", "command": "make test" }],
        }),
        more,
    )
}

fn position(chat: &Chat, wanted: impl Fn(&Event) -> bool) -> usize {
    chat.seen.iter().position(wanted).expect("the event")
}

fn text(chat: &Chat, id: &str) -> String {
    match &chat.shown(id).kind {
        ItemKind::User(user) => user.text.as_str().to_owned(),
        ItemKind::Answer(answer) => answer.text.as_str().to_owned(),
        ItemKind::Thinking(thinking) => thinking.text.as_str().to_owned(),
        ItemKind::Notice(notice) => notice.text.as_str().to_owned(),
        ItemKind::Plan(plan) => plan.text.as_str().to_owned(),
        _ => panic!("no text"),
    }
}

fn question(chat: &Chat, id: &str) -> QuestionRecord {
    match &chat.shown(id).kind {
        ItemKind::Question(record) => record.clone(),
        _ => panic!("no question"),
    }
}

fn reply(question: &str, selected: Option<&str>, written: Option<&str>) -> Reply {
    Reply {
        question: question.into(),
        selected: selected.map(Into::into).into_iter().collect(),
        written: written.map(Text::from),
    }
}

#[test]
fn an_answer_that_was_stopped_before_is_known_as_stopped() {
    let said = |status| {
        json!({ "id": "t1", "status": status,
            "items": [message("a1", "I run the tests now.")] })
    };
    for (status, last) in [
        ("interrupted", Outcome::Stopped),
        ("completed", Outcome::None),
    ] {
        let (mut chat, page) = Chat::resuming(|_| {});
        let next = chat.conversation.enqueue(made_chat::Prompt {
            text: "Next".into(),
            ..Default::default()
        });
        chat.answer(&page, json!({ "data": [said(status)] }));
        chat.idle(last);
        let queued = chat.conversation.queue().iter().map(|one| one.id());
        assert_eq!(queued.collect::<Vec<_>>(), [next]);
        assert!(chat.conversation.next_prompt().is_some(), "it is sent");
    }
}

fn offered(chat: &Chat) -> Vec<String> {
    chat.conversation.requests()[0]
        .choices()
        .map(|choice| choice.id.as_str().to_owned())
        .collect()
}

#[test]
fn an_unnamed_conversation_uses_its_preview_and_then_its_new_name() {
    let mut chat = Chat::start(|open| open.conversation = Some(THREAD.into()));
    chat.greet();
    let asked = chat.expect("thread/resume");
    chat.begin_thread(
        &asked,
        json!({ "status": { "type": "idle" }, "name": null, "preview": "First prompt" }),
    );
    chat.lists();
    let page = chat.expect("thread/turns/list");
    chat.answer(&page, json!({ "data": [], "nextCursor": null }));
    chat.idle(Outcome::None);
    assert_eq!(chat.conversation.title().unwrap().as_str(), "First prompt");
    chat.say(
        "thread/name/updated",
        json!({ "threadName": "Named later" }),
    );
    chat.until(|chat| {
        chat.title()
            .is_some_and(|title| title.as_str() == "Named later")
    });
}

#[test]
fn a_new_conversation_runs_as_published_and_has_its_name_once_used() {
    let mut chat = Chat::start(|_| {});
    assert_eq!(
        chat.start["arguments"],
        json!(["-c", "made=1", "app-server"])
    );
    chat.greet();
    let asked = chat.expect("thread/start");
    let work = chat.home.path().join("work");
    assert_eq!(
        asked["params"],
        json!({
            "cwd": work, "threadSource": "user",
            "config": { "tools.update_plan.enabled": true },
        }),
        "no policy, sandbox or model of Made's own"
    );
    chat.begin_thread(&asked, json!({}));
    chat.lists();
    chat.idle(Outcome::None);
    assert_eq!(chat.conversation.id(), None, "nothing is stored yet");
    assert_eq!(chat.conversation.version().unwrap().as_str(), "0.200.0");
    assert!(chat.conversation.capabilities().prompt_during_answer);
    assert!(!chat
        .seen
        .iter()
        .any(|event| matches!(event, Event::History { .. })));

    let asked = chat.ask("Hello");
    assert_eq!(
        asked["params"]["input"],
        json!([{ "type": "text", "text": "Hello" }])
    );
    chat.sync();
    assert_eq!(chat.conversation.id().unwrap().as_str(), THREAD);
    let own = asked["params"]["clientUserMessageId"].as_str().unwrap();
    assert_eq!(text(&chat, own), "Hello");
    let user = position(&chat, |event| matches!(event, Event::Item(_)));
    assert!(matches!(chat.seen[user + 1], Event::PromptAccepted(_)));

    // The echo is the same message.
    chat.item(
        "started",
        json!({ "type": "userMessage", "id": "user-1", "clientId": own,
                "content": [{ "type": "text", "text": "Hello" }] }),
    );
    chat.item("started", with(message("answer-1", ""), json!({})));
    chat.say(
        "item/agentMessage/delta",
        json!({ "itemId": "answer-1", "delta": "Good " }),
    );
    chat.say(
        "item/agentMessage/delta",
        json!({ "itemId": "answer-1", "delta": "day" }),
    );
    chat.sync();
    assert_eq!(text(&chat, "answer-1"), "Good day");
    assert_eq!(chat.shown("answer-1").state, ItemState::Running);
    chat.item("completed", message("answer-1", "Good day."));
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    assert_eq!(text(&chat, "answer-1"), "Good day.");
    assert_eq!(chat.conversation.items(None).len(), 2);
}

#[test]
fn what_prevents_the_chat_is_told() {
    let mut chat = Chat::start(|_| {});
    let asked = chat.expect("initialize");
    chat.answer(&asked, json!({ "userAgent": "made/0.179.3 (Test)" }));
    let error = chat.ended();
    assert_eq!(
        *error.reason(),
        Reason::TooOld {
            needed: codex::NEEDED,
            installed: "0.179.3".into()
        }
    );

    let mut chat = Chat::start(|_| {});
    let asked = chat.expect("initialize");
    chat.answer(&asked, json!({ "userAgent": "made/0.180.0 (Test)" }));
    chat.expect("initialized");
    let asked = chat.expect("account/read");
    chat.answer(
        &asked,
        json!({ "account": null, "requiresOpenaiAuth": true }),
    );
    assert_eq!(*chat.ended().reason(), Reason::SignedOut);

    for (words, reason) in [
        ("thread x already has an active writer", Reason::InUse),
        ("no rollout found for thread id x", Reason::NotFound),
        ("something else", Reason::NotStarted),
    ] {
        let mut chat = Chat::start(|open| open.conversation = Some(THREAD.into()));
        chat.greet();
        let asked = chat.expect("thread/resume");
        chat.refuse(&asked, words);
        let error = chat.ended();
        assert_eq!(*error.reason(), reason);
        assert_eq!(error.detail().unwrap().as_str(), words);
    }

    let mut chat = Chat::start(|_| {});
    chat.peer.order("errors broken configuration");
    chat.peer.order("exit 1");
    let error = chat.ended();
    assert_eq!(*error.reason(), Reason::NotStarted);
    assert_eq!(error.detail().unwrap().as_str(), "broken configuration");

    let home = tempfile::tempdir().unwrap();
    for (program, conversation) in [
        ("/nowhere/codex", None),
        (env!("CARGO_BIN_EXE_made-chat-scripted-agent"), Some("../x")),
    ] {
        let mut open = peer::open_in(home.path(), 1);
        open.program = program.into();
        open.conversation = conversation.map(Into::into);
        let (sender, _events) = std::sync::mpsc::channel();
        let error = codex::open(open, sender, std::sync::Arc::new(|_| {}))
            .err()
            .unwrap();
        let expected = if conversation.is_some() {
            Reason::NotFound
        } else {
            Reason::NotStarted
        };
        assert_eq!(*error.reason(), expected);
    }
}

#[test]
fn an_unexpected_end_interrupts_the_answer() {
    let mut chat = Chat::new();
    chat.ask("Go");
    chat.item("started", message("answer-1", ""));
    chat.sync();
    chat.peer.order("exit 3");
    assert_eq!(*chat.ended().reason(), Reason::Ended);
    assert_eq!(chat.shown("answer-1").state, ItemState::Interrupted);
}

#[test]
fn a_stored_conversation_opens_in_pages() {
    let (mut chat, page) = Chat::resuming(|_| {});
    assert_eq!(page["params"]["sortDirection"], "desc");
    assert_eq!(page["params"]["itemsView"], "full");
    let turn = |id: &str, status: &str, items: Value| json!({ "id": id, "status": status, "items": items });
    let user = |id: &str, text: &str, client: Option<&str>| {
        json!({ "type": "userMessage", "id": id, "clientId": client,
                "content": [{ "type": "text", "text": text }] })
    };
    let asks = json!({
        "type": "agentMessage", "id": "ask-1", "text": "x", "delivery": "async",
        "questions": [{ "title": "Which?", "options": ["JSON", "SQLite"] }],
    });
    chat.answer(
        &page,
        json!({
            "data": [
                with(
                    turn("t3", "failed", json!([user("u3", "Three", None)])),
                    json!({ "error": { "message": "Limit reached", "codexErrorInfo": "usageLimitExceeded" } }),
                ),
                turn("t2", "completed", json!([
                    user("u2", "Two", None),
                    { "type": "reasoning", "id": "r0", "summary": [], "content": [] },
                    { "type": "reasoning", "id": "r1", "summary": ["First", "Then"], "content": [] },
                    asks,
                    user("u2b", "SQLite", Some("made-reply-ask-1")),
                    command("c1", "completed", json!({ "aggregatedOutput": "ok\n", "exitCode": 0 })),
                    command("c2", "inProgress", json!({})),
                    { "type": "subAgentActivity", "id": "s1", "kind": "started",
                      "agentThreadId": "agent-1", "agentPath": "/root/helper",
                      "model": "small-1", "reasoningEffort": "low" },
                    { "type": "subAgentActivity", "id": "s2", "kind": "completed",
                      "agentThreadId": "agent-1", "agentPath": "/root/helper",
                      "model": null, "reasoningEffort": null },
                    { "type": "subAgentActivity", "id": "s3", "kind": "started",
                      "agentThreadId": "agent-2", "agentPath": "/root/lost" },
                    message("a2", "Second"),
                ])),
            ],
            "nextCursor": "older-1",
        }),
    );
    // An older record does not have the model.
    let asked = chat.expect("thread/read");
    assert_eq!(
        asked["params"],
        json!({ "threadId": "agent-2", "includeTurns": false })
    );
    chat.answer(
        &asked,
        json!({ "thread": { "id": "agent-2", "status": { "type": "notLoaded" },
            "agentNickname": "Euclid", "agentRole": "explorer",
            "model": "gone-1", "reasoningEffort": null } }),
    );
    let asked = chat.expect("thread/backgroundTerminals/list");
    chat.answer(&asked, json!({ "data": [] }));
    chat.idle(Outcome::None);

    let ids: Vec<_> = chat
        .conversation
        .items(None)
        .iter()
        .map(|item| item.id.as_str().to_owned())
        .collect();
    assert_eq!(
        ids,
        ["u2", "r1", "ask-1", "c1", "c2", "s1", "s3", "a2", "u3", "error-t3"]
    );
    assert_eq!(chat.conversation.id().unwrap().as_str(), THREAD);
    assert_eq!(chat.conversation.title().unwrap().as_str(), "Stored name");
    assert_eq!(text(&chat, "r1"), "First\n\nThen");
    assert_eq!(
        question(&chat, "ask-1").replies,
        [reply("0", Some("1"), None)]
    );
    assert_eq!(chat.shown("c2").state, ItemState::Interrupted);
    assert!(matches!(
        &chat.shown("error-t3").kind,
        ItemKind::Notice(Notice {
            kind: NoticeKind::Limit,
            ..
        })
    ));
    let states: Vec<_> = chat
        .conversation
        .tasks()
        .iter()
        .map(|task| (task.description.as_str().to_owned(), task.state))
        .collect();
    assert_eq!(
        states,
        [
            ("helper".to_owned(), TaskState::Done),
            ("lost".to_owned(), TaskState::Lost)
        ]
    );
    assert_eq!(facts(&chat, "agent-1"), told("helper", "Small", "low"));
    chat.until(|chat| chat.tasks()[1].model.is_some());
    assert_eq!(facts(&chat, "agent-2"), told("lost", "gone-1", ""));
    let loading = position(&chat, |event| {
        matches!(event, Event::Activity(Activity::Loading))
    });
    let history = position(&chat, |event| matches!(event, Event::History { .. }));
    let task = position(&chat, |event| matches!(event, Event::Task(_)));
    assert!(loading < history && history < task);

    // What is before is looked through without loading it, also in parts.
    let action = chat.conversation.look_back().unwrap();
    chat.act(action);
    let page = chat.expect("thread/turns/list");
    assert_eq!(page["params"]["cursor"], "older-1");
    chat.answer(&page, json!({ "data": [], "filler": "x".repeat(9 << 20) }));
    let smaller = chat.expect("thread/turns/list");
    assert!(smaller["params"]["limit"].as_u64() < page["params"]["limit"].as_u64());
    let text_of = |id: &str, text: &str| turn(id, "completed", json!([message("x", text)]));
    chat.answer(
        &smaller,
        json!({ "data": [text_of("t0", "Nothing")], "nextCursor": "older-0" }),
    );
    let last = chat.expect("thread/turns/list");
    assert_eq!(last["params"]["cursor"], "older-0");
    chat.answer(
        &last,
        json!({ "data": [text_of("t", "[page](page.html)")], "nextCursor": null }),
    );
    chat.until(|chat| {
        matches!(chat.earlier(), made_chat::Earlier::Found { items, whole: true } if items.len() == 1)
    });

    // Older ones, and a page that is too large comes in parts.
    let action = chat.conversation.load_older(None).unwrap();
    chat.act(action);
    let page = chat.expect("thread/turns/list");
    assert_eq!(page["params"]["cursor"], "older-1");
    chat.answer(&page, json!({ "data": [], "filler": "x".repeat(9 << 20) }));
    let smaller = chat.expect("thread/turns/list");
    assert!(smaller["params"]["limit"].as_u64() < page["params"]["limit"].as_u64());
    assert_eq!(smaller["params"]["cursor"], "older-1");
    chat.answer(
        &smaller,
        json!({ "data": [turn("t1", "completed", json!([user("u1", "One", None)]))], "nextCursor": null }),
    );
    chat.until(|chat| chat.items(None).len() == 11);
    assert_eq!(text(&chat, "u1"), "One");
    assert_eq!(chat.conversation.older(None), Older::No);

    // A subagent is read when it is opened.
    chat.act(Action::Follow {
        task: "agent-1".into(),
        open: true,
    });
    let page = chat.expect("thread/turns/list");
    assert_eq!(page["params"]["threadId"], "agent-1");
    chat.answer(
        &page,
        json!({ "data": [turn("x", "completed", json!([message("a2", "From the helper")]))] }),
    );
    let task = TaskId::from("agent-1");
    chat.until(|chat| chat.items(Some(&task)).len() == 1);
    assert_eq!(text(&chat, "agent-1:a2"), "From the helper");
    assert_eq!(text(&chat, "a2"), "Second");
}

#[test]
fn a_conversation_whose_items_cannot_be_read_still_opens() {
    let (mut chat, page) = Chat::resuming(|_| {});
    chat.refuse(&page, "not available");
    chat.expect("thread/backgroundTerminals/list");
    chat.idle(Outcome::None);
    assert_eq!(chat.conversation.items(None).len(), 1);
    chat.ask("Go on");
}

#[test]
fn an_answer_shows_its_thinking_commands_changes_and_tools() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.item(
        "started",
        json!({ "type": "reasoning", "id": "r1", "summary": [], "content": [] }),
    );
    for (method, more) in [
        (
            "item/reasoning/summaryPartAdded",
            json!({ "summaryIndex": 0 }),
        ),
        ("item/reasoning/summaryTextDelta", json!({ "delta": "One" })),
        (
            "item/reasoning/summaryPartAdded",
            json!({ "summaryIndex": 1 }),
        ),
        ("item/reasoning/summaryTextDelta", json!({ "delta": "Two" })),
    ] {
        chat.say(method, with(json!({ "itemId": "r1" }), more));
    }
    chat.sync();
    assert_eq!(text(&chat, "r1"), "One\n\nTwo");
    chat.item(
        "completed",
        json!({ "type": "reasoning", "id": "r1", "summary": ["One", "Two"], "content": [] }),
    );

    chat.item("started", command("c1", "inProgress", json!({})));
    chat.say(
        "item/commandExecution/outputDelta",
        json!({ "itemId": "c1", "delta": "working\n" }),
    );
    chat.sync();
    assert_eq!(chat.tool("c1").output.head(), "working\n");
    assert_eq!(chat.shown("c1").state, ItemState::Running);
    chat.item(
        "completed",
        command(
            "c1",
            "failed",
            json!({ "aggregatedOutput": "working\nbad\n", "exitCode": 2 }),
        ),
    );
    chat.item(
        "completed",
        command(
            "c2",
            "completed",
            json!({ "commandActions": [
                { "type": "read", "command": "cat a", "name": "a", "path": "a" },
            ]}),
        ),
    );
    chat.item(
        "completed",
        json!({
            "type": "fileChange", "id": "f1", "status": "completed",
            "changes": [
                { "path": "/work/new", "kind": { "type": "add" }, "diff": "text\n" },
                { "path": "/work/old", "kind": { "type": "delete" }, "diff": "gone\n" },
                { "path": "/work/a", "kind": { "type": "update", "move_path": "/work/b" },
                  "diff": "@@ -1 +1 @@\n-x\n+y\n\n\nMoved to: /work/b" },
                { "path": "/work/c", "kind": { "type": "update", "move_path": null },
                  "diff": "@@ -1 +1 @@\n-x\n+y\n" },
            ],
        }),
    );
    chat.item(
        "completed",
        json!({
            "type": "mcpToolCall", "id": "m1", "server": "files", "tool": "look",
            "arguments": { "at": "x" }, "status": "completed",
            "result": { "content": [
                { "type": "text", "text": "found" },
                { "type": "image", "data": "AAEC", "mimeType": "image/png" },
            ]},
        }),
    );
    chat.item("completed", json!({ "type": "hologram", "id": "x1" }));
    chat.item(
        "completed",
        json!({ "type": "contextCompaction", "id": "k1" }),
    );
    chat.say(
        "turn/plan/updated",
        json!({ "explanation": "How", "plan": [
            { "step": "Read", "status": "completed" }, { "step": "Write", "status": "inProgress" },
        ]}),
    );
    chat.finish("completed");
    chat.idle(Outcome::Completed);

    let failed = chat.tool("c1");
    assert_eq!(chat.shown("c1").state, ItemState::Failed);
    assert_eq!((failed.exit_code, failed.error.is_some()), (Some(2), true));
    assert_eq!(failed.output.head(), "working\nbad\n");
    assert_eq!(
        failed.what,
        ToolUse::Command {
            command: "make test".into(),
            directory: Some("/work".into())
        }
    );
    assert_eq!(
        failed.input.as_ref().unwrap().as_str(),
        "/bin/zsh -lc 'make test'"
    );
    assert_eq!(chat.tool("c2").what, ToolUse::Read("/work/a".into()));
    let changes = &chat.tool("f1").changes;
    assert_eq!(changes[0].kind, FileChangeKind::Added);
    assert_eq!(
        changes[1].diff,
        Diff::Texts {
            before: "gone\n".into(),
            after: "".into()
        }
    );
    assert_eq!(changes[2].path, "/work/b".into());
    assert_eq!(
        changes[2].kind,
        FileChangeKind::Moved {
            from: "/work/a".into()
        }
    );
    assert_eq!(changes[2].diff, Diff::Patch("@@ -1 +1 @@\n-x\n+y\n".into()));
    assert_eq!(changes[3].kind, FileChangeKind::Modified);
    let call = chat.tool("m1");
    assert_eq!(call.what, ToolUse::Other("files: look".into()));
    assert_eq!((call.output.head(), call.images.len()), ("found", 1));
    assert!(
        matches!(&chat.shown("x1").kind, ItemKind::Unknown(unknown) if unknown.name.as_str() == "hologram")
    );
    assert!(matches!(
        &chat.shown("k1").kind,
        ItemKind::Notice(Notice {
            kind: NoticeKind::Compaction,
            ..
        })
    ));
    match &chat.shown("steps-turn-1").kind {
        ItemKind::Plan(plan) => assert_eq!(plan.steps[1].state, StepState::Running),
        _ => panic!("no plan"),
    }
}

#[test]
fn a_command_is_asked_for_with_the_choices_that_came() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.item("started", command("c1", "inProgress", json!({})));
    let rule =
        json!({ "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["touch", "a b"] } });
    let host = json!({ "applyNetworkPolicyAmendment": {
        "network_policy_amendment": { "action": "allow", "host": "example.org" } } });
    let ask = |chat: &mut Chat, id: Value| {
        chat.request(
            id,
            "item/commandExecution/requestApproval",
            json!({
                "itemId": "c1", "command": "/bin/zsh -lc 'make test'", "cwd": "/work",
                "reason": "Needs the internet",
                "networkApprovalContext": { "host": "example.org", "protocol": "https" },
                "availableDecisions": ["accept", rule, host, "acceptForSession", "newKind", "cancel"],
            }),
        );
        chat.until(|chat| chat.needs_attention());
    };
    ask(&mut chat, json!(0));
    let permission = chat.permission();
    assert_eq!(
        permission.subjects,
        [
            Subject::Command {
                command: "/bin/zsh -lc 'make test'".into(),
                directory: Some("/work".into())
            },
            Subject::Address("https://example.org".into()),
        ]
    );
    assert_eq!(
        permission.reason.as_ref().unwrap().as_str(),
        "Needs the internet"
    );
    assert_eq!(chat.conversation.requests()[0].item, Some("c1".into()));
    let choices: Vec<_> = permission
        .choices
        .iter()
        .map(|choice| (choice.effect, choice.lasts, choice.covers.clone()))
        .collect();
    assert_eq!(
        choices,
        [
            (Effect::Allow, Lasts::Once, vec![]),
            (
                Effect::Allow,
                Lasts::Always,
                vec![Cover::Rule("touch \"a b\"".into())]
            ),
            (
                Effect::Allow,
                Lasts::Always,
                vec![Cover::Host("example.org".into())]
            ),
            (Effect::Allow, Lasts::Conversation, vec![]),
            (Effect::Refuse, Lasts::Once, vec![]),
            (Effect::RefuseAndStop, Lasts::Once, vec![]),
        ]
    );

    // What was refused goes on, although only stopping was offered.
    chat.choose("refuse");
    assert_eq!(
        chat.hear(),
        json!({ "id": 0, "result": { "decision": "decline" } })
    );
    chat.say("serverRequest/resolved", json!({ "requestId": 0 }));
    chat.item("completed", command("c1", "declined", json!({})));
    chat.sync();
    assert_eq!(chat.shown("c1").state, ItemState::Refused);
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    let ends = |chat: &Chat| {
        let events = chat.seen.iter();
        events
            .filter(|event| matches!(event, Event::RequestEnded(_)))
            .count()
    };
    assert_eq!(ends(&chat), 1);

    // A decision goes back as it came.
    ask(&mut chat, json!("a"));
    chat.choose("decision-1");
    assert_eq!(
        chat.hear(),
        json!({ "id": "a", "result": { "decision": rule } })
    );

    // Answered elsewhere: nothing is sent, and a late answer is refused.
    ask(&mut chat, json!(5));
    let ticket = chat.conversation.requests()[0].ticket();
    let late = chat
        .conversation
        .answer(
            ticket,
            Answer::Choice {
                choice: "allow".into(),
                reason: None,
            },
        )
        .unwrap();
    chat.say("serverRequest/resolved", json!({ "requestId": 5 }));
    chat.sync();
    chat.act(late);
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    let last = chat
        .seen
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::AnswerRefused { error, .. } => Some(error.reason().clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(last, Reason::Withdrawn);
}

#[test]
fn what_is_missing_or_unknown_is_never_approved() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.request(
        json!(1),
        "item/fileChange/requestApproval",
        json!({ "itemId": "unknown" }),
    );
    chat.until(|chat| chat.needs_attention());
    assert_eq!(chat.permission().incomplete, Some(Incomplete::Missing));
    assert_eq!(offered(&chat), ["refuse"]);
    chat.choose("refuse");
    assert_eq!(chat.hear()["result"]["decision"], "decline");

    chat.request(
        json!(2),
        "item/commandExecution/requestApproval",
        json!({ "itemId": "c1", "command": "x".repeat(9 << 20) }),
    );
    chat.until(|chat| chat.needs_attention());
    assert_eq!(chat.permission().incomplete, Some(Incomplete::TooLarge));
    chat.choose("refuse");
    assert_eq!(chat.hear()["result"]["decision"], "decline");

    chat.request(json!(3), "item/dream/requestApproval", json!({}));
    chat.until(|chat| chat.needs_attention());
    assert!(matches!(
        chat.conversation.requests()[0].kind,
        RequestKind::Unknown { .. }
    ));
    assert_eq!(offered(&chat), ["refuse"]);
    chat.choose("refuse");
    let answer = chat.hear();
    assert_eq!(answer["id"], 3);
    assert!(answer["error"].is_object() && answer.get("result").is_none());

    // One that is not about a conversation.
    chat.peer
        .say(&json!({ "id": 4, "method": "attestation/generate", "params": {} }));
    let answer = chat.hear();
    assert!(answer["id"] == 4 && answer["error"].is_object());

    // An address that a server wants opened.
    chat.request(
        json!(5),
        "mcpServer/elicitation/request",
        json!({ "mode": "url", "url": "https://example.org", "message": "Sign in", "serverName": "s" }),
    );
    chat.until(|chat| chat.needs_attention());
    assert_eq!(offered(&chat), ["refuse"]);
}

/// Whether the user can allow the request, after `item` was told.
fn may_allow(item: Option<Value>, method: &str, params: Value) -> bool {
    let mut chat = Chat::new();
    chat.ask("Work");
    if let Some(item) = item {
        chat.item("started", item);
    }
    chat.request(json!(1), method, params);
    chat.until(|chat| chat.needs_attention());
    let allows = offered(&chat).contains(&"allow".to_owned());
    let missing = (!allows).then_some(Incomplete::Missing);
    assert_eq!(chat.permission().incomplete, missing);
    allows
}

#[test]
fn a_change_without_its_content_cannot_be_allowed() {
    let update = json!({ "type": "update", "move_path": null });
    let moved = json!({ "type": "update", "move_path": "/work/b" });
    let whole = json!({ "path": "/work/x", "kind": { "type": "add" }, "diff": "a" });
    for (changes, allowed) in [
        (
            json!([{ "path": "/work/a", "kind": { "type": "add" } }]),
            false,
        ),
        (
            json!([{ "path": "/work/a", "kind": { "type": "delete" } }]),
            false,
        ),
        (json!([{ "path": "/work/a", "kind": update }]), false),
        (
            json!([{ "path": "/work/a", "kind": update, "diff": null }]),
            false,
        ),
        (
            json!([{ "path": "/work/a", "kind": update, "diff": "" }]),
            false,
        ),
        (json!([{ "path": "/work/a", "kind": moved }]), false),
        (
            json!([whole, { "kind": { "type": "add" }, "diff": "b" }]),
            false,
        ),
        (json!([whole, { "path": "/work/a", "kind": update }]), false),
        // A file without content is one too.
        (
            json!([{ "path": "/work/a", "kind": { "type": "add" }, "diff": "" }]),
            true,
        ),
        (
            json!([{ "path": "/work/a", "kind": { "type": "delete" }, "diff": "" }]),
            true,
        ),
        (
            json!([{ "path": "/work/a", "kind": update, "diff": "@@ -1 +1 @@\n-x\n+y\n" }]),
            true,
        ),
        (
            json!([{ "path": "/work/a", "kind": moved, "diff": "\n\nMoved to: /work/b" }]),
            true,
        ),
    ] {
        let told = changes.to_string();
        let item =
            json!({ "type": "fileChange", "id": "f1", "status": "inProgress", "changes": changes });
        let method = "item/fileChange/requestApproval";
        let allows = may_allow(Some(item), method, json!({ "itemId": "f1" }));
        assert_eq!(allows, allowed, "{told}");
    }
}

#[test]
fn a_command_or_tool_without_its_content_cannot_be_allowed() {
    let command = "item/commandExecution/requestApproval";
    let server = "mcpServer/elicitation/request";
    let network = |host: Value| json!({ "itemId": "c1", "networkApprovalContext": { "host": host, "protocol": "https" } });
    let tool = |words: &str| {
        json!({
            "mode": "form", "serverName": "files", "message": words,
            "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_params": {} },
        })
    };
    for (method, params, allowed) in [
        (command, json!({ "itemId": "c1" }), false),
        (command, json!({ "itemId": "c1", "command": " " }), false),
        (
            command,
            with(network("a.example".into()), json!({ "command": "" })),
            false,
        ),
        (command, network(Value::Null), false),
        (server, tool(""), false),
        (command, json!({ "itemId": "c1", "command": "make" }), true),
        (
            command,
            json!({ "itemId": "c1", "command": "\n", "kind": "writeStdin" }),
            true,
        ),
        (command, network("a.example".into()), true),
        (server, tool("Allow files to run wipe?"), true),
    ] {
        let told = params.to_string();
        assert_eq!(may_allow(None, method, params), allowed, "{told}");
    }
}

#[test]
fn changes_permissions_and_tools_of_servers_are_asked_for() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.item(
        "started",
        json!({ "type": "fileChange", "id": "f1", "status": "inProgress",
                "changes": [{ "path": "/etc/x", "kind": { "type": "add" }, "diff": "a" }] }),
    );
    chat.request(
        json!(1),
        "item/fileChange/requestApproval",
        json!({ "itemId": "f1", "grantRoot": "/etc" }),
    );
    chat.until(|chat| chat.needs_attention());
    let subjects = &chat.permission().subjects;
    assert!(matches!(&subjects[0], Subject::Changes(changes) if changes.len() == 1));
    assert!(matches!(
        &subjects[1],
        Subject::Files {
            access: Access::Write,
            ..
        }
    ));
    assert_eq!(offered(&chat), ["allow", "refuse"]);
    chat.choose("allow");
    assert_eq!(
        chat.hear(),
        json!({ "id": 1, "result": { "decision": "accept" } })
    );

    let wanted = json!({
        "fileSystem": { "read": ["/a"], "write": ["/b"], "entries": [
            { "access": "write", "path": { "type": "glob_pattern", "pattern": "/c/*" } } ] },
        "network": { "enabled": true },
        "camera": { "enabled": true },
    });
    for (choice, granted) in [("allow", wanted.clone()), ("refuse", json!({}))] {
        chat.request(
            json!(2),
            "item/permissions/requestApproval",
            json!({ "itemId": "p1", "permissions": wanted, "cwd": "/work" }),
        );
        chat.until(|chat| chat.needs_attention());
        assert_eq!(chat.permission().subjects.len(), 5, "nothing is left out");
        chat.choose(choice);
        assert_eq!(
            chat.hear()["result"],
            json!({ "permissions": granted, "scope": "turn" })
        );
        chat.sync();
        // The number is used once per conversation; another takes the next.
        if choice == "allow" {
            chat.conversation.reopen();
            chat.say("turn/started", json!({ "turn": { "id": "turn-1" } }));
        }
    }

    chat.item(
        "started",
        json!({ "type": "mcpToolCall", "id": "m1", "server": "files", "tool": "wipe",
                "arguments": { "at": "/x" }, "status": "inProgress" }),
    );
    chat.request(
        json!(3),
        "mcpServer/elicitation/request",
        json!({
            "mode": "form", "serverName": "files", "message": "Allow files to run wipe?",
            "requestedSchema": { "type": "object", "properties": {} },
            "_meta": { "codex_approval_kind": "mcp_tool_call", "persist": ["session", "always"] },
        }),
    );
    chat.until(|chat| chat.needs_attention());
    assert_eq!(
        chat.permission().subjects,
        [Subject::Tool {
            name: "files: wipe".into(),
            input: "{\n  \"at\": \"/x\"\n}".into()
        }]
    );
    assert_eq!(offered(&chat), ["allow", "session", "always", "refuse"]);
    chat.choose("session");
    assert_eq!(
        chat.hear()["result"],
        json!({ "action": "accept", "content": {}, "_meta": { "persist": "session" } })
    );
}

#[test]
fn a_form_of_a_server_is_filled_in() {
    let mut chat = Chat::new();
    chat.ask("Work");
    let form = json!({
        "mode": "form", "serverName": "s", "message": "Who?",
        "requestedSchema": { "type": "object", "required": ["name"], "properties": {
            "age": { "type": "integer" },
            "color": { "type": "string", "oneOf": [{ "const": "r", "title": "Red" }] },
            "name": { "type": "string", "title": "Name" },
            "sure": { "type": "boolean" },
        }},
    });
    chat.request(json!(1), "mcpServer/elicitation/request", form.clone());
    chat.until(|chat| chat.needs_attention());
    chat.reply(Answer::Replies(vec![
        reply("age", None, Some("7")),
        reply("color", Some("r"), None),
        reply("name", None, Some("Ada")),
        reply("sure", Some("false"), None),
    ]));
    assert_eq!(
        chat.hear()["result"],
        json!({ "action": "accept",
                "content": { "age": 7, "color": "r", "name": "Ada", "sure": false } })
    );
    chat.request(json!(2), "mcpServer/elicitation/request", form);
    chat.until(|chat| chat.needs_attention());
    chat.reply(Answer::Skip);
    assert_eq!(chat.hear()["result"], json!({ "action": "decline" }));
}

#[test]
fn a_question_in_a_message_is_answered_while_the_answer_goes_on() {
    let mut chat = Chat::new();
    chat.ask("Plan");
    let asks = |id: &str| {
        json!({
            "type": "agentMessage", "id": id, "text": "Which?\n- JSON\n- SQLite",
            "phase": "final_answer", "delivery": "async",
            "questions": [{ "title": "Which?", "options": ["JSON", "SQLite"] }],
        })
    };
    chat.item("started", asks("q1"));
    chat.item("completed", asks("q1"));
    chat.until(|chat| chat.needs_attention());
    let request = &chat.conversation.requests()[0];
    assert!(request.optional);
    assert_eq!(request.item, Some("q1".into()));
    assert_eq!(chat.shown("q1").state, ItemState::Running);
    chat.reply(Answer::Replies(vec![reply("0", Some("1"), None)]));
    let sent = chat.expect("turn/steer");
    assert_eq!(sent["params"]["expectedTurnId"], "turn-1");
    assert_eq!(
        sent["params"]["input"],
        json!([{ "type": "text", "text": "SQLite" }])
    );
    assert_eq!(sent["params"]["clientUserMessageId"], "made-reply-q1");
    chat.answer(&sent, json!({ "turnId": "turn-1" }));
    chat.item(
        "completed",
        json!({ "type": "userMessage", "id": "u9", "clientId": "made-reply-q1",
                "content": [{ "type": "text", "text": "SQLite" }] }),
    );
    chat.sync();
    assert_eq!(chat.shown("q1").state, ItemState::Done);
    assert_eq!(question(&chat, "q1").replies, [reply("0", Some("1"), None)]);
    assert!(chat.conversation.item(&"u9".into()).is_none());

    // One left open by the end of the answer can still be answered.
    chat.item("completed", asks("q2"));
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    assert_eq!(chat.conversation.requests().len(), 1);
    assert_eq!(chat.shown("q2").state, ItemState::Running);
    chat.reply(Answer::Replies(vec![reply("0", None, Some("Both"))]));
    let sent = chat.begin();
    assert_eq!(sent["params"]["input"][0]["text"], "Both");
    chat.sync();
    assert_eq!(
        question(&chat, "q2").replies,
        [reply("0", None, Some("Both"))]
    );

    // Skipping tells nobody, and a further message leaves a question open.
    chat.item("completed", asks("q3"));
    chat.until(|chat| chat.needs_attention());
    chat.reply(Answer::Skip);
    chat.sync();
    assert!(question(&chat, "q3").skipped);
    chat.item("completed", asks("q4"));
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    chat.ask("Something else");
    chat.sync();
    assert!(chat.conversation.requests().is_empty());
    assert_eq!(chat.shown("q4").state, ItemState::Done);
}

#[test]
fn questions_of_subagents_with_the_same_name_are_apart() {
    let mut chat = Chat::new();
    chat.ask("Delegate");
    let asks = json!({
        "type": "agentMessage", "id": "q1", "text": "Which?\n- JSON\n- SQLite",
        "phase": "final_answer", "delivery": "async",
        "questions": [{ "title": "Which?", "options": ["JSON", "SQLite"] }],
    });
    for thread in ["agent-1", "agent-2"] {
        chat.item(
            "started",
            json!({ "type": "subAgentActivity", "id": format!("s-{thread}"), "kind": "started",
                    "agentThreadId": thread, "agentPath": format!("/root/{thread}"),
                    "model": "small-1", "reasoningEffort": "low"  }),
        );
        for (method, more) in [
            (
                "turn/started",
                json!({ "turn": { "id": "x1", "items": [], "status": "inProgress" } }),
            ),
            ("item/completed", json!({ "item": asks })),
        ] {
            let params = with(json!({ "threadId": thread, "turnId": "x1" }), more);
            chat.peer
                .say(&json!({ "method": method, "params": params }));
        }
    }
    chat.until(|chat| chat.requests().len() == 2);
    let tickets: Vec<_> = chat.conversation.requests().to_vec();
    assert_ne!(tickets[0].id, tickets[1].id);
    assert_eq!(tickets[1].task, Some("agent-2".into()));

    // The second one is answered first, and only that one ends.
    let answer = |word: &str| Answer::Replies(vec![reply("0", None, Some(word))]);
    let action = chat.conversation.answer(tickets[1].ticket(), answer("Two"));
    chat.act(action.unwrap());
    let sent = chat.expect("turn/steer");
    assert_eq!(sent["params"]["threadId"], "agent-2");
    // Both answers would have the same name, so this one waits.
    let action = chat.conversation.answer(tickets[0].ticket(), answer("One"));
    chat.act(action.unwrap());
    chat.until(|chat| chat.requests().len() == 1);
    chat.answer(&sent, json!({ "turnId": "x1" }));
    chat.sync();
    assert_eq!(question(&chat, "agent-2:q1").replies.len(), 1);
    assert_eq!(chat.shown("agent-1:q1").state, ItemState::Running);
    let ticket = chat.conversation.requests()[0].ticket();
    let action = chat.conversation.answer(ticket, answer("One"));
    chat.act(action.unwrap());
    let sent = chat.expect("turn/steer");
    assert_eq!(sent["params"]["threadId"], "agent-1");
    chat.answer(&sent, json!({ "turnId": "x1" }));
    chat.until(|chat| chat.requests().is_empty());
    chat.sync();
    assert_eq!(question(&chat, "agent-1:q1").replies.len(), 1);
}

#[test]
fn an_answer_over_the_limit_leaves_no_message_on_its_way() {
    let long = || "x".repeat(made_chat::wire::MAX_MESSAGE);
    let mut chat = Chat::new();
    chat.send(text_prompt("Hello"));
    let asked = chat.expect("turn/start");
    chat.answer(
        &asked,
        json!({ "turn": { "id": "turn-1", "items": [], "z": long() } }),
    );
    // Codex has it, so it is not given back.
    chat.until(|chat| chat.queue().is_empty());
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    chat.say("turn/started", json!({ "turn": { "id": "turn-1" } }));
    chat.finish("completed");
    chat.idle(Outcome::Completed);

    // An error has its number at the end.
    for at_end in [true, false] {
        chat.send(text_prompt("Again"));
        let asked = chat.expect("turn/start");
        let error = json!({ "code": -32600, "message": long() });
        let id = &asked["id"];
        chat.peer.say_as_written(&if at_end {
            format!(r#"{{"error":{error},"id":{id}}}"#)
        } else {
            format!(r#"{{"id":{id},"error":{error}}}"#)
        });
        chat.until(|chat| !chat.is_working());
        assert!(matches!(
            chat.conversation.queue()[0].state(),
            QueuedState::Refused(error) if *error.reason() == Reason::Refused
        ));
        let id = chat.conversation.queue()[0].id();
        chat.conversation.remove_queued(id);
    }
}

#[test]
fn a_question_that_codex_waits_for_is_answered_in_its_form() {
    let mut chat = Chat::new();
    chat.ask("Plan");
    let ask = json!({
        "itemId": "call-1", "isBlocking": true,
        "questions": [
            { "id": "store", "header": "Store", "question": "Which?", "isOther": true,
              "options": [{ "label": "JSON", "description": "Text" }, { "label": "SQLite", "description": "" }] },
            { "id": "key", "header": "", "question": "The key?", "isSecret": true, "options": null },
        ],
    });
    chat.request(json!(1), "item/tool/requestUserInput", ask.clone());
    chat.until(|chat| chat.needs_attention());
    assert!(!chat.conversation.requests()[0].optional);
    chat.reply(Answer::Replies(vec![
        reply("store", Some("1"), Some("small")),
        reply("key", None, Some("hush")),
    ]));
    assert_eq!(
        chat.hear(),
        json!({ "id": 1, "result": { "answers": {
            "store": { "answers": ["SQLite", "small"] }, "key": { "answers": ["hush"] } } } })
    );
    chat.sync();
    let record = question(&chat, "call-1");
    assert_eq!(record.replies[0], reply("store", Some("1"), Some("small")));
    assert_eq!(record.replies[1].written, None, "a secret is not kept");

    chat.request(
        json!(2),
        "item/tool/requestUserInput",
        with(ask, json!({ "itemId": "call-2" })),
    );
    chat.until(|chat| chat.needs_attention());
    chat.reply(Answer::Skip);
    assert_eq!(chat.hear()["result"], json!({ "answers": {} }));
    chat.sync();
    assert!(question(&chat, "call-2").skipped);
}

#[test]
fn a_plan_is_carried_out_or_talked_about() {
    let mut chat = Chat::new();
    let change = chat
        .conversation
        .set_option(OptionKind::Mode, &"plan".into())
        .unwrap();
    chat.act(change);
    let asked = chat.expect("thread/settings/update");
    let mode = &asked["params"]["collaborationMode"];
    assert_eq!(mode["mode"], "plan");
    assert_eq!(mode["settings"]["model"], "big-1");
    assert_eq!(mode["settings"]["reasoning_effort"], "low");
    chat.answer(&asked, json!({}));
    chat.until(|chat| {
        chat.option(OptionKind::Mode)
            .is_some_and(|mode| mode.current == Some("plan".into()))
    });

    let plan = |chat: &mut Chat, id: &str| {
        chat.item("started", json!({ "type": "plan", "id": id, "text": "" }));
        chat.say(
            "item/plan/delta",
            json!({ "itemId": id, "delta": "# Plan" }),
        );
        chat.item(
            "completed",
            json!({ "type": "plan", "id": id, "text": "# Plan" }),
        );
        chat.finish("completed");
        chat.idle(Outcome::Completed);
        assert_eq!(chat.conversation.requests()[0].item, Some(id.into()));
    };
    chat.ask("Plan it");
    plan(&mut chat, "p1");
    match &chat.conversation.requests()[0].kind {
        RequestKind::Plan(plan) => assert_eq!(plan.text.as_str(), "# Plan"),
        _ => panic!("no plan"),
    }
    chat.reply(Answer::Choice {
        choice: "refuse".into(),
        reason: Some("Shorter".into()),
    });
    let sent = chat.begin();
    assert_eq!(sent["params"]["input"][0]["text"], "Shorter");
    assert!(sent["params"].get("collaborationMode").is_none());

    plan(&mut chat, "p2");
    chat.choose("allow");
    let sent = chat.begin();
    assert_eq!(sent["params"]["input"][0]["text"], "Implement the plan.");
    assert_eq!(sent["params"]["collaborationMode"]["mode"], "default");
    chat.sync();
    assert!(chat.conversation.requests().is_empty());

    // A message in its place.
    plan(&mut chat, "p3");
    chat.ask("No, thanks");
    chat.sync();
    assert!(chat.conversation.requests().is_empty());
}

#[test]
fn a_subagent_has_its_own_conversation_and_goes_on_as_another_task() {
    let mut chat = Chat::new();
    chat.ask("Delegate");
    let activity = |kind: &str| {
        let told = kind == "started";
        json!({ "type": "subAgentActivity", "id": format!("s-{kind}"), "kind": kind,
                "agentThreadId": "agent-1", "agentPath": "/root/helper",
                "model": told.then_some("small-1"), "reasoningEffort": told.then_some("medium") })
    };
    let child = |chat: &mut Chat, method: &str, params: Value| {
        let params = with(json!({ "threadId": "agent-1", "turnId": "x1" }), params);
        chat.peer
            .say(&json!({ "method": method, "params": params }));
    };
    let turn =
        |id: &str, status: &str| json!({ "turn": { "id": id, "items": [], "status": status } });
    // Not known yet, and of nobody.
    child(
        &mut chat,
        "item/completed",
        json!({ "item": message("m0", "Early") }),
    );
    chat.item("started", activity("started"));
    chat.item("completed", activity("started"));
    child(&mut chat, "turn/started", turn("x1", "inProgress"));
    child(
        &mut chat,
        "item/completed",
        json!({ "item": message("m1", "Found it") }),
    );
    child(
        &mut chat,
        "item/started",
        json!({ "item": command("c1", "inProgress", json!({})) }),
    );
    let task = TaskId::from("agent-1");
    chat.until(|chat| chat.items(Some(&task)).len() == 2);
    assert_eq!(chat.tool("s-started").task, Some(task.clone()));
    assert!(chat.conversation.task(&task).unwrap().can_stop);

    chat.request(
        json!(8),
        "item/commandExecution/requestApproval",
        json!({ "threadId": "agent-1", "itemId": "c1", "command": "make test" }),
    );
    chat.until(|chat| chat.needs_attention());
    assert_eq!(chat.conversation.requests()[0].task, Some(task.clone()));
    assert_eq!(
        chat.conversation.requests()[0].item,
        Some("agent-1:c1".into())
    );
    chat.choose("allow");
    assert_eq!(chat.hear()["id"], 8);

    // Codex says of each whether the user may write to it.
    assert!(!chat.conversation.task(&task).unwrap().takes_messages);
    chat.act(Action::Follow {
        task: task.clone(),
        open: true,
    });
    let asked = chat.expect("thread/read");
    assert_eq!(asked["params"]["threadId"], "agent-1");
    chat.answer(
        &asked,
        json!({ "thread": { "id": "agent-1", "canAcceptDirectInput": true } }),
    );
    chat.until(|chat| chat.task(&task).unwrap().takes_messages);
    let action = chat.conversation.tell(&task, text_prompt("Look there"));
    chat.act(action.unwrap());
    let asked = chat.expect("turn/steer");
    assert_eq!(asked["params"]["threadId"], "agent-1");
    assert_eq!(asked["params"]["expectedTurnId"], "x1");
    let before = chat.conversation.items(Some(&task)).len();
    let main = chat.conversation.items(None).len();
    chat.answer(&asked, json!({ "turnId": "x1" }));
    chat.until(|chat| chat.items(Some(&task)).len() == before + 1 && chat.told(&task).count() == 0);
    assert_eq!(chat.conversation.items(None).len(), main);

    let stop = chat.conversation.stop_task(&task).unwrap();
    chat.act(stop);
    let asked = chat.expect("turn/interrupt");
    assert_eq!(
        asked["params"],
        json!({ "threadId": "agent-1", "turnId": "x1" })
    );
    child(
        &mut chat,
        "item/completed",
        json!({ "item": command("c1", "completed", json!({})) }),
    );
    chat.item("completed", activity("completed"));
    child(&mut chat, "turn/completed", turn("x1", "completed"));
    chat.sync();
    let known = chat.conversation.task(&task).unwrap();
    assert_eq!(known.state, TaskState::Done);
    assert_eq!(known.result.as_ref().unwrap().as_str(), "Found it");
    assert_eq!(facts(&chat, "agent-1"), told("helper", "Small", "medium"));
    assert_eq!(*chat.conversation.activity(), Activity::Working);

    child(&mut chat, "turn/started", turn("x2", "inProgress"));
    child(
        &mut chat,
        "item/completed",
        json!({ "item": message("m2", "More") }),
    );
    let again = TaskId::from("agent-1/x2");
    chat.until(|chat| chat.items(Some(&again)).len() == 1);
    assert_eq!(chat.conversation.tasks().len(), 2);
    assert_eq!(
        chat.conversation.task(&again).unwrap().state,
        TaskState::Running
    );
    // Its settings change. One that is not set says nothing.
    child(
        &mut chat,
        "thread/settings/updated",
        json!({ "threadSettings": { "model": "big-1", "effort": null } }),
    );
    chat.sync();
    assert_eq!(facts(&chat, "agent-1/x2"), told("helper", "Big", "medium"));
    let rerouted = json!({ "fromModel": "big-1", "toModel": "other-1", "reason": "x" });
    child(&mut chat, "model/rerouted", rerouted);
    chat.sync();
    assert_eq!(
        facts(&chat, "agent-1/x2"),
        told("helper", "other-1", "medium")
    );
    let main = chat.conversation.option(OptionKind::Model).unwrap();
    assert_eq!(main.current, Some("big-1".into()));
}

/// The name, model and effort of a subagent, which works in the background.
fn facts(chat: &Chat, id: &str) -> [Option<String>; 3] {
    let task = chat.conversation.task(&id.into()).expect("a known task");
    assert!(task.background);
    [&task.name, &task.model, &task.effort]
        .map(|text| text.as_ref().map(|text| text.as_str().to_owned()))
}

fn told(name: &str, model: &str, effort: &str) -> [Option<String>; 3] {
    [name, model, effort].map(|text| (!text.is_empty()).then(|| text.to_owned()))
}

#[test]
fn a_subagent_without_a_path_gets_its_name_from_its_conversation() {
    let mut chat = Chat::new();
    chat.ask("Delegate");
    let spawn = |state: &str, threads: Value| {
        json!({ "type": "collabAgentToolCall", "id": "s1", "tool": "spawnAgent", "status": state,
                "senderThreadId": THREAD, "receiverThreadIds": threads, "prompt": "Look around",
                "model": "small-1", "reasoningEffort": null, "agentsStates": {} })
    };
    chat.item("started", spawn("inProgress", json!([])));
    chat.item("completed", spawn("completed", json!(["agent-1"])));
    let asked = chat.expect("thread/read");
    chat.sync();
    assert_eq!(facts(&chat, "agent-1"), told("", "Small", ""));
    // It is loaded here, so there is nothing to join.
    chat.answer(
        &asked,
        json!({ "thread": { "id": "agent-1", "status": { "type": "active", "activeFlags": [] },
            "agentNickname": "Euclid", "agentRole": "explorer",
            "model": "big-1", "reasoningEffort": "high" } }),
    );
    chat.until(|chat| chat.tasks()[0].name.is_some());
    assert_eq!(facts(&chat, "agent-1"), told("Euclid", "Big", "high"));
    // Waiting for it is another call, and says nothing about it.
    chat.item(
        "completed",
        json!({ "type": "collabAgentToolCall", "id": "s2", "tool": "wait", "status": "completed",
                "senderThreadId": THREAD, "receiverThreadIds": ["agent-1"], "prompt": null,
                "model": null, "reasoningEffort": null,
                "agentsStates": { "agent-1": { "status": "completed", "message": "Found it" } } }),
    );
    chat.sync();
    assert_eq!(chat.conversation.tasks()[0].state, TaskState::Done);
    assert_eq!(facts(&chat, "agent-1"), told("Euclid", "Big", "high"));
}

#[test]
fn a_command_goes_on_in_the_background_until_it_is_stopped() {
    let mut chat = Chat::new();
    chat.ask("Serve");
    chat.item("started", command("c1", "inProgress", json!({})));
    chat.item(
        "started",
        command("c2", "inProgress", json!({ "processId": "78" })),
    );
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    let listed = |ids: &[&str]| {
        let data: Vec<_> = ids
            .iter()
            .map(|id| json!({ "itemId": id, "processId": "77", "command": "make test", "cwd": "/work" }))
            .collect();
        json!({ "data": data })
    };
    let asked = chat.expect("thread/backgroundTerminals/list");
    chat.answer(&asked, listed(&["c1", "c2"]));
    let task = TaskId::from("c1");
    let known = chat.conversation.task(&task).unwrap();
    assert_eq!(known.kind, TaskKind::Command("make test".into()));
    assert!(known.can_stop);
    assert_eq!(chat.shown("c1").state, ItemState::Running);
    chat.say(
        "item/commandExecution/outputDelta",
        json!({ "itemId": "c1", "delta": "listening\n" }),
    );
    chat.sync();
    assert_eq!(
        chat.conversation.task(&task).unwrap().output.head(),
        "listening\n"
    );

    let stop = chat.conversation.stop_task(&task).unwrap();
    chat.act(stop);
    let asked = chat.expect("thread/backgroundTerminals/terminate");
    assert_eq!(
        asked["params"],
        json!({ "threadId": THREAD, "processId": "77" })
    );
    chat.answer(&asked, json!({ "terminated": true }));
    let asked = chat.expect("thread/backgroundTerminals/list");
    chat.answer(&asked, listed(&["c2"]));
    chat.until(|chat| chat.task(&task).unwrap().state == TaskState::Stopped);

    chat.item(
        "completed",
        command(
            "c2",
            "completed",
            json!({ "exitCode": 0, "aggregatedOutput": "all\n" }),
        ),
    );
    chat.sync();
    let other = chat.conversation.task(&"c2".into()).unwrap();
    assert_eq!(
        (other.state, other.output.head()),
        (TaskState::Done, "all\n")
    );
    assert_eq!(chat.shown("c2").state, ItemState::Done);

    // After a stop only what Codex confirms goes on.
    chat.ask("Again");
    chat.item("started", command("c3", "inProgress", json!({})));
    chat.item("started", command("c4", "inProgress", json!({})));
    chat.finish("interrupted");
    chat.idle(Outcome::Stopped);
    let asked = chat.expect("thread/backgroundTerminals/list");
    chat.answer(&asked, listed(&["c4"]));
    chat.until(|chat| chat.task(&"c4".into()).is_some());
    chat.sync();
    assert!(chat.conversation.task(&"c3".into()).is_none());
    assert_eq!(chat.shown("c3").state, ItemState::Interrupted);
    assert_eq!(chat.shown("c4").state, ItemState::Running);

    // One that waited for permission began without a process.
    chat.ask("And again");
    chat.item(
        "started",
        command("c5", "inProgress", json!({ "processId": null })),
    );
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    let asked = chat.expect("thread/backgroundTerminals/list");
    chat.answer(&asked, listed(&["c4", "c5"]));
    chat.until(|chat| chat.task(&"c5".into()).is_some());
    let stop = chat.conversation.stop_task(&"c5".into()).unwrap();
    chat.act(stop);
    let asked = chat.expect("thread/backgroundTerminals/terminate");
    assert_eq!(asked["params"]["processId"], "77");
}

#[test]
fn a_message_during_an_answer_joins_it_or_begins_another() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.send(text_prompt("Also this"));
    let sent = chat.expect("turn/steer");
    chat.answer(&sent, json!({ "turnId": "turn-1" }));
    chat.until(|chat| chat.queue().is_empty());

    // The answer ends while the message is on its way.
    chat.send(text_prompt("And that"));
    let sent = chat.expect("turn/steer");
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    chat.refuse(&sent, "no active turn to steer");
    let again = chat.begin();
    assert_eq!(
        again["params"]["clientUserMessageId"],
        sent["params"]["clientUserMessageId"]
    );
    chat.until(|chat| chat.queue().is_empty());

    // Refused, it returns to the user.
    chat.send(text_prompt("Too late"));
    let sent = chat.expect("turn/steer");
    chat.refuse(&sent, "cannot steer a review turn");
    chat.until(|chat| matches!(chat.queue()[0].state(), QueuedState::Refused(_)));
    let texts: Vec<_> = chat
        .conversation
        .items(None)
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::User(user) => Some(user.text.as_str().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["Work", "Also this", "And that"]);
}

#[test]
fn stopping_and_errors_end_the_answer_once() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.item("started", message("a1", "Part"));
    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    let asked = chat.expect("turn/interrupt");
    assert_eq!(
        asked["params"],
        json!({ "threadId": THREAD, "turnId": "turn-1" })
    );
    chat.answer(&asked, json!({}));
    chat.finish("interrupted");
    chat.idle(Outcome::Stopped);
    assert_eq!(chat.shown("a1").state, ItemState::Interrupted);

    // Before Codex has named the answer.
    chat.send(text_prompt("Again"));
    let sent = chat.expect("turn/start");
    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    chat.begin_turn(&sent);
    assert_eq!(chat.expect("turn/interrupt")["params"]["turnId"], "turn-2");
    chat.finish("interrupted");
    chat.idle(Outcome::Stopped);

    chat.ask("Once more");
    chat.say(
        "error",
        json!({ "turnId": "turn-3", "willRetry": true, "error": { "message": "Reconnecting" } }),
    );
    chat.say(
        "error",
        json!({ "turnId": "turn-3", "willRetry": false,
                "error": { "message": "Too much", "codexErrorInfo": "usageLimitExceeded" } }),
    );
    let turn = json!({ "id": "turn-3", "items": [], "status": "failed",
                       "error": { "message": "Too much" } });
    chat.say("turn/completed", json!({ "turn": turn }));
    chat.idle(Outcome::Failed);
    assert_eq!(text(&chat, "retry-turn-3"), "Reconnecting");
    assert_eq!(text(&chat, "error-turn-3"), "Too much");
    let ends = chat
        .seen
        .iter()
        .filter(|event| matches!(event, Event::Activity(Activity::Idle(_))))
        .count();
    assert_eq!(ends, 4);
}

#[test]
fn model_effort_and_permissions_are_shown_and_changed() {
    let mut chat = Chat::new();
    chat.until(|chat| {
        chat.option(OptionKind::Model)
            .is_some_and(|model| model.values.len() == 2)
    });
    let current = |chat: &Chat, kind| {
        let option = chat.conversation.option(kind).unwrap();
        option.current.as_ref().unwrap().as_str().to_owned()
    };
    assert_eq!(current(&chat, OptionKind::Model), "big-1");
    assert_eq!(current(&chat, OptionKind::Effort), "low");
    assert_eq!(current(&chat, OptionKind::Mode), "default");
    assert_eq!(
        current(&chat, OptionKind::Permission),
        "on-request/workspace-write"
    );
    let marked: Vec<_> = chat
        .conversation
        .option(OptionKind::Permission)
        .unwrap()
        .values
        .iter()
        .map(|value| value.skips_approvals)
        .collect();
    assert_eq!(marked, [false, false, true, true]);

    // A model without the effort in use gets its own.
    let set = |chat: &mut Chat, kind, value: &str| {
        let action = chat.conversation.set_option(kind, &value.into()).unwrap();
        chat.act(action);
        chat.expect("thread/settings/update")
    };
    let asked = set(&mut chat, OptionKind::Model, "small-1");
    assert_eq!(
        asked["params"],
        json!({ "threadId": THREAD, "model": "small-1", "effort": "medium" })
    );
    chat.answer(&asked, json!({}));
    chat.until(|chat| {
        let effort = chat.option(OptionKind::Effort).unwrap();
        effort.current == Some("medium".into()) && effort.values.len() == 1
    });

    let asked = set(
        &mut chat,
        OptionKind::Permission,
        "never/danger-full-access",
    );
    assert_eq!(
        asked["params"],
        json!({ "threadId": THREAD, "approvalPolicy": "never", "approvalsReviewer": "user",
                "sandboxPolicy": { "type": "dangerFullAccess" } })
    );
    chat.refuse(&asked, "forbidden by policy");
    chat.until(|chat| {
        chat.option(OptionKind::Permission)
            .unwrap()
            .refused()
            .is_some()
    });
    assert_eq!(
        current(&chat, OptionKind::Permission),
        "on-request/workspace-write"
    );

    // Changed in another window, to something the list does not have.
    let folder = chat.home.path().join("other");
    chat.say(
        "thread/settings/updated",
        json!({ "threadSettings": {
            "model": "small-1", "effort": "medium", "approvalPolicy": "untrusted",
            "approvalsReviewer": "user", "sandboxPolicy": { "type": "readOnly" }, "cwd": folder,
            "collaborationMode": { "mode": "plan",
                "settings": { "model": "small-1", "reasoning_effort": "medium" } },
        }}),
    );
    chat.expect("skills/list");
    chat.until(|chat| chat.directory().is_some_and(|known| **known == *folder));
    assert_eq!(
        current(&chat, OptionKind::Permission),
        "untrusted/read-only"
    );
    assert_eq!(current(&chat, OptionKind::Mode), "plan");

    // The folders that the user configured return with the sandbox.
    let asked = set(
        &mut chat,
        OptionKind::Permission,
        "on-request/workspace-write",
    );
    assert_eq!(
        asked["params"]["sandboxPolicy"],
        settings()["sandbox"].clone()
    );
}

#[test]
fn what_was_in_use_before_a_switch_is_set_before_anything_is_sent() {
    let (mut chat, page) = Chat::resuming(|open| {
        open.options = vec![
            (OptionKind::Model, "small-1".into()),
            (OptionKind::Effort, "medium".into()),
            (OptionKind::Mode, "plan".into()),
            (OptionKind::Permission, "untrusted/read-only".into()),
        ];
    });
    chat.answer(&page, json!({ "data": [] }));
    let asked = chat.expect("thread/settings/update");
    let params = &asked["params"];
    assert_eq!(params["model"], "small-1");
    assert_eq!(params["approvalPolicy"], "untrusted");
    assert_eq!(params["sandboxPolicy"], json!({ "type": "readOnly" }));
    assert_eq!(
        params["collaborationMode"],
        json!({ "mode": "plan", "settings": {
            "model": "small-1", "reasoning_effort": "medium", "developer_instructions": null } })
    );
    chat.until(|chat| *chat.activity() == Activity::Loading);
    chat.answer(&asked, json!({}));
    chat.idle(Outcome::None);
    let permission = chat.conversation.option(OptionKind::Permission).unwrap();
    assert_eq!(permission.current, Some("untrusted/read-only".into()));

    // Refused, the stricter mode is not claimed.
    let (mut chat, page) = Chat::resuming(|open| {
        open.options = vec![(OptionKind::Permission, "untrusted/read-only".into())];
    });
    chat.answer(&page, json!({ "data": [] }));
    let asked = chat.expect("thread/settings/update");
    chat.refuse(&asked, "no");
    chat.idle(Outcome::None);
    let permission = chat.conversation.option(OptionKind::Permission).unwrap();
    assert_eq!(
        permission.current,
        Some("on-request/workspace-write".into())
    );
    assert!(permission.refused().is_some());
}

#[test]
fn skill_names_and_descriptions_are_trimmed() {
    let mut chat = Chat::new();
    chat.peer
        .say(&json!({ "method": "skills/changed", "params": {} }));
    let asked = chat.expect("skills/list");
    let long = "word ".repeat(100);
    chat.answer(
        &asked,
        json!({ "data": [{ "cwd": "/work", "errors": [], "skills": [
            {
                "name": "  tidy  ", "path": "/skills/tidy/SKILL.md",
                "description": "  Tidy\n up  ", "enabled": true,
            },
            {
                "name": "two words", "path": "/skills/bad/SKILL.md",
                "description": "No", "enabled": true,
            },
            {
                "name": "tidy", "path": "/skills/other/SKILL.md",
                "description": "Second", "enabled": true,
            },
            {
                "name": "long", "path": "/skills/long/SKILL.md",
                "description": long, "enabled": true,
            },
        ] }] }),
    );
    chat.until(|conversation| {
        conversation
            .commands()
            .iter()
            .any(|command| command.name.as_str() == "long")
    });
    let commands = chat.conversation.commands();
    let names: Vec<_> = commands
        .iter()
        .map(|command| (command.name.as_str(), command.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("compact", CommandKind::Command),
            ("review", CommandKind::Command),
            ("tidy", CommandKind::Skill),
            ("long", CommandKind::Skill),
        ]
    );
    let find = |name: &str| {
        commands
            .iter()
            .find(|command| command.name.as_str() == name)
            .unwrap()
    };
    assert_eq!(find("tidy").description.as_str(), "Tidy up");
    let long = find("long").description.as_str();
    assert!(long.chars().count() <= 300 && long.chars().count() > 250);
    assert!(!long.contains('\n'));
}

#[test]
fn commands_skills_references_and_images_reach_codex() {
    let mut chat = Chat::new();
    chat.until(|chat| chat.commands().len() == 3);
    let names: Vec<_> = chat
        .conversation
        .commands()
        .iter()
        .map(|command| (command.name.as_str().to_owned(), command.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("compact".to_owned(), CommandKind::Command),
            ("review".to_owned(), CommandKind::Command),
            ("tidy".to_owned(), CommandKind::Skill),
        ]
    );
    let file = chat.home.path().join("my file");
    let bytes = [0x89, b'P', b'N', b'G', 1];
    std::fs::write(&file, bytes).unwrap();
    chat.send(Prompt {
        text: "look at @my and @b".into(),
        command: Some("tidy".into()),
        mentions: vec![
            Mention {
                path: file.clone().into(),
                folder: false,
                at: 8..11,
            },
            Mention {
                path: "/work/b".into(),
                folder: false,
                at: 16..18,
            },
        ],
        images: vec![Image {
            source: ImageSource::File(file.clone().into()),
            name: None,
        }],
    });
    let sent = chat.begin();
    let named = file.to_string_lossy();
    assert_eq!(
        sent["params"]["input"],
        json!([
            { "type": "image", "url": "data:image/png;base64,iVBORwE=" },
            { "type": "text", "text": format!("$tidy look at \"{named}\" and /work/b") },
            { "type": "skill", "name": "tidy", "path": "/skills/tidy/SKILL.md" },
        ])
    );
    // The same message as another window shows it.
    chat.item(
        "completed",
        with(
            json!({ "type": "userMessage", "id": "u7" }),
            json!({ "content": sent["params"]["input"] }),
        ),
    );
    chat.sync();
    match &chat.shown("u7").kind {
        ItemKind::User(user) => {
            assert_eq!(user.command, Some("tidy".into()));
            assert!(user.text.starts_with("look at"));
            assert!(matches!(&user.images[0].source,
                ImageSource::Data { bytes: kept, .. } if kept[..] == bytes));
        }
        _ => panic!("no message"),
    }
    chat.finish("completed");
    chat.idle(Outcome::Completed);

    chat.send(Prompt {
        command: Some("compact".into()),
        ..Prompt::default()
    });
    let asked = chat.expect("thread/compact/start");
    assert_eq!(asked["params"], json!({ "threadId": THREAD }));
    chat.answer(&asked, json!({}));
    chat.until(|chat| *chat.activity() == Activity::Working);
    chat.finish("completed");
    chat.idle(Outcome::Completed);

    chat.send(Prompt {
        command: Some("review".into()),
        ..Prompt::default()
    });
    let asked = chat.expect("review/start");
    assert_eq!(
        asked["params"]["target"],
        json!({ "type": "uncommittedChanges" })
    );

    // What a slash begins is text, and an unknown command is refused.
    let mut chat = Chat::new();
    let sent = chat.ask("/compact");
    assert_eq!(sent["params"]["input"][0]["text"], "/compact");
    chat.send(Prompt {
        command: Some("off".into()),
        ..Prompt::default()
    });
    chat.until(|chat| matches!(chat.queue()[0].state(), QueuedState::Refused(_)));
}

#[test]
fn closing_ends_the_program_and_what_it_started() {
    let mut chat = Chat::new();
    chat.ask("Serve");
    chat.peer.order("child");
    let child = chat.hear().as_u64().unwrap();
    let connection = chat.connection.take().unwrap();
    // It is heard meanwhile: Windows drops what was not read when a program is
    // ended.
    let limit = std::time::Duration::from_secs(3);
    let closing = std::thread::spawn(move || connection.close(limit));
    let asked = chat.expect("turn/interrupt");
    assert_eq!(asked["params"]["turnId"], "turn-1");
    closing.join().unwrap();
    #[cfg(unix)]
    {
        let alive = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &child.to_string()])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&alive.stdout).trim().to_owned();
        assert!(state.is_empty() || state.starts_with('Z'), "{state}");
    }
    let _ = child;
}

#[test]
fn a_warning_shows_unless_it_is_about_the_hooks_of_made() {
    let mut chat = Chat::new();
    let ours = "clamping SessionEnd hook timeout to 3s in /h/plugins/made-codex/hooks.json";
    let other = "clamping SessionEnd hook timeout to 3s in /h/plugins/other/hooks.json";
    chat.say("warning", json!({ "message": ours }));
    chat.say("warning", json!({ "message": other }));
    chat.ask("hello");
    let shown: Vec<_> = chat
        .conversation
        .items(None)
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Notice(notice) => Some(notice.text.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, [other]);
}

#[test]
fn no_content_reaches_debug_or_errors() {
    const MARK: &str = "MARKER-7f3a";
    let mut chat = Chat::new();
    chat.ask(MARK);
    chat.say("warning", json!({ "message": MARK }));
    chat.item("started", message("a1", MARK));
    chat.item(
        "started",
        command(
            MARK,
            "inProgress",
            json!({ "command": MARK, "aggregatedOutput": MARK, "cwd": MARK }),
        ),
    );
    chat.request(
        json!(MARK),
        "item/commandExecution/requestApproval",
        json!({ "itemId": MARK, "command": MARK, "reason": MARK, "cwd": MARK }),
    );
    chat.item(
        "completed",
        json!({ "type": "agentMessage", "id": "q", "text": MARK, "delivery": "async",
                "questions": [{ "title": MARK, "options": [MARK] }] }),
    );
    chat.item(
        "completed",
        json!({ "type": "subAgentActivity", "id": "s", "kind": "started",
                "agentThreadId": MARK, "agentPath": MARK, "model": MARK, "reasoningEffort": MARK }),
    );
    chat.say(
        "error",
        json!({ "error": { "message": MARK }, "willRetry": true }),
    );
    chat.until(|chat| chat.requests().len() == 2);
    chat.sync();
    chat.send(text_prompt(MARK));
    let sent = chat.expect("turn/steer");
    chat.refuse(&sent, MARK);
    chat.until(|chat| matches!(chat.queue()[0].state(), QueuedState::Refused(_)));
    chat.peer.order(&format!("errors {MARK}"));
    chat.peer.order("exit 1");
    let error = chat.ended();
    let shown = format!("{:?} {:?} {error} {error:?}", chat.seen, chat.conversation);
    assert!(!shown.contains(MARK), "{shown}");
}

#[test]
fn an_answer_tells_what_wrote_it_and_a_tool_alone_no_speed() {
    let mut chat = Chat::new();
    let usage = json!({ "tokenUsage": { "last": { "outputTokens": 12, "totalTokens": 20 },
        "total": { "totalTokens": 20 } } });
    chat.say("turn/started", json!({ "turn": { "id": "turn-1" } }));
    let command = |status: &str| {
        json!({ "item": { "type": "commandExecution", "id": "c", "command": "ls",
        "commandActions": [], "cwd": "/", "status": status } })
    };
    chat.say("item/started", command("inProgress"));
    chat.say("item/completed", command("completed"));
    chat.say("thread/tokenUsage/updated", usage.clone());
    let text = json!({ "item": { "type": "agentMessage", "id": "a", "text": "Done" } });
    chat.say("item/started", text.clone());
    chat.say("item/completed", text);
    chat.say("thread/tokenUsage/updated", usage);
    chat.until(|chat| {
        chat.items(None)
            .iter()
            .filter(|item| item.made.is_some())
            .count()
            == 2
    });
    let made: Vec<_> = chat
        .conversation
        .items(None)
        .iter()
        .filter_map(|item| item.made.clone())
        .collect();
    assert!(made.iter().all(|made| made.model.is_some()));
    assert_eq!(made[0].written, None);
    assert_eq!(made[1].written.unwrap().0, 12);
}

#[test]
fn provider_usage_reads_without_inference_and_clears_on_account_change() {
    let mut chat = Chat::new();
    let requested = chat.expect("account/rateLimits/read");
    assert_eq!(
        requested["params"],
        json!({"threadId":THREAD,"excludeResetCreditDetails":true})
    );
    chat.answer(
        &requested,
        json!({
            "accountId": "private-account-marker",
            "rateLimits": {
                "limitId": "codex", "planType": "plus",
                "primary": {"usedPercent": 25, "windowDurationMins": 300},
                "secondary": {"usedPercent": 75, "windowDurationMins": 10080},
                "private": "private-provider-payload"
            }
        }),
    );
    chat.until(|conversation| conversation.provider_usage().is_some());
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.plan.as_deref(), Some("ChatGPT Plus"));
    assert_eq!(usage.windows[0].remaining_percent, Some(75.0));
    let serialized = serde_json::to_string(&Event::ProviderUsage(Some(usage.clone()))).unwrap();
    assert!(!serialized.contains("private-"));

    chat.peer.say(&json!({
        "method": "account/rateLimits/updated",
        "params": {"rateLimits": {
            "limitId": "codex", "primary": {"usedPercent": 45, "windowDurationMins": 300}
        }}
    }));
    chat.until(|conversation| {
        conversation
            .provider_usage()
            .is_some_and(|usage| usage.windows[0].remaining_percent == Some(55.0))
    });

    chat.peer.say(&json!({
        "method": "account/updated",
        "params": {"authMode": "apikey", "planType": null}
    }));
    let requested = chat.expect("config/read");
    chat.answer(&requested, json!({"config": {}, "origins": {}}));
    chat.until(|conversation| {
        conversation.provider_usage().is_some_and(|usage| {
            usage.billing == Some(UsageBilling::Api) && usage.windows.is_empty()
        })
    });
}

#[test]
fn an_api_key_for_another_address_is_not_shown_as_paid_use() {
    let mut chat = Chat::new();
    chat.peer.say(&json!({
        "method": "account/updated",
        "params": {"authMode": "apikey", "planType": null}
    }));
    let requested = chat.expect("config/read");
    chat.answer(
        &requested,
        json!({"config": {"openai_base_url": "https://proxy.invalid/v1"}, "origins": {}}),
    );
    chat.sync();
    assert!(chat.conversation.provider_usage().is_none());
}

#[test]
fn a_sign_in_of_another_name_is_looked_up_and_keeps_its_quota() {
    let mut chat = Chat::new();
    for mode in ["personalAccessToken", "agentIdentity", "headers"] {
        chat.peer.say(&json!({
            "method": "account/updated", "params": {"authMode": mode, "planType": null}
        }));
        let asked = chat.expect("account/read");
        chat.answer(
            &asked,
            json!({"account": {"type": "chatgpt", "planType": "plus"}, "requiresOpenaiAuth": true}),
        );
        let limits = chat.expect("account/rateLimits/read");
        chat.answer(
            &limits,
            json!({"rateLimits": {"primary": {"usedPercent": 25, "windowDurationMins": 300}}}),
        );
        chat.until(|conversation| conversation.provider_usage().is_some());
        let usage = chat.conversation.provider_usage().unwrap();
        assert_eq!(usage.plan.as_deref(), Some("ChatGPT Plus"), "{mode}");
        chat.peer.say(&json!({
            "method": "account/updated", "params": {"authMode": null, "planType": null}
        }));
        chat.until(|conversation| conversation.provider_usage().is_none());
    }
}

#[test]
fn a_late_usage_read_cannot_publish_after_model_change() {
    let mut chat = Chat::new();
    let requested = chat.expect("account/rateLimits/read");
    chat.say(
        "thread/settings/updated",
        json!({ "threadSettings": {"model": "small-1"} }),
    );
    chat.answer(
        &requested,
        json!({"rateLimitsByLimitId":{"extra":{
            "normalModelSlug":"small-1",
            "primary":{"usedPercent":99,"windowDurationMins":300}
        }}}),
    );
    chat.say(
        "thread/name/updated",
        json!({"threadName":"After model change"}),
    );
    chat.until(|conversation| {
        conversation
            .title()
            .is_some_and(|title| title.as_str() == "After model change")
    });
    assert!(chat.conversation.provider_usage().is_none());
}

#[test]
fn failed_initial_usage_read_leaves_notifications_enabled() {
    let mut chat = Chat::new();
    let requested = chat.expect("account/rateLimits/read");
    chat.refuse(&requested, "Temporarily unavailable");
    chat.peer.say(&json!({
        "method":"account/rateLimits/updated",
        "params":{"rateLimits":{"primary":{"usedPercent":50,"windowDurationMins":300}}}
    }));
    chat.until(|conversation| {
        conversation
            .provider_usage()
            .is_some_and(|usage| !usage.stale && usage.windows[0].remaining_percent == Some(50.0))
    });
}

#[test]
fn a_gateway_quota_uses_only_the_loaded_threads_spend_limit() {
    let mut chat = Chat::start(|_| {});
    chat.greet();
    let opened = chat.expect("thread/start");
    let mut settings = settings();
    settings["modelProvider"] = "gateway".into();
    settings["thread"] = json!({ "id": THREAD, "status": {"type":"idle"} });
    chat.answer(&opened, settings);
    chat.lists();
    chat.idle(Outcome::None);

    let limits = chat.expect("account/rateLimits/read");
    assert_eq!(limits["params"]["threadId"], THREAD);
    chat.answer(
        &limits,
        json!({"rateLimitsByLimitId":{
            "codex":{"primary":{"usedPercent":99}},
            "gateway":{
                "limitName":"Team Gateway",
                "individualLimit":{
                    "unit":"usd",
                    "limit":"25",
                    "used":"10",
                    "remainingPercent":60,
                    "resetsAt":1900000000
                }
            }
        }}),
    );
    chat.until(|conversation| conversation.provider_usage().is_some());
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.provider, "Team Gateway");
    assert_eq!(usage.windows.len(), 1);
    assert_eq!(usage.windows[0].remaining_percent, Some(60.0));
    assert_eq!(usage.windows[0].label, "Spend limit");
    assert!(usage.plan.is_none());
}
