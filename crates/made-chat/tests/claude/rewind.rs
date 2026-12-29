//! Taking back messages, branching, and the context in use.

use super::*;

/// Three messages with answers, and one that was given during the second.
fn store() -> Store {
    let mut store = Store::new();
    store.user("u1", "One");
    store.text("a1", "First");
    store.user(
        "u2",
        json!([
            { "type": "text", "text": "Two" },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AQID" } },
        ]),
    );
    store.add(
        "a2",
        answer("a2", called("t1", "Bash", json!({ "command": "ls" }))),
    );
    store.add("r1", result("t1", "files", json!({})));
    store.add(
        "x1",
        json!({ "type": "attachment", "attachment": {
            "type": "queued_command", "prompt": "Also", "commandMode": "prompt", "source_uuid": "q1" } }),
    );
    store.text("a3", "Second");
    store.user(
        "u3",
        "<command-name>/tidy</command-name><command-args>up</command-args>",
    );
    store.text("a4", "Third");
    store
}

fn open() -> Chat {
    let mut chat = store().open();
    chat.list();
    chat
}

impl Chat {
    fn list(&mut self) -> Vec<Point> {
        let action = self.conversation.list_points().expect("may be listed");
        self.act(action);
        self.until(|chat| !matches!(chat.points(), Asked::Waiting | Asked::Not));
        match self.conversation.points() {
            Asked::Here(points) => points.points.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn take_back(&mut self, point: &str, scope: Scope) {
        let action = self.conversation.take_back(&point.into(), scope);
        self.act(action.expect("may be taken back"));
    }

    fn rewound(&mut self) -> Rewound {
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_rewound().expect("what became of it")
    }

    /// The program is told to end, does so, and starts again.
    fn restart(&mut self) -> Vec<String> {
        assert_eq!(self.hear(), "end of input");
        self.order("exit 0");
        self.again();
        self.arguments()
    }

    fn arguments(&self) -> Vec<String> {
        let all = self.start["arguments"].as_array().unwrap();
        let text = |argument: &Value| argument.as_str().unwrap().to_owned();
        let all: Vec<_> = all.iter().map(text).collect();
        let from = all.iter().position(|argument| argument == "stdio").unwrap() + 1;
        all[from..].to_vec()
    }

    /// Whether files go back, asked and answered.
    fn files(&mut self, tries: bool, body: Value) {
        let asked = self.hear();
        assert_eq!(asked["request"]["subtype"], "rewind_files");
        assert_eq!(asked["request"]["user_message_id"], "u2");
        assert_eq!(asked["request"]["dry_run"], json!(tries.then_some(true)));
        self.respond(&asked, body);
    }
}

/// The program puts one file back, in the words it uses.
fn changes_files(chat: &mut Chat) {
    chat.files(
        true,
        json!({ "canRewind": true, "filesChanged": ["/work/a.rs"], "insertions": 1, "deletions": 1 }),
    );
    chat.files(false, json!({ "canRewind": true, "skippedLinks": 0 }));
}

fn text(message: &Option<UserMessage>) -> &str {
    message.as_ref().unwrap().text.as_str()
}

#[test]
fn the_offer_has_the_names_and_rules_of_the_program() {
    let chat = open();
    assert_eq!(chat.start["checkpoints"], "true");
    let own = &chat.conversation.capabilities().own;
    let names: Vec<_> = chat
        .conversation
        .own_commands()
        .map(|own| (own.function, own.name, own.aliases))
        .collect();
    assert_eq!(
        names,
        [
            (Function::TakeBack, "rewind", &["checkpoint", "undo"][..]),
            (Function::Branch, "branch", &[]),
            (Function::Servers, "mcp", &[]),
        ]
    );
    assert_eq!(own.escape_twice, Some(EscapeTwice { within: None }));
    let back = own.take_back.unwrap();
    assert!(back.chosen && !back.restorable && back.returns_unsent && back.ends_commands);
    assert!(matches!(
        back.files,
        FileRule::Chosen(Restored {
            loses_later_changes: true,
            ..
        })
    ));
}

#[test]
fn listing_and_a_preview_change_nothing() {
    let mut chat = open();
    let points = chat.list();
    let told: Vec<_> = points
        .iter()
        .map(|point| (point.id.as_str(), point.text.as_str(), &point.scopes[..]))
        .collect();
    let all = &[Scope::Both, Scope::Conversation, Scope::Files][..];
    assert_eq!(
        told,
        [
            // Nothing comes before it that could be the end.
            ("u1", "One", &[Scope::Files][..]),
            ("u2", "Two", all),
            // The files were not noted for a message during an answer.
            ("q1", "Also", &[Scope::Conversation]),
            ("u3", "/tidy up", all),
        ]
    );
    assert!(points
        .iter()
        .all(|point| point.sent.is_some() && !point.can_branch));
    assert_eq!(points[1].item, Some("u2".into()));

    let action = chat.conversation.preview(&"u2".into()).unwrap();
    chat.act(action);
    // It is the first thing that the program hears after the greeting.
    chat.files(
        true,
        json!({ "canRewind": true, "filesChanged": ["/work/a.rs"], "insertions": 3, "deletions": 1 }),
    );
    let point = "u2".into();
    chat.until(|chat| *chat.preview_of(&point) != Asked::Waiting);
    assert_eq!(
        *chat.conversation.preview_of(&point),
        Asked::Here(Preview {
            files: Some(vec!["/work/a.rs".into()]),
            lines: Some((3, 1)),
            refused: None,
        })
    );

    let action = chat.conversation.preview(&"u2".into()).unwrap();
    chat.act(action);
    let words = "No file checkpoint found for this message.";
    chat.files(true, json!({ "canRewind": false, "error": words }));
    chat.until(|chat| *chat.preview_of(&point) != Asked::Waiting);
    let Asked::Here(preview) = chat.conversation.preview_of(&point) else {
        panic!()
    };
    assert_eq!(preview.files, None);
    assert_eq!(
        preview.refused.as_ref().unwrap().detail(),
        Some(&words.into())
    );
    assert_eq!(chat.texts().len(), 8);
}

/// The program goes back only to what comes after its last summary.
#[test]
fn messages_before_a_compaction_keep_only_their_files() {
    let mut store = Store::new();
    store.user("u1", "One");
    store.text("a1", "First");
    store.user("u2", "Two");
    store.text("a2", "Second");
    store.after(
        None,
        "c1",
        json!({ "type": "system", "subtype": "compact_boundary",
            "content": "Conversation compacted", "logicalParentUuid": "a2" }),
    );
    store.add(
        "c2",
        json!({ "type": "user", "isCompactSummary": true, "message": { "content": "summary" } }),
    );
    store.user(
        "u3",
        "<command-name>/compact</command-name><command-args></command-args>",
    );
    store.user(
        "o1",
        "<local-command-stdout>Compacted</local-command-stdout>",
    );
    store.user("u4", "Three");
    store.text("a4", "Third");
    let mut chat = store.open();
    let points = chat.list();
    let told: Vec<_> = points
        .iter()
        .map(|point| (point.id.as_str(), &point.scopes[..]))
        .collect();
    let all = &[Scope::Both, Scope::Conversation, Scope::Files][..];
    let files = &[Scope::Files][..];
    assert_eq!(told, [("u1", files), ("u2", files), ("u4", all)]);
    chat.take_back("u4", Scope::Conversation);
    assert_eq!(chat.restart()[2..4], ["--resume-session-at", "o1"]);
}

#[test]
fn a_server_that_was_changing_when_it_starts_again_is_let_go() {
    let mut chat = open();
    let list = json!({ "mcpServers": [{ "name": "a", "status": "connected" }] });
    let asked = chat.asked_servers();
    chat.respond(&asked, list.clone());
    chat.until(|chat| chat.servers().is_some());
    let switch = chat.conversation.switch_server(&"a".into(), false);
    chat.act(switch.unwrap());
    assert_eq!(chat.hear()["request"]["subtype"], "mcp_toggle");
    chat.take_back("u2", Scope::Conversation);
    chat.restart();
    chat.until(|chat| !chat.servers().unwrap().list[0].is_changing());
    let server = &chat.conversation.servers().unwrap().list[0];
    assert_eq!(*server.refused().unwrap().reason(), Reason::Ended);
    chat.servers = None;
    chat.greet(json!({}));
    assert!(chat.rewound().is_complete());
    // The new one is asked too.
    chat.ask("Another");
    assert!(chat.servers.is_some());
}

#[test]
fn the_conversation_goes_back_by_starting_again_at_an_earlier_entry() {
    let mut chat = open();
    // What runs in the background and what it asks ends with it.
    let sent = chat.ask("Serve");
    chat.begin();
    chat.system(
        "task_started",
        json!({ "task_id": "s1", "task_type": "local_agent", "description": "Look",
            "is_backgrounded": true }),
    );
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Completed);
    chat.permission(
        "ask",
        "Bash",
        json!({ "command": "x" }),
        json!({ "agent_id": "s1" }),
    );
    assert_eq!(chat.conversation.tasks().len(), 1);
    let set = chat
        .conversation
        .set_option(OptionKind::Model, &"small".into());
    chat.act(set.unwrap());
    let asked = chat.hear();
    chat.respond(&asked, json!({}));
    assert_eq!(chat.hear()["request"]["subtype"], "get_settings");

    chat.list();
    chat.take_back("u2", Scope::Conversation);
    assert_eq!(chat.conversation.changing(), Some(Function::TakeBack));
    let arguments = chat.restart();
    assert_eq!(
        arguments,
        [
            "--resume",
            RESUMED,
            "--resume-session-at",
            "a1",
            "--model",
            "small",
            "--permission-mode",
            "default",
        ]
    );
    chat.greet(json!({}));
    let rewound = chat.rewound();
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::NotAsked)
    );
    assert_eq!(text(&rewound.message), "Two");
    assert_eq!(rewound.message.unwrap().images.len(), 1);
    assert_eq!(chat.texts(), ["user: One", "answer: First"]);
    assert!(chat.conversation.tasks().is_empty());
    assert!(chat.conversation.requests().is_empty());
    assert_eq!(
        *chat.conversation.activity(),
        Activity::Idle(Outcome::Completed)
    );

    // Until the next message the file has all, and still only this counts.
    assert_eq!(chat.list().len(), 1);
    chat.ask("Another");
    chat.until(|chat| chat.items(None).len() == 3);
}

