//! Taking back messages, branching, and the context in use.

use super::*;

const SAID: [&str; 3] = ["One", "Two", "Three"];

/// The first `count` messages with their answers, as the history has them.
fn replay(chat: &mut Chat, count: usize) {
    for (number, text) in SAID.iter().enumerate().take(count) {
        chat.update(
            "user_message_chunk",
            json!({ "content": { "type": "text", "text": text }, "_meta": { "promptIndex": number } }),
        );
        chat.text("agent_message_chunk", &format!("To {text}"));
    }
}

fn open(agent: Agent) -> Chat {
    let (mut chat, asked) = Chat::loading(agent);
    replay(&mut chat, 3);
    chat.opened(&asked);
    chat
}

fn stored(count: usize) -> Value {
    let points: Vec<_> = (0..count)
        .map(|number| {
            json!({
                "prompt_index": number, "created_at": format!("2026-01-0{}T10:00:00Z", number + 1),
                "num_file_snapshots": 0, "has_file_changes": false, "prompt_preview": SAID[number],
            })
        })
        .collect();
    json!({ "rewind_points": points })
}

impl Chat {
    fn points(&mut self, stored: Value) -> Vec<Point> {
        let action = self.conversation.list_points().expect("may be listed");
        self.act(action);
        let asked = self.hear();
        assert_eq!(asked["method"], "_x.ai/rewind/points");
        assert_eq!(asked["params"], json!({ "sessionId": ID }));
        self.respond(&asked, stored);
        self.until(|chat| *chat.points() != Asked::Waiting);
        match self.conversation.points() {
            Asked::Here(points) => points.points.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// Takes back the second message. The program hears what it is asked
    /// after the list was looked up again.
    fn take_back(&mut self, now: Value) {
        let points = self.points(stored(3));
        let action = self
            .conversation
            .take_back(&points[1].id, Scope::Conversation);
        self.act(action.unwrap());
        let asked = self.hear();
        assert_eq!(asked["method"], "_x.ai/rewind/points");
        self.respond(&asked, now);
    }

    fn rewound(&mut self) -> Rewound {
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_rewound().expect("what became of it")
    }

    fn branched(&mut self) -> Result<Branch, ChatError> {
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_branched().expect("an answer")
    }
}

#[test]
fn each_program_offers_what_it_has() {
    let chat = open(Grok);
    let own = &chat.conversation.capabilities().own;
    let within = Some(Duration::from_millis(800));
    assert_eq!(own.escape_twice, Some(EscapeTwice { within }));
    let back = own.take_back.unwrap();
    assert!(back.chosen && back.files == FileRule::Stay && !back.restorable);
    let names: Vec<_> = own
        .commands
        .iter()
        .map(|own| (own.name, own.aliases))
        .collect();
    assert_eq!(
        names,
        [
            ("rewind", &["undo"][..]),
            ("fork", &[]),
            ("mcps", &["connectors"]),
        ]
    );

    let chat = open(Antigravity);
    let own = &chat.conversation.capabilities().own;
    let twice = Some(EscapeTwice { within: None });
    assert_eq!((own.escape_twice, own.take_back), (twice, None));
    assert_eq!(own.only_there[0].as_str(), "rewind");
    let names: Vec<_> = own
        .commands
        .iter()
        .map(|own| (own.name, own.aliases))
        .collect();
    assert_eq!(names, [("fork", &["branch"][..]), ("mcp", &[])]);
}

#[test]
fn commands_of_the_interface_never_reach_the_model() {
    let own = |function| Typed::Own {
        function,
        name: None,
    };
    for (agent, text, typed) in [
        (Grok, "/rewind", own(Function::TakeBack)),
        (Grok, "/undo", own(Function::TakeBack)),
        (Grok, "/fork", own(Function::Branch)),
        (Grok, "/fork --worktree", Typed::OnlyThere),
        (Grok, "/tree", Typed::OnlyThere),
        (Grok, "/other", Typed::Message),
        (Antigravity, "/fork", own(Function::Branch)),
        (Antigravity, "/branch", own(Function::Branch)),
        (Antigravity, "/rewind", Typed::OnlyThere),
        (Antigravity, "/undo", Typed::OnlyThere),
    ] {
        let mut chat = open(agent);
        assert_eq!(chat.conversation.typed(text), typed, "{text}");
        if typed != Typed::Message {
            let id = chat.conversation.enqueue(text_prompt(text));
            let action = chat.conversation.prompt_now(id).unwrap();
            chat.act(action);
            let queued = &chat.conversation.queue()[0];
            assert!(matches!(queued.state(), QueuedState::Refused(error)
                if *error.reason() == Reason::NotAMessage));
        }
        let sent = chat.ask("Real");
        assert_eq!(sent["params"]["prompt"][0]["text"], "Real");
    }
}

#[test]
fn listing_and_a_preview_change_nothing() {
    let mut chat = open(Grok);
    let points = chat.points(stored(3));
    let told: Vec<_> = points.iter().map(|point| point.text.as_str()).collect();
    assert_eq!(told, SAID);
    assert!(points
        .iter()
        .all(|point| point.scopes == [Scope::Conversation]
            && !point.can_branch
            && point.sent.is_some()));
    let point = points[0].id.clone();
    let action = chat.conversation.preview(&point).unwrap();
    chat.act(action);
    chat.until(|chat| *chat.preview_of(&point) != Asked::Waiting);
    let Asked::Here(preview) = chat.conversation.preview_of(&point) else {
        panic!()
    };
    assert_eq!(preview.files, Some(Vec::new()));
    // Nothing else reached the program.
    chat.ask("Next");

    // A version that does not know the request.
    let mut chat = open(Grok);
    let action = chat.conversation.list_points().unwrap();
    chat.act(action);
    let asked = chat.hear();
    chat.respond_error(
        &asked,
        json!({ "code": -32601, "message": "Method not found" }),
    );
    chat.until(|chat| matches!(chat.points(), Asked::Refused(_)));
}

#[test]
fn messages_go_back_and_files_stay() {
    let mut chat = open(Grok);
    chat.take_back(stored(3));
    let asked = chat.hear();
    assert_eq!(asked["method"], "_x.ai/rewind/execute");
    assert_eq!(
        asked["params"],
        json!({ "sessionId": ID, "targetPromptIndex": 1, "force": true, "mode": "conversation_only" })
    );
    let answer = json!({
        "success": true, "target_prompt_index": 1, "mode": "conversation_only",
        "reverted_files": [], "clean_files": [], "conflicts": [], "prompt_text": "Two and more",
    });
    chat.respond(&asked, answer);
    let asked = chat.hear();
    assert_eq!(asked["method"], "session/load");
    assert_eq!(asked["params"]["sessionId"], ID);
    replay(&mut chat, 1);
    chat.respond(&asked, json!({}));
    let rewound = chat.rewound();
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::NotAsked)
    );
    assert_eq!(rewound.message.unwrap().text, "Two and more".into());
    assert_eq!(kinds(&chat), ["user One", "answer To One"]);
    assert_eq!(*chat.conversation.activity(), Activity::Idle(Outcome::None));
    let sent = chat.ask("Another");
    chat.text("agent_message_chunk", "Way");
    chat.finish(&sent, "end_turn");
    chat.idle(Outcome::Completed);
    assert_eq!(kinds(&chat).len(), 4);
}

