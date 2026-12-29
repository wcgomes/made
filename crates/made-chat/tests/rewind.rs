//! Taking back, restoring and branching, as the view sees it for any agent.

mod common;

use std::time::Duration;

use common::*;
use made_chat::fake::FakeAgent;
use made_chat::*;

const COMMANDS: &[OwnCommand] = &[
    OwnCommand {
        function: Function::TakeBack,
        name: "rewind",
        aliases: &["undo"],
        takes_name: false,
    },
    OwnCommand {
        function: Function::Restore,
        name: "redo",
        aliases: &[],
        takes_name: false,
    },
    OwnCommand {
        function: Function::Branch,
        name: "branch",
        aliases: &[],
        takes_name: true,
    },
];

fn own() -> OwnFunctions {
    OwnFunctions {
        commands: COMMANDS,
        escape_twice: Some(EscapeTwice {
            within: Some(Duration::from_millis(800)),
        }),
        take_back: Some(TakingBack {
            chosen: true,
            files: FileRule::Chosen(Restored {
                loses_later_changes: true,
                loses_changes_meanwhile: false,
                not_covered: &[],
            }),
            restorable: true,
            returns_unsent: false,
            ends_commands: false,
        }),
        branch: Some(Branching {
            before_message: true,
        }),
        only_there: vec!["color".into(), "review".into()],
    }
}

fn chat_with(own: OwnFunctions) -> Chat {
    let mut chat = Chat::new(FakeAgent::new(|_| Ok(Vec::new())));
    chat.say(Event::Opened(Opened {
        conversation: Some("conversation-1".into()),
        version: None,
        capabilities: Capabilities {
            own,
            ..Capabilities::default()
        },
    }));
    chat.say(Event::Activity(Activity::Idle(Outcome::None)));
    chat
}

fn point(id: &str, scopes: &[Scope], can_branch: bool) -> Point {
    Point {
        id: id.into(),
        item: Some(id.into()),
        text: "words".into(),
        sent: None,
        scopes: scopes.to_vec(),
        can_branch,
    }
}

/// A conversation whose list of messages is open.
fn listed() -> Chat {
    let mut chat = chat_with(own());
    let action = chat.conversation.list_points().expect("may be listed");
    chat.send(action);
    assert_eq!(*chat.conversation.points(), Asked::Waiting);
    let points = Points {
        points: vec![
            point("first", &[Scope::Files], false),
            point("second", &[Scope::Both, Scope::Conversation], true),
        ],
        more: false,
    };
    assert!(chat.say(Event::Points(Ok(points))).rewind);
    chat
}

fn done() -> Rewound {
    Rewound {
        function: Function::TakeBack,
        conversation: Part::Changed,
        files: Part::NotAsked,
        changed: Vec::new(),
        skipped: 0,
        message: None,
        error: None,
    }
}

#[test]
fn a_command_of_the_interface_never_goes_out_as_a_message() {
    let mut chat = chat_with(own());
    chat.say(Event::Commands(vec![Command {
        id: "review".into(),
        kind: CommandKind::Command,
        name: "review".into(),
        description: "".into(),
        hint: None,
        aliases: vec!["rev".into()],
    }]));
    chat.say(Event::OnlyThere(vec!["hologram".into()]));
    let own = |function, name: Option<&str>| Typed::Own {
        function,
        name: name.map(Into::into),
    };
    for (text, typed) in [
        ("/rewind", own(Function::TakeBack, None)),
        (" /undo ", own(Function::TakeBack, None)),
        ("/branch", own(Function::Branch, None)),
        (
            "/branch  Other way",
            own(Function::Branch, Some("Other way")),
        ),
        ("/undo it", Typed::OnlyThere),
        ("/color red", Typed::OnlyThere),
        ("/hologram now", Typed::OnlyThere),
        // The agent offers it to the chat after all.
        ("/review", Typed::Message),
        ("/rev", Typed::Message),
        ("/undone", Typed::Message),
        ("undo", Typed::Message),
        ("see /undo", Typed::Message),
    ] {
        assert_eq!(chat.conversation.typed(text), typed, "{text}");
        let id = chat.conversation.enqueue(prompt(text));
        let action = chat.conversation.prompt_now(id).expect("may be sent");
        let before = chat.agent.taken().len();
        chat.send(action);
        let went = chat.agent.taken().len() > before;
        assert_eq!(went, typed == Typed::Message, "{text}");
        if went {
            chat.say(Event::PromptAccepted(id));
            chat.say(Event::Activity(Activity::Idle(Outcome::Completed)));
        } else {
            let error = Reason::NotAMessage.into();
            let queue = chat.conversation.queue();
            assert_eq!(*queue[0].state(), QueuedState::Refused(error));
            chat.conversation.remove_queued(id);
        }
    }
}

