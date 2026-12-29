//! Taking back messages, branching, and the context in use.

use std::time::Duration;

use super::*;

const SAID: [&str; 3] = ["One", "Two", "Three"];

fn turn(number: usize, more: Value) -> Value {
    let user = json!({ "type": "userMessage", "id": format!("u{number}"), "clientId": null,
        "content": [{ "type": "text", "text": SAID[number - 1] },
                    { "type": "image", "url": "data:image/png;base64,AQID" }] });
    let joined = json!({ "type": "userMessage", "id": format!("j{number}"), "clientId": null,
        "content": [{ "type": "text", "text": "Also" }] });
    let answer = message(&format!("a{number}"), "Done");
    with(
        json!({ "id": format!("t{number}"), "status": "completed", "startedAt": 1_700_000_000,
            "items": [user, joined, answer] }),
        more,
    )
}

/// The first `count` answers, newest first.
fn turns(count: usize) -> Value {
    let turns: Vec<_> = (1..=count)
        .rev()
        .map(|number| turn(number, json!({})))
        .collect();
    json!({ "data": turns, "nextCursor": null })
}

fn settled(mut chat: Chat, page: &Value) -> Chat {
    chat.answer(page, turns(3));
    chat.expect("thread/backgroundTerminals/list");
    chat.idle(Outcome::None);
    chat
}

fn open() -> Chat {
    let (chat, page) = Chat::resuming(|_| {});
    settled(chat, &page)
}

