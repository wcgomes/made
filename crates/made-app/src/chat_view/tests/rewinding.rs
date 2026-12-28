//! Taking back messages, bringing them back and branching, each as one of the
//! agents has it (CV-16).

use made_chat::{
    Branching, ChatError, EscapeTwice, FileRule, Function, NotCovered, OwnCommand, OwnFunctions,
    Part, Point, Points, Preview, Reason, Restored, Rewound, Scope, TakingBack,
};

use super::*;

const fn command(function: Function, name: &'static str) -> OwnCommand {
    OwnCommand {
        function,
        name,
        aliases: &[],
        takes_name: false,
    }
}

const CLAUDE: [OwnCommand; 2] = [
    OwnCommand {
        aliases: &["checkpoint", "undo"],
        ..command(Function::TakeBack, "rewind")
    },
    OwnCommand {
        takes_name: true,
        ..command(Function::Branch, "branch")
    },
];
const OPENCODE: [OwnCommand; 3] = [
    command(Function::TakeBack, "undo"),
    command(Function::Restore, "redo"),
    command(Function::Branch, "fork"),
];
const CODEX: [OwnCommand; 1] = [command(Function::Branch, "fork")];

/// An agent that asks which files go back too.
pub(super) fn claude() -> OwnFunctions {
    OwnFunctions {
        commands: &CLAUDE,
        escape_twice: Some(EscapeTwice { within: None }),
        take_back: Some(TakingBack {
            chosen: true,
            files: FileRule::Chosen(Restored {
                loses_later_changes: true,
                loses_changes_meanwhile: false,
                not_covered: &[NotCovered::Commands, NotCovered::Subagents],
            }),
            restorable: false,
            returns_unsent: true,
            ends_commands: true,
        }),
        branch: Some(Branching {
            before_message: false,
        }),
        only_there: vec!["fork".into()],
    }
}

/// One that takes back at once and can bring it back.
pub(super) fn opencode() -> OwnFunctions {
    OwnFunctions {
        commands: &OPENCODE,
        escape_twice: Some(EscapeTwice { within: None }),
        take_back: Some(TakingBack {
            chosen: false,
            files: FileRule::Always(Restored {
                loses_later_changes: false,
                loses_changes_meanwhile: true,
                not_covered: &[NotCovered::OutsideGit, NotCovered::Ignored],
            }),
            restorable: true,
            returns_unsent: false,
            ends_commands: false,
        }),
        branch: Some(Branching {
            before_message: true,
        }),
        only_there: Vec::new(),
    }
}

/// One that never touches files and has only the key.
pub(super) fn codex() -> OwnFunctions {
    OwnFunctions {
        commands: &CODEX,
        escape_twice: Some(EscapeTwice { within: None }),
        take_back: Some(TakingBack {
            chosen: true,
            files: FileRule::Stay,
            restorable: false,
            returns_unsent: false,
            ends_commands: true,
        }),
        branch: Some(Branching {
            before_message: false,
        }),
        only_there: Vec::new(),
    }
}

/// Lets the agent of `bench` have these functions.
pub(super) fn give(bench: &mut Bench, own: OwnFunctions) {
    bench.say(Event::Opened(Opened {
        conversation: None,
        version: None,
        capabilities: Capabilities {
            own,
            ..capabilities()
        },
    }));
    bench.say(Event::Activity(Activity::Idle(Outcome::None)));
}

pub(super) fn with_own(own: OwnFunctions) -> Bench {
    let mut bench = Bench::with(vec![
        user("u1", "Read the parser"),
        answer("a1", "Done.", ItemState::Done),
        user("u2", "Fix the last block"),
        answer("a2", "Fixed.", ItemState::Done),
        user("u3", "Rename the module"),
        answer("a3", "Renamed.", ItemState::Done),
    ]);
    give(&mut bench, own);
    bench.enter();
    bench
}