#[test]
fn restoring_is_offered_only_while_it_works() {
    let mut chat = chat_with(own());
    let names = |chat: &Chat| -> Vec<_> {
        chat.conversation
            .own_commands()
            .map(|own| own.name)
            .collect()
    };
    assert_eq!(names(&chat), ["rewind", "branch"]);
    assert_eq!(chat.conversation.restore(), None);
    assert!(chat.say(Event::Restorable(true)).rewind);
    assert_eq!(names(&chat), ["rewind", "redo", "branch"]);
    assert_eq!(chat.conversation.restore(), Some(Action::Restore));
    assert_eq!(chat.conversation.changing(), Some(Function::Restore));
}

#[test]
fn only_what_the_list_allows_can_be_asked_for() {
    let mut chat = listed();
    let conversation = &mut chat.conversation;
    let (first, second) = ("first".into(), "second".into());
    for (point, scope) in [
        (&first, Scope::Both),
        (&first, Scope::Conversation),
        (&second, Scope::Files),
        (&"unknown".into(), Scope::Both),
    ] {
        assert_eq!(conversation.take_back(point, scope), None);
    }
    assert_eq!(conversation.preview(&"unknown".into()), None);
    assert_eq!(conversation.branch(Some(&first), None), None);
    // This agent wants a message to be chosen.
    assert_eq!(conversation.take_back_last(), None);
    assert_eq!(conversation.changing(), None);

    let action = conversation.preview(&first).unwrap();
    assert_eq!(
        action,
        Action::Preview {
            point: first.clone()
        }
    );
    chat.send(action);
    // An answer about another message is not this one.
    for id in ["second", "first"] {
        assert_eq!(*chat.conversation.preview_of(&first), Asked::Waiting);
        chat.say(Event::Preview {
            point: id.into(),
            preview: Ok(Preview::default()),
        });
    }
    let here = Asked::Here(Preview::default());
    assert_eq!(*chat.conversation.preview_of(&first), here);
    assert_eq!(*chat.conversation.preview_of(&second), Asked::Not);

    let mut chat = chat_with(OwnFunctions::default());
    assert_eq!(chat.conversation.list_points(), None);
    assert_eq!(chat.conversation.take_back_last(), None);
    assert_eq!(chat.conversation.branch(None, None), None);
}

#[test]
fn nothing_else_happens_until_the_agent_said_what_it_did() {
    let mut chat = listed();
    chat.conversation.enqueue(prompt("next"));
    let action = chat.conversation.take_back(&"second".into(), Scope::Both);
    chat.send(action.unwrap());
    let conversation = &mut chat.conversation;
    assert_eq!(conversation.changing(), Some(Function::TakeBack));
    assert_eq!(conversation.next_prompt(), None);
    assert_eq!(conversation.list_points(), None);
    assert_eq!(conversation.branch(None, None), None);
    assert_eq!(conversation.take_rewound(), None);

    let change = chat.say(Event::Rewound(done()));
    assert!(change.rewind && change.status);
    assert_eq!(chat.conversation.changing(), None);
    // Its messages are others now.
    assert_eq!(*chat.conversation.points(), Asked::Not);
    assert_eq!(chat.conversation.take_rewound(), Some(done()));
    assert_eq!(chat.conversation.take_rewound(), None);
    assert!(chat.conversation.next_prompt().is_some());
}

#[test]
fn messages_wait_for_the_user_when_it_was_not_done() {
    let mut chat = listed();
    chat.conversation.enqueue(prompt("next"));
    let action = chat.conversation.take_back(&"second".into(), Scope::Both);
    chat.send(action.unwrap());
    let half = Rewound {
        conversation: Part::Unchanged,
        files: Part::Changed,
        error: Some(Reason::Refused.into()),
        ..done()
    };
    assert!(!half.is_complete());
    assert!(chat.say(Event::Rewound(half.clone())).queue);
    assert_eq!(chat.conversation.next_prompt(), None);
    assert_eq!(chat.conversation.take_rewound(), Some(half));
}