#[test]
fn a_program_that_goes_on_with_the_messages_is_found_out() {
    for ignores in [false, true] {
        let mut chat = open();
        chat.take_back("u2", Scope::Conversation);
        chat.restart();
        chat.greet(json!({}));
        assert!(chat.rewound().is_complete());
        chat.settings();

        let sent = chat.ask("Another");
        let turn = |chat: &mut Chat, sent: &Value| {
            chat.until(|chat| chat.is_working());
            chat.begin();
            chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
        };
        // Not stored yet, so nobody can tell.
        turn(&mut chat, &sent);
        chat.idle(Outcome::Completed);

        let mut stored = store();
        let before = if ignores { "a4" } else { "a1" };
        let message =
            json!({ "type": "user", "message": { "role": "user", "content": "Another" } });
        stored.after(Some(before), sent["uuid"].as_str().unwrap(), message);
        stored.write();
        let file = |home: &std::path::Path| {
            let folder = home.join("claude/projects/project");
            folder.join(RESUMED).with_extension("jsonl")
        };
        std::fs::copy(file(stored.home.path()), file(chat.home.path())).unwrap();
        let sent = chat.ask("More");
        turn(&mut chat, &sent);
        if ignores {
            assert_eq!(*chat.over().reason(), Reason::Protocol);
            assert!(chat.texts().contains(&"answer: Third".to_owned()));
        } else {
            chat.idle(Outcome::Completed);
            assert_eq!(chat.texts().len(), 4);
        }
    }
}