pub(super) fn points(scopes: [&[Scope]; 3]) -> Event {
    let texts = ["Read the parser", "Fix the last block", "Rename the module"];
    let points = texts.iter().zip(scopes).enumerate();
    let points = points.map(|(index, (text, scopes))| Point {
        id: format!("p{}", index + 1).into(),
        item: None,
        text: (*text).into(),
        sent: None,
        scopes: scopes.to_vec(),
        can_branch: true,
    });
    Event::Points(Ok(Points {
        points: points.collect(),
        more: false,
    }))
}

pub(super) const ALL: &[Scope] = &[Scope::Both, Scope::Conversation, Scope::Files];

pub(super) fn preview(point: &str, files: &[&str]) -> Event {
    Event::Preview {
        point: point.into(),
        preview: Ok(Preview {
            files: Some(files.iter().map(|file| (*file).into()).collect()),
            lines: Some((12, 4)),
            refused: None,
        }),
    }
}

pub(super) fn rewound(function: Function, text: &str) -> Rewound {
    Rewound {
        function,
        conversation: Part::Changed,
        files: Part::Changed,
        changed: vec!["src/parser.rs".into(), "src/view.rs".into()],
        skipped: 0,
        message: Some(UserMessage {
            text: text.into(),
            ..UserMessage::default()
        }),
        error: None,
    }
}

pub(super) fn run(bench: &mut Bench, text: &str) {
    bench.write(text);
    bench.key(Key::Escape);
    bench.key(Key::Enter);
    bench.frames(3);
}

fn back(point: &str, scope: Scope) -> Action {
    Action::TakeBack {
        point: Some(point.into()),
        scope,
    }
}

const LAST: Action = Action::TakeBack {
    point: None,
    scope: Scope::Both,
};

#[test]
fn files_that_the_agent_did_not_put_back_are_told() {
    let mut bench = with_own(opencode());
    run(&mut bench, "/undo");
    let mut nothing = rewound(Function::TakeBack, "Rename the module");
    nothing.files = Part::Unchanged;
    nothing.changed.clear();
    bench.say(Event::Rewound(nothing));
    bench.frames(3);
    assert!(bench.has("No file was put back. The agent never puts back files outside"));
    assert!(bench.has("Git project"));
}

/// *Take back with files*.
#[test]
fn files_go_back_only_after_the_user_read_what_happens() {
    let mut bench = with_own(claude());
    bench.write("/undo");
    bench.frames(2);
    assert!(bench.has("/undo") && bench.has("Go back to before one of your messages"));
    // One Enter is enough for a command that is written whole.
    bench.key(Key::Enter);
    bench.frames(3);
    assert_eq!(bench.taken(), [Action::ListPoints]);
    assert!(!bench.view.has_draft());
    assert!(bench.has("Looking for the messages"));
    bench.say(points([ALL; 3]));
    bench.frames(3);
    assert!(bench.has("Go back to a message") && bench.has("Fix the last block"));

    // The last message is marked; the keyboard goes up to the one before.
    bench.key(Key::ArrowUp);
    bench.key(Key::Enter);
    bench.frames(3);
    let asked = Action::Preview { point: "p2".into() };
    assert_eq!(bench.taken().last(), Some(&asked));
    assert!(bench.has("Finding out what happens to files"));
    bench.wait(2.0);
    bench.press("Conversation and files");
    assert_eq!(bench.taken().len(), 2, "not before it is known");

    bench.say(preview(
        "p2",
        &["/work/project/src/parser.rs", "/etc/hosts"],
    ));
    bench.frames(2);
    bench.press("Conversation and files");
    assert_eq!(bench.taken().len(), 2, "not as soon as it shows");
    for told in [
        "2 files go back to how they were",
        "src/parser.rs",
        "/etc/hosts",
        "is lost for good",
        "Not put back: what commands changed and what subagents changed",
        "with the one after it",
        "Only the conversation",
        "Only the files",
    ] {
        assert!(bench.has(told), "{told}");
    }
    bench.wait(0.6);
    bench.press("Conversation and files");
    assert_eq!(bench.taken().last(), Some(&back("p2", Scope::Both)));
    bench.frames(2);
    assert!(bench.has("Taking back"));

    // What was written meanwhile stays.
    bench.write("Then test it");
    bench.say(Event::Rewound(rewound(
        Function::TakeBack,
        "Fix the last block",
    )));
    bench.frames(3);
    assert!(bench.has("2 files were put back: parser.rs, view.rs."));
    let (text, _) = bench.view.draft();
    assert_eq!(text, "Fix the last block\nThen test it");
    assert!(bench.writes());
    bench.assert_idle_beside_the_cursor();
}

