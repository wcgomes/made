//! A conversation that another view goes on with.

mod common;

use common::*;
use made_chat::*;

fn taken_over(chat: &Conversation) -> Conversation {
    let mut other = Conversation::taking_over();
    for event in chat.replay() {
        // As it travels.
        let event = serde_json::to_vec(&event).unwrap();
        other.apply(serde_json::from_slice(&event).unwrap());
    }
    other
}

#[test]
fn the_other_view_has_all_of_it_and_goes_on() {
    let mut chat = Conversation::new();
    let mut task = Task::new("t", TaskKind::Subagent, "Look");
    let mut step = answer("step", "Found", ItemState::Running);
    step.parent = Some("t".into());
    for event in [
        Event::Opened(Opened {
            conversation: Some("c".into()),
            version: None,
            capabilities: Capabilities {
                prompt_during_answer: true,
                ..Capabilities::default()
            },
        }),
        Event::Title("Build".into()),
        Event::History {
            parent: None,
            items: vec![answer("old", "Before", ItemState::Done)],
            more: true,
        },
        Event::Activity(Activity::Working),
        Event::Task(task.clone()),
        Event::Item(step),
        Event::Item(answer("now", "Hel", ItemState::Running)),
        Event::Request(permission("r", "make")),
        Event::Compacting(true),
    ] {
        chat.apply(event);
    }

    let mut other = taken_over(&chat);
    assert_eq!(other.id(), chat.id());
    assert_eq!(other.title(), chat.title());
    assert_eq!(other.capabilities(), chat.capabilities());
    assert_eq!(ids(&other, None), ["old", "now"]);
    assert_eq!(ids(&other, Some(&"t".into())), ["step"]);
    assert_eq!(other.older(None), Older::Yes);
    assert_eq!(other.tasks(), chat.tasks());
    assert_eq!(*other.activity(), Activity::Working);
    assert!(other.is_compacting() && other.needs_attention());

    // What the agent says next belongs to what is there.
    other.apply(append("now", "lo"));
    assert_eq!(text_of(&other, "now"), "Hello");
    task.state = TaskState::Done;
    other.apply(Event::Task(task));
    assert!(other.item(&"step".into()).unwrap().state.is_finished());
    let ticket = other.requests()[0].ticket();
    assert!(other.answer(ticket, choose("allow")).is_ok());
}

#[test]
fn what_a_view_elsewhere_did_is_known() {
    let mut view = Conversation::new();
    let mut chat = Conversation::new();
    for it in [&mut view, &mut chat] {
        it.apply(Event::Activity(Activity::Idle(Outcome::None)));
    }
    view.enqueue(prompt("one"));
    let sent = view.next_prompt().unwrap();
    chat.note_action(&sent);
    assert!(taken_over(&chat).is_working());
    let Action::Prompt { id, .. } = sent else {
        panic!("another action");
    };
    // The agent may begin with nothing more than this.
    chat.apply(Event::PromptAccepted(id));
    let mut other = taken_over(&chat);
    assert_eq!(*other.activity(), Activity::Working);
    assert_ne!(other.enqueue(prompt("two")), id);

    chat.apply(Event::Request(permission("r", "make")));
    chat.note_action(&Action::Answer {
        request: "r".into(),
        answer: choose("allow"),
    });
    assert!(!taken_over(&chat).needs_attention());
    chat.apply(Event::AnswerRefused {
        request: "r".into(),
        error: Reason::NotStarted.into(),
    });
    assert!(taken_over(&chat).needs_attention());
}

/// Nobody else has the text of a message that the agent refused after its view
/// was gone.
#[test]
fn a_message_that_the_agent_refuses_later_is_there_with_the_reason() {
    let mut chat = Conversation::new();
    chat.apply(Event::Task(Task::new("t", TaskKind::Subagent, "Look")));
    chat.apply(Event::Activity(Activity::Idle(Outcome::None)));
    let mut view = Conversation::new();
    view.enqueue(prompt("one"));
    view.apply(Event::Activity(Activity::Idle(Outcome::None)));
    let sent = view.next_prompt().unwrap();
    let Action::Prompt { id, prompt: text } = sent.clone() else {
        panic!("another action");
    };
    chat.note_action(&sent);
    let mut before = taken_over(&chat);
    let refused = Event::PromptRefused {
        prompt: id,
        error: Reason::NotStarted.into(),
    };
    before.apply(refused.clone());
    chat.apply(refused);
    for other in [before, taken_over(&chat)] {
        let [queued] = other.queue() else {
            panic!("{} messages", other.queue().len());
        };
        assert_eq!(*queued.prompt(), text);
        assert_eq!(
            *queued.state(),
            QueuedState::Refused(Reason::NotStarted.into())
        );
        assert!(!other.is_working());
    }

    chat.note_action(&Action::PromptTask {
        task: "t".into(),
        id,
        prompt: prompt("two"),
    });
    let other = taken_over(&chat);
    let task = "t".into();
    let told: Vec<_> = other.told(&task).collect();
    assert_eq!(told.len(), 1);
    assert_eq!(*told[0].state(), QueuedState::Sending);
}