#[test]
fn a_message_that_is_stored_at_once_is_not_one_that_was_taken_back() {
    let mut long = store();
    // Reading it takes longer than storing the message.
    for index in 0..20_000 {
        let filler = json!({ "type": "progress", "data": index });
        long.add(&format!("p{index}"), filler);
    }
    let mut chat = long.open();
    chat.list();
    chat.take_back("u2", Scope::Conversation);
    chat.restart();
    chat.greet(json!({}));
    assert!(chat.rewound().is_complete());
    chat.settings();

    let folder = chat.home.path().join("claude/projects/project");
    let mut file = std::fs::File::options()
        .append(true)
        .open(folder.join(RESUMED).with_extension("jsonl"))
        .unwrap();
    let (_, sent) = chat.send("Another");
    let line = json!({ "type": "user", "uuid": sent["uuid"], "parentUuid": "a1",
        "message": { "role": "user", "content": "Another" } });
    writeln!(file, "{line}").unwrap();
    chat.fate(&sent, "started");
    chat.begin();
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Completed);
    assert_eq!(chat.texts().len(), 3);
}

#[test]
fn files_go_back_first_and_then_the_conversation() {
    let mut chat = open();
    chat.take_back("u2", Scope::Both);
    chat.files(
        true,
        json!({ "canRewind": true, "filesChanged": ["/work/a.rs"], "insertions": 1, "deletions": 1 }),
    );
    // Which files it does not say again.
    chat.files(
        false,
        json!({ "canRewind": true, "skippedLinks": 2, "skippedForFailedBackup": 1 }),
    );
    assert_eq!(chat.restart()[2..4], ["--resume-session-at", "a1"]);
    chat.greet(json!({}));
    let rewound = chat.rewound();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::Changed)
    );
    assert_eq!(rewound.changed, ["/work/a.rs".into()]);
    assert_eq!(rewound.skipped, 2);
    assert_eq!(rewound.error, None);
}