#[test]
fn a_scope_shows_only_where_the_agent_offers_it() {
    let mut bench = with_own(claude());
    run(&mut bench, "/rewind");
    bench.say(points([&[Scope::Files], ALL, ALL]));
    bench.frames(3);
    assert!(bench.has("Only files go back: nothing comes before the first message"));
    bench.key(Key::Home);
    bench.key(Key::Enter);
    bench.say(preview("p1", &["a.rs"]));
    bench.frames(3);
    assert!(bench.has("Take back") && !bench.has("Only the"));
    assert!(bench.has("The conversation stays as it is"));
    assert!(!bench.has("leaves the conversation"));
    // Without the files there is nothing left to choose.
    bench.say(Event::Preview {
        point: "p1".into(),
        preview: Ok(Preview {
            refused: Some(ChatError::with_detail(Reason::Refused, "No copy was kept")),
            ..Preview::default()
        }),
    });
    bench.frames(3);
    assert!(bench.has("cannot be put back here. No copy was kept"));
    assert!(bench.control("Take back").is_none());

    // Messages from before a compaction.
    let mut bench = with_own(claude());
    run(&mut bench, "/rewind");
    bench.say(points([&[Scope::Files], &[Scope::Files], ALL]));
    bench.frames(3);
    let told = "Only files go back: the conversation was compacted after it";
    let rows = bench.texts.iter().filter(|text| text.text == told);
    assert_eq!(rows.count(), 2);
}

/// *Files stay*.
#[test]
fn an_agent_that_leaves_files_alone_says_so() {
    let mut bench = with_own(codex());
    bench.key(Key::Escape);
    bench.frames(2);
    assert!(bench.has("Press Escape again"));
    bench.assert_idle_beside_the_cursor();
    bench.key(Key::Escape);
    bench.frames(2);
    assert_eq!(bench.taken(), [Action::ListPoints]);
    bench.say(points([&[Scope::Conversation]; 3]));
    bench.frames(3);
    bench.key(Key::Enter);
    bench.settle();
    assert_eq!(bench.taken(), [Action::ListPoints], "nothing to ask for");
    assert!(bench.has("Your files stay as they are."));
    assert!(bench.has("The messages cannot be brought back."));
    bench.wait(0.6);
    // With the keyboard alone.
    bench.key(Key::Tab);
    assert_eq!(bench.focused_name(), "Take back");
    bench.key(Key::Enter);
    let taken = bench.taken();
    assert_eq!(taken.last(), Some(&back("p3", Scope::Conversation)));
}