#[test]
fn tasks_and_requests_of_what_is_gone_go_too() {
    let mut chat = open(Grok);
    let started = |chat: &mut Chat, id: &str| {
        chat.own(
            "_x.ai/session_notification",
            "subagent_spawned",
            json!({ "subagent_id": id, "child_session_id": format!("{id}-session"),
                "subagent_type": "explore", "description": "Look" }),
        );
    };
    let sent = chat.ask("Look");
    started(&mut chat, "kept");
    started(&mut chat, "gone");
    chat.finish(&sent, "end_turn");
    chat.idle(Outcome::Completed);
    assert_eq!(chat.conversation.tasks().len(), 2);
    let call = command(Grok, "c1", "ls");
    chat.say(json!({ "jsonrpc": "2.0", "id": "ask-1", "method": "session/request_permission",
        "params": { "sessionId": "gone-session", "toolCall": call, "options": permissions(Grok) } }));
    chat.until(|chat| chat.needs_attention());

    chat.take_back(stored(3));
    let asked = chat.hear();
    chat.respond(&asked, json!({ "success": true, "prompt_text": "Two" }));
    let asked = chat.hear();
    replay(&mut chat, 1);
    started(&mut chat, "kept");
    chat.respond(&asked, json!({}));
    // The program does not wait for an answer that nobody can give.
    let refused = chat.hear();
    assert_eq!(refused["id"], "ask-1");
    assert_eq!(refused["result"]["outcome"]["outcome"], "cancelled");
    assert!(chat.rewound().is_complete());
    let tasks: Vec<_> = chat
        .conversation
        .tasks()
        .iter()
        .map(|task| (task.id.as_str(), task.state))
        .collect();
    assert_eq!(tasks, [("kept", TaskState::Running)]);
    assert!(!chat.conversation.needs_attention());
}