#[test]
fn only_files_leave_the_conversation() {
    let mut chat = open();
    chat.take_back("u2", Scope::Files);
    changes_files(&mut chat);
    let rewound = chat.rewound();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::NotAsked, Part::Changed)
    );
    assert_eq!(rewound.changed, ["/work/a.rs".into()]);
    assert_eq!(rewound.message, None);

    // None was changed since.
    chat.list();
    chat.take_back("u2", Scope::Files);
    chat.files(
        true,
        json!({ "canRewind": true, "filesChanged": [], "insertions": 0, "deletions": 0 }),
    );
    chat.files(false, json!({ "canRewind": true, "skippedLinks": 0 }));
    let rewound = chat.rewound();
    assert_eq!((rewound.files, rewound.error), (Part::Unchanged, None));
    assert_eq!(chat.texts().len(), 8);
    chat.ask("It goes on with the same program");
}

#[test]
fn a_refusal_changes_nothing() {
    let mut chat = open();
    chat.take_back("u2", Scope::Both);
    chat.files(
        true,
        json!({ "canRewind": false, "error": "File rewinding is not enabled." }),
    );
    let rewound = chat.rewound();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unchanged, Part::Unchanged)
    );
    assert_eq!(
        rewound.error.unwrap().detail(),
        Some(&"File rewinding is not enabled.".into())
    );
    assert_eq!(rewound.message, None);
    // The program was not started again.
    chat.ask("Next");

    // An unknown message, and one that the program is not asked about.
    let mut chat = open();
    assert_eq!(
        chat.conversation.take_back(&"other".into(), Scope::Both),
        None
    );
    assert_eq!(
        chat.conversation
            .take_back(&"u1".into(), Scope::Conversation),
        None
    );
    chat.act(Action::TakeBack {
        point: Some("other".into()),
        scope: Scope::Conversation,
    });
    chat.until(|chat| matches!(chat.points(), Asked::Not));
    let rewound = chat.conversation.take_rewound().unwrap();
    assert_eq!(rewound.conversation, Part::Unchanged);
    chat.ask("Next");
}

#[test]
fn files_that_went_back_are_told_when_the_conversation_did_not() {
    for how in ["result", "exit"] {
        let mut chat = open();
        chat.take_back("u2", Scope::Both);
        changes_files(&mut chat);
        chat.restart();
        let words = "No message found with message.uuid of: a1";
        if how == "result" {
            chat.say(
                json!({ "type": "result", "subtype": "error_during_execution", "is_error": true,
                "num_turns": 0, "errors": [words] }),
            );
            // The one that failed ends before the next one starts.
            assert_eq!(chat.hear()["request"]["subtype"], "initialize");
            assert_eq!(chat.hear()["request"]["subtype"], "get_settings");
            assert_eq!(chat.hear(), "end of input");
        } else {
            chat.order(&format!("errors {words}"));
        }
        chat.order("exit 1");
        chat.again();
        // As before.
        assert_eq!(chat.arguments()[..2], ["--resume", RESUMED]);
        assert!(!chat.arguments().contains(&"--resume-session-at".to_owned()));
        chat.greet(json!({}));
        let rewound = chat.rewound();
        assert_eq!(
            (rewound.conversation, rewound.files),
            (Part::Unchanged, Part::Changed)
        );
        assert_eq!(rewound.changed, ["/work/a.rs".into()]);
        assert_eq!(rewound.error.unwrap().detail(), Some(&words.into()));
        assert_eq!(rewound.message, None);
        assert_eq!(chat.texts().len(), 8);
        chat.ask("Next");
    }
}