impl Chat {
    fn points(&mut self) -> Vec<Point> {
        let action = self.conversation.list_points().expect("may be listed");
        self.act(action);
        let asked = self.expect("thread/turns/list");
        assert_eq!(asked["params"]["itemsView"], "full");
        self.answer(&asked, turns(3));
        self.until(|chat| *chat.points() != Asked::Waiting);
        match self.conversation.points() {
            Asked::Here(points) => points.points.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// Takes back the second message, after the answers were looked up again.
    fn take_back(&mut self, now: Value) {
        let points = self.points();
        let action = self
            .conversation
            .take_back(&points[1].id, Scope::Conversation);
        self.act(action.unwrap());
        let asked = self.expect("thread/turns/list");
        self.answer(&asked, now);
    }

    fn rewound(&mut self) -> Rewound {
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_rewound().expect("what became of it")
    }

    fn branched(&mut self) -> Result<Branch, ChatError> {
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_branched().expect("an answer")
    }

    fn users(&self) -> Vec<String> {
        let items = self.conversation.items(None).iter();
        items
            .filter_map(|item| match &item.kind {
                ItemKind::User(message) => Some(message.text.as_str().to_owned()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn the_offer_has_the_names_and_rules_of_codex() {
    let mut chat = open();
    let own = chat.conversation.capabilities().own.clone();
    assert_eq!(own.escape_twice, Some(EscapeTwice { within: None }));
    let back = own.take_back.unwrap();
    assert!(back.chosen && back.files == FileRule::Stay && back.ends_commands && !back.restorable);
    // Taking back has no command.
    let names: Vec<_> = own.commands.iter().map(|own| own.name).collect();
    assert_eq!(names, ["fork", "mcp"]);
    for (text, typed) in [
        (
            "/fork",
            Typed::Own {
                function: Function::Branch,
                name: None,
            },
        ),
        (
            "/fork Try",
            Typed::Own {
                function: Function::Branch,
                name: Some("Try".into()),
            },
        ),
        ("/side look", Typed::OnlyThere),
        ("/btw", Typed::OnlyThere),
        ("/undo", Typed::Message),
    ] {
        assert_eq!(chat.conversation.typed(text), typed, "{text}");
        if typed != Typed::Message {
            chat.send(text_prompt(text));
            let queued = &chat.conversation.queue()[0];
            assert!(matches!(queued.state(), QueuedState::Refused(error)
                if *error.reason() == Reason::NotAMessage));
            let id = queued.id();
            chat.conversation.remove_queued(id);
        }
    }
    chat.ask("Real");

    // It takes nothing back in a conversation of an older version.
    let mut chat = Chat::start(|open| open.conversation = Some(THREAD.into()));
    chat.greet();
    let asked = chat.expect("thread/resume");
    chat.begin_thread(&asked, json!({ "historyMode": "legacy" }));
    chat.until(|chat| chat.id().is_some());
    let own = &chat.conversation.capabilities().own;
    assert_eq!((own.take_back, own.escape_twice), (None, None));
    assert!(own.branch.is_some());
}

#[test]
fn listing_and_a_preview_change_nothing() {
    let mut chat = open();
    let points = chat.points();
    let told: Vec<_> = points
        .iter()
        .map(|point| (point.id.as_str(), point.text.as_str()))
        .collect();
    // What was added during an answer is not among them.
    assert_eq!(told, [("t1", "One"), ("t2", "Two"), ("t3", "Three")]);
    assert_eq!(points[0].item, Some("u1".into()));
    assert!(points.iter().all(|point| point.sent.is_some()
        && point.scopes == [Scope::Conversation]
        && !point.can_branch));
    let action = chat.conversation.preview(&points[0].id).unwrap();
    chat.act(action);
    chat.until(|chat| *chat.preview_of(&points[0].id) != Asked::Waiting);
    assert_eq!(
        *chat.conversation.preview_of(&points[0].id),
        Asked::Here(Preview {
            files: Some(Vec::new()),
            ..Preview::default()
        })
    );
    // Nothing else reached Codex.
    chat.ask("Next");

    let mut chat = open();
    let action = chat.conversation.list_points().unwrap();
    chat.act(action);
    let asked = chat.expect("thread/turns/list");
    chat.refuse(&asked, "not available");
    chat.until(|chat| matches!(chat.points(), Asked::Refused(_)));
}

#[test]
fn messages_go_back_with_their_tasks_and_requests() {
    let mut chat = open();
    chat.ask("Work");
    chat.item("started", command("c1", "inProgress", json!({})));
    chat.finish("completed");
    chat.idle(Outcome::Completed);
    let asked = chat.expect("thread/backgroundTerminals/list");
    let terminal =
        json!({ "processId": "77", "itemId": "c1", "command": "make test", "cwd": "/work" });
    chat.answer(&asked, json!({ "data": [terminal] }));
    chat.until(|chat| !chat.tasks().is_empty());

    let mut now = turns(3);
    chat.take_back(now.clone());
    let asked = chat.expect("thread/revert");
    assert_eq!(
        asked["params"],
        json!({ "threadId": THREAD, "beforeTurnId": "t2" })
    );
    let notice = || json!({ "threadId": THREAD });
    // Its own notice about this is not another change.
    chat.say("thread/reverted", notice());
    chat.answer(&asked, json!({ "thread": { "id": THREAD, "turns": [] } }));
    let page = chat.expect("thread/turns/list");
    now["data"] = json!([turn(1, json!({}))]);
    chat.answer(&page, now);
    let rewound = chat.rewound();
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::NotAsked)
    );
    let message = rewound.message.unwrap();
    assert_eq!((message.text.as_str(), message.images.len()), ("Two", 1));
    assert_eq!(chat.users(), ["One", "Also"]);
    assert!(chat.conversation.tasks().is_empty());
    chat.expect("thread/backgroundTerminals/list");
    chat.ask("Another");

    // Taken back in another window.
    let mut chat = open();
    chat.say("thread/reverted", notice());
    let page = chat.expect("thread/turns/list");
    chat.answer(&page, turns(1));
    chat.until(|chat| chat.items(None).len() == 3);
    assert_eq!(chat.conversation.take_rewound(), None);
}

#[test]
fn a_refusal_and_a_conversation_that_went_on_change_nothing() {
    let mut chat = open();
    chat.take_back(turns(3));
    let asked = chat.expect("thread/revert");
    chat.refuse(&asked, "thread is busy");
    let rewound = chat.rewound();
    assert_eq!(rewound.conversation, Part::Unchanged);
    assert_eq!(
        rewound.error.unwrap().detail(),
        Some(&"thread is busy".into())
    );
    assert_eq!((rewound.message, chat.users().len()), (None, 6));
    chat.ask("Next");

    let mut longer = turns(3);
    let newest = with(turn(3, json!({})), json!({ "id": "t4" }));
    longer["data"].as_array_mut().unwrap().insert(0, newest);
    // Another window went on, or the message is there no more.
    let mut gone = turns(3);
    gone["data"].as_array_mut().unwrap().remove(1);
    for now in [longer, turns(1), gone] {
        let mut chat = open();
        chat.take_back(now);
        assert_eq!(chat.rewound().conversation, Part::Unchanged);
        chat.ask("Next");
    }

    // A message that was never in the list.
    let mut chat = open();
    chat.points();
    assert_eq!(
        chat.conversation
            .take_back(&"t9".into(), Scope::Conversation),
        None
    );
    assert_eq!(chat.conversation.take_back(&"t2".into(), Scope::Both), None);
}

#[test]
fn after_an_error_codex_says_what_it_has() {
    let fail = |chat: &mut Chat| {
        chat.take_back(turns(3));
        let asked = chat.expect("thread/revert");
        chat.peer.say(&json!({ "id": asked["id"],
            "error": { "code": -32603, "message": "failed to revert" } }));
        chat.expect("thread/turns/list")
    };
    for (left, part) in [(1, Part::Changed), (3, Part::Unchanged)] {
        let mut chat = open();
        let page = fail(&mut chat);
        chat.answer(&page, turns(left));
        let rewound = chat.rewound();
        assert_eq!(rewound.conversation, part);
        assert_eq!(rewound.error.is_some(), part == Part::Unchanged);
        assert_eq!(chat.users().len(), 2 * left);
    }
    let mut chat = open();
    let page = fail(&mut chat);
    chat.refuse(&page, "not available");
    assert_eq!(chat.rewound().conversation, Part::Unknown);
    // A notice stands for what cannot be shown.
    assert_eq!(chat.conversation.items(None).len(), 1);

    // It says that it did it, and has the last answer all the same.
    let mut chat = open();
    chat.take_back(turns(3));
    let asked = chat.expect("thread/revert");
    chat.answer(&asked, json!({ "thread": { "id": THREAD } }));
    let page = chat.expect("thread/turns/list");
    chat.answer(&page, turns(3));
    assert_eq!(chat.rewound().conversation, Part::Unknown);
}

#[test]
fn an_answer_over_the_limit_leaves_no_change_open() {
    let long = "x".repeat(made_chat::wire::MAX_MESSAGE);
    let mut chat = open();
    chat.take_back(turns(3));
    let asked = chat.expect("thread/revert");
    chat.answer(&asked, json!({ "thread": { "id": THREAD, "z": long } }));
    // What Codex has now says what it did.
    let page = chat.expect("thread/turns/list");
    chat.answer(&page, turns(1));
    assert_eq!(chat.rewound().conversation, Part::Changed);
    assert_eq!(chat.users().len(), 2);

    let mut chat = open();
    let action = chat.conversation.branch(None, None).unwrap();
    chat.act(action);
    let asked = chat.expect("thread/fork");
    chat.answer(&asked, json!({ "thread": { "id": "copy-1", "z": long } }));
    assert_eq!(*chat.branched().unwrap_err().reason(), Reason::Protocol);
    chat.ask("Next");
}

#[test]
fn a_loss_during_the_change_is_told_as_unknown() {
    let mut chat = open();
    chat.take_back(turns(3));
    chat.expect("thread/revert");
    chat.peer.order("exit 1");
    chat.ended();
    assert_eq!(
        chat.conversation.take_rewound().unwrap().conversation,
        Part::Unknown
    );
}

#[test]
fn nothing_happens_while_it_works() {
    let mut chat = open();
    chat.ask("Work");
    assert_eq!(chat.conversation.list_points(), None);
    assert_eq!(chat.conversation.branch(None, None), None);
    for action in [
        Action::TakeBack {
            point: Some("t2".into()),
            scope: Scope::Conversation,
        },
        Action::Branch {
            before: None,
            name: None,
        },
        Action::Restore,
    ] {
        chat.act(action);
    }
    chat.sync();
    assert!(!chat.conversation.take_rewound().unwrap().is_complete());
    assert!(chat.conversation.take_branched().unwrap().is_err());
    let action = chat.conversation.stop().unwrap();
    chat.act(action);
    chat.expect("turn/interrupt");
}

#[test]
fn a_copy_is_let_go_before_its_tab_opens() {
    for by in ["closed", "time"] {
        let mut chat = open();
        let action = chat.conversation.branch(None, Some("Try".into())).unwrap();
        chat.act(action);
        let asked = chat.expect("thread/fork");
        assert_eq!(
            asked["params"],
            json!({ "threadId": THREAD, "excludeTurns": true, "config": { "thread_unload_delay_secs": 0 } })
        );
        chat.answer(
            &asked,
            json!({ "thread": { "id": "copy-1", "forkedFromId": THREAD } }),
        );
        let asked = chat.expect("thread/name/set");
        assert_eq!(
            asked["params"],
            json!({ "threadId": "copy-1", "name": "Try" })
        );
        chat.answer(&asked, json!({}));
        let asked = chat.expect("thread/unsubscribe");
        assert_eq!(asked["params"], json!({ "threadId": "copy-1" }));
        chat.answer(&asked, json!({}));
        chat.sync();
        assert_eq!(chat.conversation.changing(), Some(Function::Branch));
        let began = std::time::Instant::now();
        if by == "closed" {
            chat.say("thread/closed", json!({ "threadId": "copy-1" }));
        }
        let branch = chat.branched().unwrap();
        assert_eq!((branch.conversation, branch.of), ("copy-1".into(), None));
        assert_eq!(began.elapsed() > Duration::from_secs(3), by == "time");
        chat.ask("The original goes on");
    }
}

#[cfg(unix)]
#[test]
fn a_shared_server_keeps_the_copy_for_all() {
    let (mut chat, _listener) = shared::joined(Some(THREAD));
    let page = chat.resume(json!({ "type": "idle" }));
    let mut chat = settled(chat, &page);
    let action = chat.conversation.branch(None, None).unwrap();
    chat.act(action);
    let asked = chat.expect("thread/fork");
    assert_eq!(
        asked["params"],
        json!({ "threadId": THREAD, "excludeTurns": true })
    );
    chat.answer(&asked, json!({ "thread": { "id": "copy-1" } }));
    chat.expect("thread/unsubscribe");
    assert_eq!(chat.branched().unwrap().conversation, "copy-1".into());
}

#[test]
fn a_copy_that_failed_is_told() {
    for answer in [
        None,
        Some(json!({})),
        Some(json!({ "thread": { "id": THREAD } })),
    ] {
        let mut chat = open();
        let action = chat.conversation.branch(None, None).unwrap();
        chat.act(action);
        let asked = chat.expect("thread/fork");
        match answer {
            Some(answer) => chat.answer(&asked, answer),
            None => chat.refuse(&asked, "no rollout found"),
        }
        assert!(chat.branched().is_err());
        chat.ask("Next");
    }
}

fn parts(told: &[(&str, u64)]) -> Vec<ContextPart> {
    let parts = told.iter().map(|(name, tokens)| ContextPart {
        name: (*name).into(),
        tokens: *tokens,
    });
    parts.collect()
}

#[test]
fn the_context_in_use_is_as_codex_counts_it() {
    let mut chat = open();
    let usage = |last: u64, window: Value| {
        json!({ "tokenUsage": {
            "total": { "totalTokens": 900_000 }, "last": { "totalTokens": last,
                "inputTokens": last - 500, "cachedInputTokens": 40_000,
                "outputTokens": 500, "reasoningOutputTokens": 0 },
            "modelContextWindow": window } })
    };
    chat.say("thread/tokenUsage/updated", usage(45_000, json!(258_400)));
    chat.until(|chat| {
        chat.context()
            == Some(&ContextUse {
                used: 45_000,
                total: 258_400,
                parts: parts(&[
                    ("Cached input", 40_000),
                    ("New input", 4_500),
                    ("Answer", 500),
                ]),
                cache: Some(CacheUse {
                    read: 40_000,
                    written: 0,
                    input: 44_500,
                }),
            })
    });
    // What it wrote to the cache is a part of the new input.
    let mut written = usage(45_000, json!(258_400));
    written["tokenUsage"]["last"]["cacheWriteInputTokens"] = 1_500.into();
    chat.say("thread/tokenUsage/updated", written);
    chat.until(|chat| {
        let told = [
            ("Cached input", 40_000),
            ("Newly cached input", 1_500),
            ("New input", 3_000),
            ("Answer", 500),
        ];
        chat.context().is_some_and(|it| it.parts == parts(&told))
    });
    chat.say("thread/tokenUsage/updated", usage(46_000, Value::Null));
    chat.until(|chat| chat.context().is_none());
}

#[test]
fn no_content_of_it_reaches_debug() {
    const MARKER: &str = "MARKER-0454";
    let mut chat = open();
    let mut now = turns(3);
    now["data"][1]["items"][0]["content"][0]["text"] = MARKER.into();
    chat.take_back(now);
    let mut told = format!("{:?}", chat.conversation.points());
    let asked = chat.expect("thread/revert");
    chat.answer(&asked, json!({ "thread": { "id": THREAD } }));
    let page = chat.expect("thread/turns/list");
    chat.answer(&page, turns(1));
    let rewound = chat.rewound();
    assert_eq!(rewound.message.as_ref().unwrap().text, MARKER.into());
    told += &format!("{rewound:?} {:?} {:?}", chat.seen, chat.conversation);
    assert!(!told.contains(MARKER), "{told}");
}
