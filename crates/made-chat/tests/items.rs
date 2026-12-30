//! Order, growing text, late and repeated events, history and subagents.

mod common;

use common::*;
use made_chat::fake::FakeAgent;
use made_chat::*;

fn what(change: &Change) -> Vec<(&str, What)> {
    change
        .items
        .iter()
        .map(|item| (item.id.as_str(), item.what))
        .collect()
}

#[test]
fn items_keep_the_order_in_which_they_came() {
    let mut chat = Conversation::new();
    for id in ["a", "b", "c"] {
        let change = chat.apply(Event::Item(answer(id, id, ItemState::Done)));
        assert_eq!(what(&change), [(id, What::Added)]);
    }
    let change = chat.apply(Event::Item(answer("b", "other", ItemState::Done)));
    assert_eq!(what(&change), [("b", What::Replaced)]);
    assert_eq!(ids(&chat, None), ["a", "b", "c"]);
}

#[test]
fn appended_text_names_where_it_begins_and_keeps_the_revision() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(answer("a", "", ItemState::Running)));
    let revision = chat.item(&"a".into()).unwrap().revision();

    let mut frame = chat.apply(append("a", "Hello"));
    frame.merge(chat.apply(append("a", ", world")));
    assert_eq!(what(&frame), [("a", What::Appended { from: 0 })]);
    assert_eq!(text_of(&chat, "a"), "Hello, world");

    let end = chat.apply(Event::Item(answer("a", "Hello, world!", ItemState::Done)));
    assert_eq!(what(&end), [("a", What::Appended { from: 12 })]);
    assert_eq!(chat.item(&"a".into()).unwrap().revision(), revision);

    chat.apply(Event::Item(answer("a", "Other", ItemState::Done)));
    assert_ne!(chat.item(&"a".into()).unwrap().revision(), revision);
}

#[test]
fn an_end_without_text_keeps_what_was_received() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(answer("a", "Hello", ItemState::Running)));
    let change = chat.apply(Event::Item(answer("a", "", ItemState::Done)));
    assert_eq!(what(&change), [("a", What::State)]);
    assert_eq!(text_of(&chat, "a"), "Hello");
}

#[test]
fn late_and_repeated_events_change_nothing() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(answer("a", "Hello", ItemState::Done)));

    assert!(chat.apply(append("a", " again")).is_empty());
    assert!(chat.apply(append("unknown", "text")).is_empty());
    assert!(chat
        .apply(Event::Item(answer("a", "Hello", ItemState::Done)))
        .is_empty());
    assert!(chat
        .apply(Event::Item(answer("a", "Hel", ItemState::Running)))
        .is_empty());
    assert!(chat
        .apply(Event::ItemState {
            id: "a".into(),
            state: ItemState::Interrupted,
        })
        .is_empty());
    assert_eq!(text_of(&chat, "a"), "Hello");
    assert_eq!(chat.items(None).len(), 1);

    chat.apply(Event::Title("One".into()));
    assert!(chat.apply(Event::Title("One".into())).is_empty());
}

#[test]
fn a_tool_call_gets_output_and_a_later_version_without_output_keeps_it() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(command("t", ItemState::Running)));
    let change = chat.apply(append("t", "line\n"));
    assert_eq!(what(&change), [("t", What::Appended { from: 0 })]);

    let mut done = command("t", ItemState::Done);
    if let ItemKind::Tool(tool) = &mut done.kind {
        tool.exit_code = Some(0);
    }
    chat.apply(Event::Item(done));
    let item = chat.item(&"t".into()).unwrap();
    let ItemKind::Tool(tool) = &item.kind else {
        panic!("not a tool call");
    };
    assert_eq!(tool.output.head(), "line\n");
    assert_eq!(tool.exit_code, Some(0));
    assert_eq!(item.state, ItemState::Done);
}