#[test]
fn a_loss_leaves_what_was_asked_for_unknown() {
    let end = |chat: &mut Chat| chat.say(Event::Activity(Activity::Ended(Reason::Ended.into())));
    let mut chat = listed();
    chat.say(Event::Restorable(true));
    let action = chat
        .conversation
        .take_back(&"second".into(), Scope::Conversation);
    chat.send(action.unwrap());
    assert!(end(&mut chat).rewind);
    let rewound = chat.conversation.take_rewound().unwrap();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unknown, Part::NotAsked)
    );
    assert!(!chat.conversation.can_restore());
    assert_eq!(*chat.conversation.points(), Asked::Not);

    let mut chat = listed();
    let action = chat.conversation.branch(None, None);
    chat.send(action.unwrap());
    end(&mut chat);
    assert!(chat.conversation.take_branched().unwrap().is_err());
}

#[test]
fn an_action_that_cannot_leave_changed_nothing() {
    let mut chat = listed();
    chat.connection = FakeAgent::new(|_| Err(Reason::Ended.into()))
        .open(
            open(),
            std::sync::mpsc::channel().0,
            std::sync::Arc::new(|_| {}),
        )
        .unwrap();
    let action = chat.conversation.take_back(&"second".into(), Scope::Both);
    chat.send(action.unwrap());
    let rewound = chat.conversation.take_rewound().unwrap();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unchanged, Part::Unchanged)
    );
    assert_eq!(chat.conversation.changing(), None);
}

#[test]
fn the_list_is_forgotten_when_the_agent_works() {
    let mut chat = listed();
    chat.say(Event::Activity(Activity::Working));
    assert_eq!(*chat.conversation.points(), Asked::Not);
    let action = chat.conversation.take_back(&"second".into(), Scope::Both);
    assert_eq!(action, None);
    // An answer that nobody waits for any more.
    assert!(!chat.say(Event::Points(Ok(Points::default()))).rewind);
    assert_eq!(*chat.conversation.points(), Asked::Not);
}

#[test]
fn the_context_in_use_is_what_the_agent_last_told() {
    let mut chat = chat_with(OwnFunctions::default());
    assert_eq!(chat.conversation.context(), None);
    let context = Some(ContextUse {
        used: 10,
        total: 100,
        parts: vec![ContextPart {
            name: "Messages".into(),
            tokens: 10,
        }],
        cache: None,
    });
    assert!(chat.say(Event::Context(context.clone())).context);
    assert!(!chat.say(Event::Context(context.clone())).context);
    assert_eq!(chat.conversation.context(), context.as_ref());
    assert!(chat.say(Event::Context(None)).context);
}

#[test]
fn the_cost_is_what_the_agent_last_told() {
    let mut chat = chat_with(OwnFunctions::default());
    assert_eq!(chat.conversation.cost(), None);
    let cost = Cost {
        millionths: 1_250_000,
        estimate: true,
    };
    assert!(chat.say(Event::Cost(cost)).context);
    assert!(!chat.say(Event::Cost(cost)).context);
    assert_eq!(chat.conversation.cost(), Some(cost));
}

#[test]
fn a_suggestion_goes_with_the_next_message() {
    let mut chat = chat_with(OwnFunctions::default());
    let next = |chat: &mut Chat| chat.say(Event::Suggestion("Run the tests".into())).status;
    assert!(next(&mut chat) && !next(&mut chat));
    let known = chat.conversation.suggestion().map(|text| text.as_str());
    assert_eq!(known, Some("Run the tests"));
    chat.say(Event::Activity(Activity::Working));
    assert_eq!(chat.conversation.suggestion(), None);

    // Only an agent at work shortens its conversation.
    assert!(chat.say(Event::Compacting(true)).status && chat.conversation.is_compacting());
    chat.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    assert!(!chat.conversation.is_compacting());

    assert!(next(&mut chat));
    chat.say(Event::History {
        parent: None,
        items: Vec::new(),
        more: false,
    });
    assert_eq!(chat.conversation.suggestion(), None);
}