#[test]
fn a_program_that_starts_no_more_leaves_the_stored_conversation() {
    let mut chat = open();
    chat.take_back("u2", Scope::Both);
    changes_files(&mut chat);
    chat.restart();
    chat.order("exit 1");
    chat.again();
    chat.order("exit 1");
    chat.over();
    let rewound = chat.conversation.take_rewound().unwrap();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unchanged, Part::Changed)
    );
}

#[test]
fn a_loss_while_files_go_back_is_told_as_unknown() {
    let mut chat = open();
    chat.take_back("u2", Scope::Both);
    chat.files(true, json!({ "canRewind": true }));
    assert_eq!(chat.hear()["request"]["subtype"], "rewind_files");
    chat.order("exit 1");
    chat.over();
    let rewound = chat.conversation.take_rewound().unwrap();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unknown, Part::Unknown)
    );

    // An error after it said that it could.
    let mut chat = open();
    chat.take_back("u2", Scope::Both);
    chat.files(true, json!({ "canRewind": true }));
    let asked = chat.hear();
    chat.respond_error(&asked, "disk full");
    let rewound = chat.rewound();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unchanged, Part::Unknown)
    );
    chat.ask("Next");
}

#[test]
fn what_the_user_does_meanwhile_reaches_no_program() {
    let mut chat = open();
    chat.take_back("u2", Scope::Conversation);
    assert_eq!(chat.hear(), "end of input");
    let id = chat.conversation.enqueue(text_prompt("Too early"));
    assert_eq!(chat.conversation.prompt_now(id), None);
    assert_eq!(chat.conversation.list_points(), None);
    chat.act(Action::Prompt {
        id,
        prompt: text_prompt("Past the gate"),
    });
    chat.until(|_| true);
    chat.order("exit 0");
    chat.again();
    chat.greet(json!({}));
    assert!(chat.rewound().is_complete());
    assert_eq!(chat.texts(), ["user: One", "answer: First"]);
}

#[test]
fn closing_meanwhile_starts_nothing_more() {
    let mut chat = open();
    chat.take_back("u2", Scope::Conversation);
    assert_eq!(chat.hear(), "end of input");
    let connection = chat.connection.take().unwrap();
    let closing = std::thread::spawn(move || connection.close(LIMIT));
    std::thread::sleep(Duration::from_millis(50));
    chat.order("exit 0");
    closing.join().unwrap();
    while chat.events.recv().is_ok() {}
    chat.listener.set_nonblocking(true).unwrap();
    assert!(chat.listener.accept().is_err(), "nothing was started");
}

#[test]
fn a_second_step_back_keeps_the_first_when_it_fails() {
    let mut chat = open();
    chat.take_back("u3", Scope::Conversation);
    assert_eq!(chat.restart()[2..4], ["--resume-session-at", "a3"]);
    chat.greet(json!({}));
    assert!(chat.rewound().is_complete());
    chat.list();
    chat.take_back("u2", Scope::Conversation);
    assert_eq!(chat.restart()[2..4], ["--resume-session-at", "a1"]);
    chat.order("exit 1");
    chat.again();
    assert_eq!(chat.arguments()[2..4], ["--resume-session-at", "a3"]);
    chat.greet(json!({}));
    assert_eq!(chat.rewound().conversation, Part::Unchanged);
    assert_eq!(chat.texts().len(), 6);
}

