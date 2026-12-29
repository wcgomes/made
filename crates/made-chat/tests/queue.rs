//! Messages on their way, stopping, and what a hidden tab is woken for.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use made_chat::fake::FakeAgent;
use made_chat::*;

/// An agent that accepts every message and stops when it is told to.
fn willing() -> FakeAgent {
    FakeAgent::new(|action| {
        Ok(match action {
            Action::Prompt { id, prompt } => {
                let message = UserMessage {
                    text: prompt.text.clone(),
                    ..UserMessage::default()
                };
                let item = Item::new(
                    format!("user-{}", id.number()),
                    ItemKind::User(message),
                    ItemState::Done,
                );
                vec![
                    Event::Item(item),
                    Event::PromptAccepted(*id),
                    Event::Activity(Activity::Working),
                ]
            }
            Action::Stop => vec![Event::Activity(Activity::Idle(Outcome::Stopped))],
            _ => Vec::new(),
        })
    })
}

fn states(chat: &Chat) -> Vec<QueuedState> {
    chat.conversation
        .queue()
        .iter()
        .map(|queued| queued.state().clone())
        .collect()
}

#[test]
fn messages_go_one_by_one_as_answers_end() {
    let mut chat = Chat::new(willing());
    chat.conversation.enqueue(prompt("one"));
    chat.conversation.enqueue(prompt("two"));

    let action = chat.conversation.next_prompt().expect("the first message");
    assert!(chat.conversation.is_working(), "it is on its way");
    assert_eq!(chat.conversation.next_prompt(), None);
    chat.send(action);
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    assert_eq!(chat.conversation.next_prompt(), None);
    assert_eq!(states(&chat), [QueuedState::Waiting]);

    chat.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    let action = chat.conversation.next_prompt().expect("the second message");
    chat.send(action);
    assert!(chat.conversation.queue().is_empty());
    assert_eq!(ids(&chat.conversation, None), ["user-1", "user-2"]);
}

#[test]
fn stopping_keeps_the_received_part_and_holds_the_queue() {
    let mut chat = Chat::new(willing());
    chat.conversation.enqueue(prompt("one"));
    let action = chat.conversation.next_prompt().unwrap();
    chat.send(action);
    chat.say(Event::Item(answer("a", "", ItemState::Running)));
    chat.say(append("a", "The first half"));
    let waiting = chat.conversation.enqueue(prompt("two"));

    let stop = chat.conversation.stop().expect("it works");
    chat.send(stop);
    assert_eq!(chat.agent.taken().last(), Some(&Action::Stop));
    assert_eq!(text_of(&chat.conversation, "a"), "The first half");
    assert_eq!(
        chat.conversation.item(&"a".into()).unwrap().state,
        ItemState::Interrupted
    );
    assert!(!chat.conversation.is_working());
    assert_eq!(states(&chat), [QueuedState::Held]);
    assert_eq!(chat.conversation.next_prompt(), None);

    // A new message goes, the held one stays until the user decides.
    chat.conversation.enqueue(prompt("three"));
    let action = chat.conversation.next_prompt().unwrap();
    assert!(matches!(&action, Action::Prompt { prompt, .. } if &*prompt.text == "three"));
    chat.send(action);
    chat.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    assert_eq!(chat.conversation.next_prompt(), None);
    let action = chat.conversation.prompt_now(waiting).expect("sent by hand");
    chat.send(action);
    assert!(chat.conversation.queue().is_empty());
}

#[test]
fn an_answer_that_ends_just_before_the_stop_does_not_send_the_queue() {
    let mut chat = Chat::new(FakeAgent::silent());
    chat.say(Event::Activity(Activity::Working));
    chat.conversation.enqueue(prompt("two"));
    chat.agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    let stop = chat.conversation.stop().unwrap();
    chat.send(stop);
    assert_eq!(chat.conversation.next_prompt(), None);
}

#[test]
fn a_message_that_was_not_accepted_is_kept() {
    let mut chat = Chat::new(FakeAgent::new(|_| Err(Reason::Refused.into())));
    let id = chat.conversation.enqueue(prompt("one"));
    let action = chat.conversation.next_prompt().unwrap();
    assert!(chat.send(action).queue);
    assert_eq!(
        states(&chat),
        [QueuedState::Refused(Reason::Refused.into())]
    );
    assert_eq!(chat.conversation.next_prompt(), None);

    chat.conversation.release(id);
    assert!(chat.conversation.next_prompt().is_some());
    assert_eq!(
        chat.conversation.remove_queued(id),
        None,
        "it is on its way"
    );
    chat.say(Event::Activity(Activity::Ended(Reason::Ended.into())));
    assert_eq!(chat.conversation.remove_queued(id), Some(prompt("one")));
}