#[test]
fn a_refusal_and_a_conversation_that_went_on_change_nothing() {
    // Its own refusal.
    let mut chat = open(Grok);
    chat.take_back(stored(3));
    let asked = chat.hear();
    let words = "Cannot rewind to that turn: it was started by the runtime.";
    chat.respond(&asked, json!({ "success": false, "error": words }));
    let rewound = chat.rewound();
    assert_eq!(rewound.conversation, Part::Unchanged);
    assert_eq!(rewound.error.unwrap().detail(), Some(&words.into()));
    assert_eq!(rewound.message, None);
    assert_eq!(kinds(&chat).len(), 6);
    chat.ask("Next");

    // Another message has the number now, or one was added elsewhere.
    let mut other = stored(3);
    other["rewind_points"][1]["created_at"] = "2026-02-01T10:00:00Z".into();
    let mut more = stored(3);
    let last =
        json!({ "prompt_index": 3, "created_at": "2026-02-01T10:00:00Z", "prompt_preview": "x" });
    more["rewind_points"].as_array_mut().unwrap().push(last);
    for now in [other, more, stored(1), json!({ "unexpected": true })] {
        let mut chat = open(Grok);
        chat.take_back(now);
        assert_eq!(chat.rewound().conversation, Part::Unchanged);
        chat.ask("Next");
    }

    // A program without the function.
    let mut chat = open(Grok);
    chat.take_back(stored(3));
    let asked = chat.hear();
    chat.respond_error(
        &asked,
        json!({ "code": -32601, "message": "Method not found" }),
    );
    assert_eq!(chat.rewound().conversation, Part::Unchanged);
    chat.ask("Next");
}

#[test]
fn after_an_error_the_program_says_what_it_has() {
    for (left, part) in [(1, Part::Changed), (3, Part::Unchanged)] {
        let mut chat = open(Grok);
        chat.take_back(stored(3));
        let asked = chat.hear();
        let error = json!({ "code": -32603, "message": "Internal error", "data": "Rewind failed" });
        chat.respond_error(&asked, error);
        let asked = chat.hear();
        assert_eq!(asked["method"], "session/load");
        replay(&mut chat, left);
        chat.respond(&asked, json!({}));
        let rewound = chat.rewound();
        assert_eq!(rewound.conversation, part);
        assert_eq!(rewound.error.is_some(), part == Part::Unchanged);
        assert_eq!(kinds(&chat).len(), 2 * left);
    }

    // It says that it did it, and has the message all the same.
    let mut chat = open(Grok);
    chat.take_back(stored(3));
    let asked = chat.hear();
    chat.respond(&asked, json!({ "success": true, "prompt_text": "Two" }));
    let asked = chat.hear();
    replay(&mut chat, 3);
    chat.respond(&asked, json!({}));
    let rewound = chat.rewound();
    assert_eq!(rewound.conversation, Part::Unknown);
    assert!(rewound.error.is_some() && rewound.message.is_none());
}