#[test]
fn a_branch_is_made_when_its_tab_opens() {
    let mut chat = open();
    chat.take_back("u3", Scope::Conversation);
    chat.restart();
    chat.greet(json!({}));
    assert!(chat.rewound().is_complete());
    let action = chat.conversation.branch(None, Some("Try".into()));
    chat.act(action.unwrap());
    chat.until(|chat| chat.changing().is_none());
    let branch = chat.conversation.take_branched().unwrap().unwrap();
    let of = branch.of.clone().unwrap();
    assert_eq!(of.conversation.as_str(), RESUMED);
    assert_eq!(of.until, Some("a3".into()));

    let id = branch.conversation.as_str().to_owned();
    let home = std::mem::replace(&mut chat.home, tempfile::tempdir().unwrap());
    drop(chat);
    let file = home.path().join("claude/projects/project").join(&id);
    let open = |home, settle: bool| {
        let mut chat = Chat::start_in(home, |open| {
            open.conversation = Some(branch.conversation.clone());
            open.branch = Some(of.clone());
        });
        if settle {
            chat.greet(json!({}));
            chat.idle(Outcome::None);
        }
        chat
    };
    let mut chat = open(home, true);
    assert_eq!(
        chat.arguments(),
        [
            "--resume",
            RESUMED,
            "--fork-session",
            "--session-id",
            &id,
            "--name=Try",
            "--resume-session-at",
            "a3",
        ]
    );
    assert_eq!(chat.conversation.id().unwrap().as_str(), id);
    assert_eq!(chat.texts().len(), 6);
    chat.settings();
    // It can go back before it has said anything.
    chat.list();
    chat.take_back("u2", Scope::Conversation);
    let arguments = chat.restart();
    assert!(arguments.contains(&"--fork-session".to_owned()));
    assert!(arguments.contains(&"a1".to_owned()));
    drop(chat.connection.take());

    // Once it has a file of its own it is a conversation like another.
    let home = std::mem::replace(&mut chat.home, tempfile::tempdir().unwrap());
    std::fs::write(file.with_extension("jsonl"), "{}\n").unwrap();
    let chat = open(home, false);
    assert_eq!(chat.arguments(), ["--resume", &id]);
}

#[test]
fn nothing_is_copied_before_it_was_said() {
    let mut chat = Chat::new();
    let action = chat.conversation.branch(None, None).unwrap();
    chat.act(action);
    chat.until(|chat| chat.changing().is_none());
    assert!(chat.conversation.take_branched().unwrap().is_err());
    assert_eq!(chat.list(), []);
}

#[test]
fn commands_of_the_interface_never_reach_the_model() {
    let mut chat = open();
    let own = |function, name: Option<&str>| Typed::Own {
        function,
        name: name.map(Into::into),
    };
    for (text, typed) in [
        ("/rewind", own(Function::TakeBack, None)),
        (" /checkpoint ", own(Function::TakeBack, None)),
        ("/undo", own(Function::TakeBack, None)),
        ("/branch", own(Function::Branch, None)),
        ("/branch Try this", own(Function::Branch, Some("Try this"))),
        ("/undo all", Typed::OnlyThere),
        ("/fork", Typed::OnlyThere),
        ("/subtask look", Typed::OnlyThere),
        ("/doctor", Typed::OnlyThere),
        ("/tidy", Typed::Message),
        ("/usr/bin is a folder", Typed::Message),
        ("Take /undo out", Typed::Message),
    ] {
        assert_eq!(chat.conversation.typed(text), typed, "{text}");
        if typed != Typed::Message {
            let id = chat.conversation.enqueue(text_prompt(text));
            let action = chat.conversation.prompt_now(id).unwrap();
            chat.act(action);
            let queued = chat.conversation.queue().iter().find(|it| it.id() == id);
            assert!(
                queued.is_some_and(|it| matches!(it.state(), QueuedState::Refused(error)
                if *error.reason() == Reason::NotAMessage))
            );
            chat.conversation.remove_queued(id);
        }
    }
    assert_eq!(chat.ask("Real")["message"]["content"][0]["text"], "Real");
}

fn parts(told: &[(&str, u64)]) -> Vec<ContextPart> {
    let parts = told.iter().map(|(name, tokens)| ContextPart {
        name: (*name).into(),
        tokens: *tokens,
    });
    parts.collect()
}