/// *Undo and redo*.
#[test]
fn what_is_taken_back_at_once_can_be_brought_back_in_sight() {
    let mut bench = with_own(opencode());
    assert!(!bench.has("Bring back"));
    run(&mut bench, "/undo");
    assert_eq!(bench.taken(), [LAST], "nothing can be lost yet");
    bench.say(Event::Rewound(rewound(
        Function::TakeBack,
        "Rename the module",
    )));
    bench.say(Event::Restorable(true));
    bench.frames(3);
    assert_eq!(bench.view.draft().0, "Rename the module");
    assert!(bench.has("Taken back") && bench.has("/redo"));
    assert!(bench.control("Close this note").is_none());
    bench.assert_idle_beside_the_cursor();
    // It stays while the user writes something else.
    bench.write("!");
    bench.frames(3);
    bench.press("Bring back");
    bench.frames(2);
    // What was changed by hand meanwhile would be lost.
    assert_eq!(bench.taken().len(), 1);
    assert!(bench.has("Bring the messages back?") && bench.has("is lost for good"));
    bench.wait(0.6);
    bench.key(Key::Tab);
    assert_eq!(bench.focused_name(), "Bring back");
    bench.key(Key::Enter);
    assert_eq!(bench.taken().last(), Some(&Action::Restore));
    bench.say(Event::Rewound(rewound(
        Function::Restore,
        "Rename the module",
    )));
    bench.say(Event::Restorable(false));
    bench.frames(3);
    assert!(bench.has("Brought back"));
    let (text, _) = bench.view.draft();
    assert_eq!(text, "Rename the module!", "what the user changed stays");
}

#[test]
fn taking_back_more_asks_when_changes_can_be_lost() {
    let mut bench = with_own(opencode());
    bench.say(Event::Restorable(true));
    run(&mut bench, "/undo");
    assert!(bench.taken().is_empty());
    assert!(bench.has("Take back one more message?"));
    bench.press("Take back");
    assert!(bench.taken().is_empty(), "not as soon as it shows");
    bench.key(Key::Escape);
    bench.frames(3);
    assert!(!bench.has("one more message") && bench.writes());
    assert!(bench.taken().is_empty());
    run(&mut bench, "/undo");
    bench.wait(0.6);
    bench.press("Take back");
    assert_eq!(bench.taken(), [LAST]);
}

/// The key lets the user choose where the command would act at once.
#[test]
fn escape_twice_opens_the_list_where_the_command_acts_at_once() {
    let mut bench = with_own(opencode());
    let choose = |bench: &mut Bench| {
        bench.key(Key::Escape);
        bench.key(Key::Escape);
        bench.frames(3);
        assert_eq!(bench.taken().last(), Some(&Action::ListPoints));
        bench.say(points([&[Scope::Both]; 3]));
        bench.frames(3);
        bench.key(Key::ArrowUp);
        bench.key(Key::Enter);
        bench.frames(3);
        let asked = Action::Preview { point: "p2".into() };
        assert_eq!(bench.taken().last(), Some(&asked));
        bench.say(Event::Preview {
            point: "p2".into(),
            preview: Ok(Preview::default()),
        });
        bench.frames(3);
        assert!(bench.has("It does not say which."));
        assert!(bench.has("It can be brought back until the next message."));
    };
    choose(&mut bench);
    assert!(!bench.has("lost for good"));
    bench.wait(0.6);
    bench.press("Take back");
    assert_eq!(bench.taken().last(), Some(&back("p2", Scope::Both)));
    bench.say(Event::Rewound(rewound(Function::TakeBack, "")));
    bench.say(Event::Restorable(true));
    bench.frames(3);

    // Once something is taken back, going further can lose changes.
    bench.view = Default::default();
    bench.enter();
    choose(&mut bench);
    assert!(bench.has("since messages were taken back is lost for good"));
}

/// Something over the chat has the keys, and the list does not wait below it.
#[test]
fn the_list_closes_when_something_covers_the_chat() {
    let mut bench = with_own(codex());
    bench.key(Key::Escape);
    bench.key(Key::Escape);
    bench.say(points([&[Scope::Conversation]; 3]));
    bench.frames(3);
    assert!(bench.has("Go back to a message"));
    bench.active = false;
    bench.frames(1);
    bench.key(Key::Enter);
    bench.frames(2);
    assert!(!bench.has("Go back to"));
    assert_eq!(bench.taken(), [Action::ListPoints]);
}