#[test]
fn an_ended_connection_interrupts_and_a_new_one_goes_on() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(answer("a", "Hel", ItemState::Running)));
    chat.apply(Event::Activity(Activity::Working));

    let change = chat.apply(Event::Activity(Activity::Ended(Reason::Ended.into())));
    assert_eq!(what(&change), [("a", What::State)]);
    assert!(change.status);
    assert_eq!(
        chat.item(&"a".into()).unwrap().state,
        ItemState::Interrupted
    );
    assert_eq!(text_of(&chat, "a"), "Hel");

    chat.reopen();
    assert_eq!(*chat.activity(), Activity::Connecting);
    assert_eq!(chat.items(None).len(), 1, "it stays readable meanwhile");
    chat.apply(Event::Item(answer("a", "Hello", ItemState::Running)));
    assert_eq!(chat.item(&"a".into()).unwrap().state, ItemState::Running);
}

#[test]
fn history_replaces_the_list_and_older_items_go_before_it() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(answer("c", "c", ItemState::Done)));
    let revision = chat.item(&"c".into()).unwrap().revision();

    let change = chat.apply(Event::History {
        parent: None,
        items: vec![
            answer("c", "c", ItemState::Done),
            answer("d", "d", ItemState::Done),
        ],
        more: true,
    });
    assert_eq!(change.lists[0].what, ListWhat::Replaced);
    assert_eq!(chat.item(&"c".into()).unwrap().revision(), revision);
    assert_eq!(chat.older(None), Older::Yes);

    assert_eq!(
        chat.load_older(None),
        Some(Action::LoadOlder { parent: None })
    );
    assert_eq!(chat.load_older(None), None, "asked once");
    let change = chat.apply(Event::Older {
        parent: None,
        items: vec![
            answer("a", "a", ItemState::Done),
            answer("b", "b", ItemState::Done),
            answer("c", "c", ItemState::Done),
        ],
        more: false,
    });
    assert_eq!(change.lists[0].what, ListWhat::Older(2));
    assert_eq!(ids(&chat, None), ["a", "b", "c", "d"]);
    assert_eq!(chat.older(None), Older::No);

    // The index still finds items on both sides of the old beginning.
    chat.apply(Event::Item(answer("e", "e", ItemState::Done)));
    assert_eq!(text_of(&chat, "a"), "a");
    assert_eq!(text_of(&chat, "e"), "e");
}

/// A conversation without a title is named by how it began, not by a message
/// from its middle.
#[test]
fn the_first_message_is_known_only_with_all_before_it() {
    let asked = |id: &str| {
        let user = UserMessage {
            text: id.into(),
            ..UserMessage::default()
        };
        Item::new(id, ItemKind::User(user), ItemState::Done)
    };
    let page = |more: bool| Event::History {
        parent: None,
        items: vec![asked("middle")],
        more,
    };
    let mut chat = Conversation::new();
    chat.apply(page(true));
    assert_eq!(chat.first_prompt(), None);
    chat.apply(Event::Activity(Activity::Ended(Reason::Ended.into())));
    assert_eq!(chat.first_prompt(), None);
    chat.apply(page(false));
    assert_eq!(chat.first_prompt().unwrap().as_str(), "middle");
    chat.apply(Event::Activity(Activity::Ended(Reason::Ended.into())));
    assert_eq!(chat.first_prompt().unwrap().as_str(), "middle");
}

#[test]
fn unknown_content_stands_between_two_messages() {
    let mut chat = Chat::new(FakeAgent::silent());
    chat.agent
        .say(Event::Item(answer("a", "before", ItemState::Done)));
    let unknown = ItemKind::Unknown(Unknown {
        name: "hologram".into(),
    });
    chat.agent
        .say(Event::Item(Item::new("u", unknown, ItemState::Done)));
    chat.say(Event::Item(answer("b", "after", ItemState::Done)));

    assert_eq!(ids(&chat.conversation, None), ["a", "u", "b"]);
    assert_eq!(text_of(&chat.conversation, "a"), "before");
    assert_eq!(text_of(&chat.conversation, "b"), "after");
    let item = chat.conversation.item(&"u".into()).unwrap();
    assert!(matches!(&item.kind, ItemKind::Unknown(unknown) if &*unknown.name == "hologram"));
}