#[test]
fn the_context_in_use_is_asked_for_after_each_answer() {
    let mut chat = open();
    let sent = chat.ask("Hello");
    let asked = chat.context.take().expect("asked when it opened");
    assert_eq!(asked["request"]["detail"], "summary");
    chat.respond(
        &asked,
        json!({ "totalTokens": 1200, "maxTokens": 160_000, "rawMaxTokens": 200_000, "categories": [
            { "id": "system_prompt", "name": "System prompt", "tokens": 900, "kind": "used" },
            { "id": "deferred", "name": "MCP tools (deferred)", "tokens": 70, "kind": "deferred" },
            { "id": "skills", "name": "Skills", "tokens": 0, "kind": "used" },
            { "id": "messages", "name": "Messages", "tokens": 300, "kind": "used" },
            { "id": "free_space", "name": "Free space", "tokens": 9, "kind": "free" },
        ], "apiUsage": { "input_tokens": 4, "output_tokens": 50,
            "cache_creation_input_tokens": 96, "cache_read_input_tokens": 900 } }),
    );
    chat.until(|chat| {
        chat.context()
            == Some(&ContextUse {
                used: 1200,
                total: 200_000,
                parts: parts(&[("System prompt", 900), ("Messages", 300)]),
                cache: Some(CacheUse {
                    read: 900,
                    written: 96,
                    input: 1000,
                }),
            })
    });
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Completed);
    chat.ask("Next");
    let asked = chat.context.take().expect("asked after the answer");
    chat.respond_error(&asked, "unknown request");
    chat.until(|chat| chat.context().is_none());
}

#[test]
fn the_cost_goes_on_from_that_of_a_stored_conversation() {
    let mut chat = open();
    let of = |millionths| {
        Some(Cost {
            millionths,
            estimate: true,
        })
    };
    let first = chat.ask("Hello");
    assert_eq!(chat.conversation.cost(), None);
    let asked = chat.cost.take().expect("asked when it opened");
    let text = "Estimated cost:        $1,429.77\nTotal duration (API):  6s";
    chat.respond(&asked, json!({ "text": text }));
    chat.until(|chat| chat.cost() == of(1_429_770_000));
    chat.finish(json!({ "user_message_uuids": [first["uuid"]], "total_cost_usd": 1430.5 }));
    chat.idle(Outcome::Completed);
    assert_eq!(chat.conversation.cost(), of(1_430_500_000));

    // Other words, or an older program, tell none.
    for told in [Some("Costs unknown"), None] {
        let mut chat = open();
        let sent = chat.ask("Hello");
        let asked = chat.cost.take().expect("asked when it opened");
        match told {
            Some(text) => chat.respond(&asked, json!({ "text": text })),
            None => chat.respond_error(&asked, "unknown request"),
        }
        chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
        chat.idle(Outcome::Completed);
        assert_eq!(chat.conversation.cost(), None);
    }
}

#[test]
fn what_to_write_next_is_told_after_an_answer() {
    let mut chat = open();
    let next = |text: &str| json!({ "type": "prompt_suggestion", "suggestion": text });
    let sent = chat.ask("Hello");
    // It belongs to an answer that others came after.
    chat.say(next("Too late"));
    chat.say(json!({ "type": "system", "subtype": "status", "status": "compacting" }));
    chat.until(|chat| chat.is_compacting());
    assert_eq!(chat.conversation.suggestion(), None);
    chat.say(json!({ "type": "system", "subtype": "status", "status": null }));
    chat.until(|chat| !chat.is_compacting());
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.say(next(" "));
    chat.say(next("Run the tests"));
    chat.until(|chat| chat.suggestion().is_some());
    let told = chat.conversation.suggestion().map(|text| text.as_str());
    assert_eq!(told, Some("Run the tests"));
    chat.ask("Something else");
    assert_eq!(chat.conversation.suggestion(), None);
}

#[test]
fn no_content_of_it_reaches_debug() {
    const MARKER: &str = "MARKER-0452";
    let mut store = Store::new();
    store.user("u0", "Before");
    store.text("a0", "It");
    store.user("u2", MARKER);
    let mut chat = store.open();
    chat.list();
    let action = chat.conversation.branch(None, Some(MARKER.into())).unwrap();
    let mut told = format!("{action:?}");
    chat.act(action);
    chat.until(|chat| chat.changing().is_none());
    let branched = chat.conversation.take_branched();
    told += &format!("{branched:?}");
    chat.take_back("u2", Scope::Both);
    chat.files(true, json!({ "canRewind": true, "filesChanged": [MARKER] }));
    chat.files(false, json!({ "canRewind": true }));
    chat.restart();
    chat.greet(json!({}));
    let rewound = chat.rewound();
    assert_eq!(text(&rewound.message), MARKER);
    told += &format!("{rewound:?} {:?} {:?}", chat.seen, chat.conversation);
    told += &format!(
        "{:?}",
        chat.conversation.typed(&format!("/branch {MARKER}"))
    );
    assert!(!told.contains(MARKER), "{told}");
}