/// Where only the terminal takes back, the key says so like the command.
#[test]
fn escape_twice_offers_the_terminal_where_only_that_takes_back() {
    let mut bench = with_own(OwnFunctions {
        escape_twice: Some(EscapeTwice { within: None }),
        only_there: vec!["rewind".into(), "undo".into()],
        ..OwnFunctions::default()
    });
    bench.key(Key::Escape);
    bench.frames(2);
    assert!(bench.has("Escape again to see how"));
    assert!(!bench.has("works only in the terminal"));
    bench.key(Key::Escape);
    bench.frames(3);
    assert!(bench.taken().is_empty());
    assert!(bench.has("/rewind works only in the terminal"));
    bench.press("Use terminal");
    assert_eq!(bench.intents.last(), Some(&ChatIntent::UseTerminal));
}

#[test]
fn a_message_that_is_in_the_conversation_again_leaves_the_field() {
    let mut bench = with_own(opencode());
    bench.say(Event::Restorable(true));
    bench.frames(3);
    assert!(bench.has("Messages are taken back"));
    bench.view.insert_text("Rename the module");
    bench.frames(2);
    let restored = rewound(Function::Restore, "Rename the module");
    bench.view.rewound(restored, &bench.chat);
    bench.frames(3);
    assert!(!bench.view.has_draft());
}

/// *Nothing invented*.
#[test]
fn nothing_is_offered_that_the_agent_does_not_have() {
    let mut bench = with_own(codex());
    bench.write("/undo");
    bench.frames(3);
    assert!(bench.has("No command matches"));
    bench.key(Key::Escape);
    bench.key(Key::Enter);
    let sent = bench.intents.iter();
    let sent = sent.filter(|intent| matches!(intent, ChatIntent::Send(_)));
    assert_eq!(sent.count(), 1, "it is a message like any other");

    // An agent that takes nothing back.
    let mut bench = with_own(OwnFunctions::default());
    bench.key(Key::Escape);
    bench.key(Key::Escape);
    bench.frames(3);
    assert!(bench.taken().is_empty() && !bench.has("Escape again"));
}

#[test]
fn escape_counts_twice_only_when_nothing_else_is_done() {
    let mut own = codex();
    own.escape_twice = Some(EscapeTwice {
        within: Some(Duration::from_millis(800)),
    });
    let mut bench = with_own(own);
    // Too late, which the line above the field also shows.
    bench.key(Key::Escape);
    bench.frames(2);
    assert!(bench.delay < Duration::from_secs(1));
    bench.wait(1.0);
    bench.frames(2);
    assert!(!bench.has("Escape again"));
    bench.key(Key::Escape);
    assert!(bench.taken().is_empty());
    // With something else in between, or with text in the field.
    bench.key(Key::ArrowLeft);
    bench.key(Key::Escape);
    assert!(bench.taken().is_empty());
    bench.write("a");
    bench.key(Key::Escape);
    bench.key(Key::Escape);
    assert!(bench.taken().is_empty());
    bench.key(Key::Backspace);
    // The one that stops an answer is not the first of two.
    bench.say(Event::Activity(Activity::Working));
    bench.key(Key::Escape);
    bench.say(Event::Activity(Activity::Idle(Outcome::Stopped)));
    bench.key(Key::Escape);
    assert_eq!(bench.taken(), [Action::Stop]);
    bench.key(Key::Escape);
    assert_eq!(bench.taken().last(), Some(&Action::ListPoints));
}

/// *Only in the terminal*.
#[test]
fn a_command_of_the_terminal_offers_the_terminal() {
    let mut bench = with_own(OwnFunctions {
        only_there: vec!["rewind".into(), "undo".into()],
        ..OwnFunctions::default()
    });
    bench.write("/rewind");
    bench.frames(2);
    let words = |bench: &Bench| bench.has("No command");
    assert!(words(&bench), "the list is open");
    bench.key(Key::Enter);
    bench.frames(2);
    assert!(!words(&bench), "it would cover the note");
    assert!(bench.taken().is_empty(), "nothing reaches the model");
    assert!(bench.has("/rewind works only in the terminal"));
    assert_eq!(bench.view.draft().0, "/rewind", "the text stays");
    bench.press("Use terminal");
    assert_eq!(bench.intents.last(), Some(&ChatIntent::UseTerminal));
    bench.view.leave();
    bench.frames(2);
    assert!(!bench.has("/rewind works only in the terminal"));
}