#[test]
fn a_subagent_has_its_own_list_and_ends_with_its_task() {
    let mut chat = Conversation::new();
    let task: TaskId = "task-1".into();
    let mut call = command("call", ItemState::Running);
    if let ItemKind::Tool(tool) = &mut call.kind {
        tool.task = Some(task.clone());
    }
    chat.apply(Event::Item(call));
    // A step may come before the task is named.
    chat.apply(Event::Item(
        answer("step", "s", ItemState::Running).of(task.clone()),
    ));
    chat.apply(Event::Task(Task::new(
        task.clone(),
        TaskKind::Subagent,
        "look around",
    )));
    assert_eq!(ids(&chat, None), ["call"]);
    assert_eq!(ids(&chat, Some(&task)), ["step"]);

    // The answer ends while the subagent goes on.
    chat.apply(Event::Activity(Activity::Idle(Outcome::Completed)));
    assert_eq!(chat.item(&"call".into()).unwrap().state, ItemState::Running);
    assert_eq!(chat.item(&"step".into()).unwrap().state, ItemState::Running);

    let mut done = Task::new(task.clone(), TaskKind::Subagent, "look around");
    done.state = TaskState::Done;
    done.result = Some("found".into());
    chat.apply(Event::Task(done));
    assert_eq!(chat.item(&"call".into()).unwrap().state, ItemState::Done);
    assert_eq!(chat.item(&"step".into()).unwrap().state, ItemState::Done);

    let late = Task::new(task.clone(), TaskKind::Subagent, "look around");
    assert!(chat.apply(Event::Task(late)).is_empty());
    assert_eq!(chat.task(&task).unwrap().state, TaskState::Done);
}

#[test]
fn a_background_command_shows_output_and_stops_only_where_the_agent_allows_it() {
    let mut chat = Conversation::new();
    let id: TaskId = "shell".into();
    let mut task = Task::new(id.clone(), TaskKind::Command("sleep 9".into()), "wait");
    chat.apply(Event::Task(task.clone()));
    assert_eq!(chat.stop_task(&id), None);

    chat.apply(Event::TaskOutput {
        id: id.clone(),
        text: "tick".into(),
    });
    task.can_stop = true;
    chat.apply(Event::Task(task));
    assert_eq!(chat.task(&id).unwrap().output.head(), "tick");
    assert_eq!(chat.stop_task(&id), Some(Action::StopTask(id.clone())));

    chat.apply(Event::Activity(Activity::Ended(Reason::Ended.into())));
    assert_eq!(chat.task(&id).unwrap().state, TaskState::Lost);
    assert_eq!(chat.stop_task(&id), None);
}

#[test]
fn what_happens_now_has_the_time_and_a_history_only_its_own() {
    let at = |seconds| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds));
    let answer = |id: &str, state| Item::new(id, ItemKind::Answer(AnswerText::default()), state);
    let mut chat = Conversation::new();
    chat.tell_time(at(10).unwrap());
    chat.apply(Event::History {
        parent: None,
        items: vec![
            answer("old", ItemState::Done),
            answer("told", ItemState::Done).at(at(3)),
        ],
        more: false,
    });
    chat.apply(Event::Activity(Activity::Working));
    chat.apply(Event::Item(answer("done", ItemState::Running)));
    chat.apply(Event::Item(answer("stopped", ItemState::Running)));
    chat.tell_time(at(20).unwrap());
    chat.apply(Event::Item(answer("done", ItemState::Done)));
    chat.tell_time(at(30).unwrap());
    // A repeated report does not make it later.
    chat.apply(Event::Item(answer("done", ItemState::Done)));
    chat.apply(Event::Activity(Activity::Idle(Outcome::Stopped)));
    let times: Vec<_> = chat.items(None).iter().map(|item| item.at).collect();
    assert_eq!(times, [None, at(3), at(20), at(30)]);
}