#[test]
fn a_conversation_that_cannot_be_read_again_is_not_shown_as_if() {
    for fails in [true, false] {
        let mut chat = open(Grok);
        chat.take_back(stored(3));
        let asked = chat.hear();
        chat.respond(&asked, json!({ "success": true, "prompt_text": "Two" }));
        let asked = chat.hear();
        if fails {
            chat.respond_error(&asked, json!({ "code": -32603, "message": "no" }));
        } else {
            // Without the message before it.
            chat.respond(&asked, json!({}));
        }
        assert_eq!(*chat.over().reason(), Reason::Protocol);
        assert_eq!(
            chat.conversation.take_rewound().unwrap().conversation,
            Part::Changed
        );
    }
}

#[test]
fn a_loss_during_the_change_is_told_as_unknown() {
    let mut chat = open(Grok);
    chat.take_back(stored(3));
    assert_eq!(chat.hear()["method"], "_x.ai/rewind/execute");
    chat.order("exit 1");
    chat.over();
    assert_eq!(
        chat.conversation.take_rewound().unwrap().conversation,
        Part::Unknown
    );
}

#[test]
fn nothing_happens_while_it_works() {
    for agent in BOTH {
        let mut chat = open(agent);
        chat.ask("Work");
        assert_eq!(chat.conversation.list_points(), None);
        assert_eq!(chat.conversation.branch(None, None), None);
        for action in [
            Action::TakeBack {
                point: Some("1@".into()),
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
        chat.settle();
        assert!(chat
            .conversation
            .take_rewound()
            .is_some_and(|it| !it.is_complete()));
        assert!(chat.conversation.take_branched().unwrap().is_err());
        chat.order("child");
        assert!(chat.hear().is_number(), "nothing was asked of the program");
    }
}

#[test]
fn a_copy_is_made_with_the_function_of_each() {
    let mut chat = open(Grok);
    let action = chat.conversation.branch(None, None).unwrap();
    chat.act(action);
    let asked = chat.hear();
    assert_eq!(asked["method"], "_x.ai/session/fork");
    let folder = chat.home.path().join("work");
    assert_eq!(
        asked["params"],
        json!({ "sourceSessionId": ID, "sourceCwd": folder, "newCwd": folder, "sessionKind": "fork" })
    );
    let answer =
        json!({ "newSessionId": "copy-1", "parentSessionId": ID, "chatMessagesCopied": 6 });
    chat.respond(&asked, answer);
    let branch = chat.branched().unwrap();
    assert_eq!((branch.conversation, branch.of), ("copy-1".into(), None));
    chat.ask("The original goes on");

    let mut chat = open(Antigravity);
    let action = chat.conversation.branch(None, None).unwrap();
    chat.act(action);
    let asked = chat.hear();
    assert_eq!(asked["method"], "session/fork");
    let folder = chat.home.path().join("work");
    assert_eq!(
        asked["params"],
        json!({ "sessionId": ID, "cwd": folder, "mcpServers": [] })
    );
    chat.respond(&asked, json!({ "sessionId": "copy-1" }));
    // The new tab has a program of its own.
    let asked = chat.hear();
    assert_eq!(asked["method"], "session/close");
    assert_eq!(asked["params"], json!({ "sessionId": "copy-1" }));
    chat.respond_error(&asked, json!({ "code": -32603, "message": "no" }));
    assert_eq!(chat.branched().unwrap().conversation, "copy-1".into());
    chat.ask("The original goes on");
}

#[test]
fn a_copy_that_failed_is_told() {
    for agent in BOTH {
        for answer in [
            Err(json!({ "code": -32603, "message": "disk full" })),
            Ok(json!({})),
            // Not a copy.
            Ok(json!({ "newSessionId": ID, "sessionId": ID })),
        ] {
            let mut chat = open(agent);
            let action = chat.conversation.branch(None, None).unwrap();
            chat.act(action);
            let asked = chat.hear();
            match answer {
                Ok(answer) => chat.respond(&asked, answer),
                Err(error) => chat.respond_error(&asked, error),
            }
            assert!(chat.branched().is_err());
            chat.ask("Next");
        }
    }
    // A version that cannot copy, which it says itself.
    let mut chat = Chat::start(Antigravity, |_| {});
    let asked = chat.hear();
    chat.respond(&asked, json!({ "agentInfo": { "version": "1.6.4" }, "agentCapabilities": { "sessionCapabilities": {} } }));
    let asked = chat.hear();
    chat.opened(&asked);
    assert_eq!(chat.conversation.branch(None, None), None);
    assert_eq!(chat.conversation.typed("/fork"), Typed::OnlyThere);
}

#[test]
fn the_context_in_use_is_as_the_program_counts_it() {
    let mut chat = open(Grok);
    assert_eq!(chat.conversation.context(), None);
    let text = json!({ "content": { "type": "text", "text": "Hm" } });
    chat.update_in(
        ID,
        "agent_thought_chunk",
        text,
        json!({ "totalTokens": 12_981 }),
    );
    chat.until(|chat| {
        chat.context()
            == Some(&ContextUse {
                used: 12_981,
                total: 256_000,
                parts: Vec::new(),
                cache: None,
            })
    });
    // Another model has another size.
    let asked = chat.set(OptionKind::Model, "small");
    chat.respond(
        &asked,
        json!({ "configOptions": options(Grok, "small", "low", "default") }),
    );
    chat.until(|chat| {
        chat.context()
            == Some(&ContextUse {
                used: 12_981,
                total: 64_000,
                parts: Vec::new(),
                cache: None,
            })
    });

    let mut chat = open(Antigravity);
    chat.update("usage_update", json!({ "used": 0, "size": 1_048_576 }));
    chat.settle();
    assert_eq!(chat.conversation.context(), None);
    let cost = json!({ "amount": 2, "currency": "EUR" });
    chat.update(
        "usage_update",
        json!({ "used": 0, "size": 1_048_576, "cost": cost }),
    );
    chat.settle();
    assert_eq!(chat.conversation.cost(), None);
    let cost = json!({ "amount": 0.42, "currency": "USD" });
    chat.update(
        "usage_update",
        json!({ "used": 15_490, "size": 1_048_576, "cost": cost }),
    );
    chat.until(|chat| {
        chat.context()
            == Some(&ContextUse {
                used: 15_490,
                total: 1_048_576,
                parts: Vec::new(),
                cache: None,
            })
    });
    let cost = Cost {
        millionths: 420_000,
        estimate: false,
    };
    assert_eq!(chat.conversation.cost(), Some(cost));
}

#[test]
fn no_content_of_it_reaches_debug() {
    const MARKER: &str = "MARKER-0453";
    let mut chat = open(Grok);
    let mut points = stored(3);
    points["rewind_points"][1]["prompt_preview"] = MARKER.into();
    let mut told = format!("{:?}", chat.points(points.clone()));
    chat.take_back(points);
    let asked = chat.hear();
    chat.respond(&asked, json!({ "success": true, "prompt_text": MARKER }));
    let asked = chat.hear();
    replay(&mut chat, 1);
    chat.respond(&asked, json!({}));
    let rewound = chat.rewound();
    told += &format!("{rewound:?} {:?} {:?}", chat.seen, chat.conversation);
    assert!(!told.contains(MARKER), "{told}");
}