#[test]
fn a_message_during_an_answer_needs_an_agent_that_accepts_it() {
    let mut chat = Chat::new(willing());
    chat.say(Event::Activity(Activity::Working));
    let id = chat.conversation.enqueue(prompt("also this"));
    assert_eq!(chat.conversation.prompt_now(id), None);

    chat.say(Event::Opened(Opened {
        conversation: None,
        version: None,
        capabilities: Capabilities {
            images: None,
            prompt_during_answer: true,
            own: made_chat::OwnFunctions::default(),
        },
    }));
    assert_eq!(chat.conversation.id(), Some(&"conversation-1".into()));
    let action = chat.conversation.prompt_now(id).expect("accepted now");
    chat.send(action);
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    assert!(chat.conversation.queue().is_empty());
}

#[test]
fn a_hidden_tab_is_woken_for_its_status_and_not_for_text() {
    let mut chat = Chat::new(FakeAgent::silent());
    let before = chat.status_wakes.load(Ordering::SeqCst);
    chat.say(Event::Item(answer("a", "", ItemState::Running)));
    chat.say(append("a", "text"));
    assert_eq!(chat.status_wakes.load(Ordering::SeqCst), before);
    chat.say(Event::Request(permission("r", "make")));
    assert_eq!(chat.status_wakes.load(Ordering::SeqCst), before + 1);
}

#[test]
fn closing_answers_no_request_and_reports_nothing_more() {
    let mut chat = Chat::new(FakeAgent::silent());
    chat.say(Event::Request(permission("r", "make")));
    let agent = chat.agent.clone();
    chat.connection.close(Duration::from_secs(1));
    agent.say(append("a", "late"));
    assert!(agent.taken().is_empty());
    assert!(chat.events.try_recv().is_err());
}

#[test]
fn a_message_to_a_subagent_waits_for_nobody() {
    let refuses = |action: &Action| match action {
        Action::PromptTask { id, prompt, .. } if prompt.text.as_str() == "bad" => {
            Ok(vec![Event::PromptRefused {
                prompt: *id,
                error: Reason::Refused.into(),
            }])
        }
        Action::PromptTask { id, .. } => Ok(vec![Event::PromptAccepted(*id)]),
        _ => Ok(Vec::new()),
    };
    let mut chat = Chat::new(FakeAgent::new(refuses));
    let task = TaskId::from("a");
    let mut known = Task::new("a", TaskKind::Subagent, "Look");
    chat.say(Event::Task(known.clone()));
    assert_eq!(chat.conversation.tell(&task, prompt("no")), None);
    known.takes_messages = true;
    chat.say(Event::Task(known.clone()));
    chat.say(Event::Activity(Activity::Working));
    chat.conversation.enqueue(prompt("later"));

    let action = chat.conversation.tell(&task, prompt("good")).unwrap();
    assert_eq!(chat.conversation.told(&task).count(), 1);
    assert_eq!(chat.conversation.told(&"b".into()).count(), 0);
    chat.send(action);
    assert_eq!(chat.conversation.told(&task).count(), 0);
    assert_eq!(states(&chat), [QueuedState::Waiting], "the main one waits");

    let action = chat.conversation.tell(&task, prompt("bad")).unwrap();
    chat.send(action);
    let told = |chat: &Chat| chat.conversation.told(&task).next().map(Queued::id);
    let id = told(&chat).unwrap();
    assert_eq!(states(&chat), [QueuedState::Waiting], "nothing is held");
    // It can go once more, while the subagent takes any.
    let again = chat.conversation.prompt_now(id).unwrap();
    assert!(matches!(again, Action::PromptTask { .. }));
    assert_eq!(chat.conversation.remove_queued(id), None, "on its way");
    chat.send(again);
    known.takes_messages = false;
    chat.say(Event::Task(known));
    assert_eq!(chat.conversation.prompt_now(id), None);
    let prompt = chat.conversation.remove_queued(id).unwrap();
    assert_eq!(prompt.text.as_str(), "bad");
    assert_eq!(told(&chat), None);
}