fn steps(id: &str, texts: &[&str]) -> Item {
    let step = |text: &&str| PlanStep {
        text: (*text).into(),
        state: StepState::Open,
    };
    let plan = Plan {
        text: Text::default(),
        steps: texts.iter().map(step).collect(),
    };
    Item::new(id, ItemKind::Plan(plan), ItemState::Done)
}

fn steps_of(chat: &Conversation, id: &str) -> usize {
    match &chat.item(&id.into()).unwrap().kind {
        ItemKind::Plan(plan) => plan.steps.len(),
        other => panic!("{other:?}"),
    }
}

/// Some agents tell the whole list again with every change.
#[test]
fn an_answer_has_one_task_list_which_later_ones_renew() {
    let user = |id: &str| {
        let message = UserMessage {
            text: "Go".into(),
            ..UserMessage::default()
        };
        Item::new(id, ItemKind::User(message), ItemState::Done)
    };
    let told = || {
        vec![
            user("u1"),
            steps("p1", &["a"]),
            answer("x", "x", ItemState::Done),
            steps("p2", &["a", "b"]),
            user("u2"),
            steps("p3", &["c"]),
        ]
    };
    let mut live = Conversation::new();
    for item in told() {
        live.apply(Event::Item(item));
    }
    let change = live.apply(Event::Item(steps("p4", &["c", "d", "e"])));
    assert_eq!(what(&change), [("p3", What::Replaced)]);
    assert_eq!(ids(&live, None), ["u1", "p1", "x", "u2", "p3"]);
    assert_eq!((steps_of(&live, "p1"), steps_of(&live, "p3")), (2, 3));

    let mut stored = Conversation::new();
    stored.apply(Event::History {
        parent: None,
        items: vec![user("u3")],
        more: true,
    });
    stored.load_older(None);
    stored.apply(Event::Older {
        parent: None,
        items: told(),
        more: false,
    });
    assert_eq!(ids(&stored, None), ["u1", "p1", "x", "u2", "p3", "u3"]);
    assert_eq!(steps_of(&stored, "p1"), 2);
}

#[test]
fn an_answer_that_two_pages_share_has_its_newest_task_list() {
    let mut chat = Conversation::new();
    chat.apply(Event::History {
        parent: None,
        items: vec![answer("y", "y", ItemState::Done), steps("p2", &["a", "b"])],
        more: true,
    });
    for (items, more) in [
        (
            vec![steps("p1", &["a"]), answer("x", "x", ItemState::Done)],
            true,
        ),
        (vec![steps("p0", &["z"])], false),
    ] {
        chat.load_older(None);
        chat.apply(Event::Older {
            parent: None,
            items,
            more,
        });
    }
    assert_eq!(ids(&chat, None), ["x", "y", "p2"]);
    assert_eq!(steps_of(&chat, "p2"), 2);
}

#[test]
fn a_task_list_goes_on_after_its_end_and_a_failed_call_leaves_it() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(steps("p1", &["a"])));
    let mut next = steps("p2", &["a", "b"]);
    next.state = ItemState::Running;
    chat.apply(Event::Item(next));
    assert_eq!(ids(&chat, None), ["p1"]);
    assert_eq!(steps_of(&chat, "p1"), 2);
    assert_eq!(chat.items(None)[0].state, ItemState::Running);
    chat.apply(Event::Item(Item::new(
        "p2",
        ItemKind::Tool(Box::new(Tool::new(ToolUse::Other("todos".into())))),
        ItemState::Failed,
    )));
    assert_eq!(ids(&chat, None), ["p1", "p2"]);
    assert_eq!(steps_of(&chat, "p1"), 2);
}