/// *Branch*, as far as this tab has a part in it.
#[test]
fn a_branch_begins_where_the_user_chooses() {
    let mut bench = with_own(claude());
    run(&mut bench, "/branch another way");
    let made = Action::Branch {
        before: None,
        name: Some("another way".into()),
    };
    assert_eq!(bench.taken(), [made]);
    assert!(bench.has("Making a copy"));

    let mut bench = with_own(opencode());
    run(&mut bench, "/fork");
    bench.say(points([&[Scope::Both]; 3]));
    bench.frames(3);
    assert!(bench.has("All of the conversation"));
    bench.key(Key::ArrowUp);
    bench.key(Key::Enter);
    let made = Action::Branch {
        before: Some("p3".into()),
        name: None,
    };
    assert_eq!(bench.taken().last(), Some(&made));
    let busy = ChatError::with_detail(Reason::Refused, "The service is busy");
    bench.view.branch_failed(&busy);
    bench.say(Event::Branched(Err(busy)));
    bench.frames(3);
    assert!(bench.has("There is no branch") && bench.has("The service is busy"));
}

#[test]
fn an_agent_that_works_takes_nothing_back() {
    let mut bench = with_own(claude());
    bench.say(Event::Activity(Activity::Working));
    bench.write("/rewind ");
    bench.key(Key::Enter);
    bench.frames(3);
    assert!(bench.taken().is_empty());
    assert!(bench.has("when the agent has finished"));
    assert_eq!(bench.view.draft().0, "/rewind ");
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.key(Key::Enter);
    bench.say(points([ALL; 3]));
    bench.frames(3);
    assert!(bench.has("Go back to a message"));
    // Work that begins elsewhere closes the list.
    bench.say(Event::Activity(Activity::Working));
    bench.frames(3);
    assert!(!bench.has("Go back to a message"));
}

#[test]
fn escape_goes_one_step_back_and_changes_nothing() {
    let mut bench = with_own(claude());
    run(&mut bench, "/rewind");
    bench.say(points([ALL; 3]));
    bench.frames(3);
    bench.assert_idle_beside_the_cursor();
    bench.key(Key::Enter);
    bench.say(preview("p3", &[]));
    bench.frames(3);
    assert!(bench.has("No file would change."));
    bench.key(Key::Escape);
    bench.frames(3);
    assert!(bench.has("Go back to a message"));
    bench.key(Key::Escape);
    bench.frames(3);
    assert!(!bench.has("Go back to a message") && bench.writes());
    let asked = Action::Preview { point: "p3".into() };
    assert_eq!(bench.taken(), [Action::ListPoints, asked]);
}

#[test]
fn a_part_that_failed_is_told_beside_the_one_that_was_done() {
    let mut bench = with_own(claude());
    let halfway = ChatError::with_detail(Reason::Refused, "It stopped halfway");
    let rewound = Rewound {
        files: Part::Unknown,
        changed: Vec::new(),
        skipped: 2,
        error: Some(halfway),
        ..rewound(Function::TakeBack, "Again")
    };
    bench.view.rewound(rewound, &bench.chat);
    bench.frames(3);
    for told in [
        "Only a part of it is known to be done",
        "It stopped halfway",
        "is in the field below",
        "did not say which files changed",
        "2 files were left as they are",
    ] {
        assert!(bench.has(told), "{told}");
    }
    bench.press("Close this note");
    assert!(!bench.has("Only a part"));
}
