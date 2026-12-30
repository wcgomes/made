//! Whom a message goes to while a subagent or a command is open (CV-09), and
//! how much of a long task shows.

use super::*;
use made_chat::{Task, TaskKind};

const AGENT: &str = "Subagent: researcher, Look around";

fn task(takes: bool) -> Task {
    let mut task = Task::new("t1", TaskKind::Subagent, "Look around");
    task.name = Some("researcher".into());
    task.takes_messages = takes;
    task
}

fn opened(task: Task) -> Bench {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.enter();
    bench.write("for later");
    let name = match task.kind {
        TaskKind::Subagent => AGENT,
        TaskKind::Command(_) => "Command: Server",
    };
    bench.say(Event::Task(task));
    bench.settle();
    bench.press(name);
    bench.settle();
    bench
}

fn told(bench: &Bench) -> Vec<String> {
    let taken = bench.taken().into_iter();
    let told = taken.filter_map(|action| match action {
        Action::PromptTask { task, prompt, .. } => {
            Some(format!("{task:?} {}", prompt.text.as_str()))
        }
        Action::Prompt { prompt, .. } => Some(format!("main {}", prompt.text.as_str())),
        _ => None,
    });
    told.collect()
}

#[test]
fn nobody_is_written_to_where_no_message_arrives() {
    let command = Task::new("t2", TaskKind::Command("serve".into()), "Server");
    for task in [task(false), command] {
        let mut bench = opened(task);
        assert!(bench.control("Send").is_none());
        assert!(bench.control("Add images or files").is_none());
        bench.write("lost");
        bench.key(Key::Enter);
        assert_eq!(told(&bench), Vec::<String>::new());

        bench.key(Key::Escape);
        bench.settle();
        assert!(bench.control("Send").is_some());
        assert_eq!(bench.view.draft().0, "for later");
        assert!(bench.writes(), "the keyboard is in the field again");
    }
}

#[test]
fn what_comes_from_outside_brings_the_conversation_back() {
    let mut bench = opened(task(false));
    bench.view.insert_text(" and this");
    bench.settle();
    assert!(bench.control("Back to the conversation").is_none());
    assert_eq!(bench.view.draft().0, "for later and this");
}

#[test]
fn a_subagent_that_takes_messages_has_a_field_of_its_own() {
    let mut bench = opened(task(true));
    bench.say(Event::Activity(Activity::Working));
    bench.settle();
    assert!(bench.has("Message researcher"));
    assert!(bench.control("Send to researcher").is_some());
    assert!(bench.control("Stop the answer").is_none());
    assert!(bench.writes());
    // A command is one of the main agent only.
    bench.write("/compact");
    bench.key(Key::Enter);
    let sent = told(&bench);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("/compact") && !sent[0].starts_with("main"));
    assert!(bench.control("Back to the conversation").is_some());

    bench.key(Key::Escape);
    bench.settle();
    assert_eq!(bench.view.draft().0, "for later");
    assert_eq!(told(&bench).len(), 1, "the main draft went nowhere");
}

#[test]
fn a_stoppable_subagent_that_takes_messages_stops_from_its_composer() {
    let mut running = task(true);
    running.can_stop = true;
    let stop = Action::StopTask("t1".into());
    let mut bench = opened(running);
    bench.settle();
    assert!(!bench.has("Stop it?"), "the header no longer stops it");
    let stop_control = bench.control("Stop researcher").expect("stop in composer");
    assert!(stop_control.rect.center().y > bench.size.y / 2.0);
    assert!(bench.control("Send to researcher").is_none());
    bench.press("Stop researcher");
    assert!(bench.taken().contains(&stop));
    // With something written, both controls sit together at the end.
    let mut running = task(true);
    running.can_stop = true;
    let mut bench = opened(running);
    bench.write("Look there");
    bench.settle();
    let send = bench.control("Send to researcher").unwrap().rect;
    let stop = bench.control("Stop researcher").unwrap().rect;
    assert!((send.center().y - stop.center().y).abs() < 1.0);
    assert!(stop.right() < send.left());
}

#[test]
fn a_stoppable_subagent_without_messages_stops_at_the_composer_corner() {
    let mut running = task(false);
    running.can_stop = true;
    let stop = Action::StopTask("t1".into());
    let mut bench = opened(running);
    bench.settle();
    assert!(bench.control("Send").is_none());
    assert!(bench.control("Add images or files").is_none());
    let control = bench
        .control("Stop researcher")
        .expect("stop at the corner");
    assert!(control.rect.center().y > bench.size.y / 2.0);
    assert!(control.rect.right() > bench.size.x / 2.0);
    bench.press("Stop researcher");
    assert!(bench.taken().contains(&stop));
}

#[test]
fn a_message_that_was_not_taken_stays_beside_the_field() {
    let mut bench = opened(task(true));
    bench.write("Look there");
    bench.key(Key::Enter);
    let taken = bench.taken();
    let id = taken.iter().find_map(|action| match action {
        Action::PromptTask { id, .. } => Some(*id),
        _ => None,
    });
    bench.say(Event::PromptRefused {
        prompt: id.unwrap(),
        error: made_chat::Reason::Refused.into(),
    });
    // The subagent has ended meanwhile: what was written is not lost.
    bench.say(Event::Task(task(false)));
    bench.settle();
    assert!(bench.has("Look there"));
    bench.press("Remove the message");
    bench.settle();
    assert!(!bench.has("Look there"));
    assert!(bench.control("Send to researcher").is_none());
}

#[test]
fn a_long_task_shows_more_of_itself_up_to_a_limit() {
    for (lines, scrolls) in [(9, false), (200, true)] {
        let mut long = task(false);
        let text: String = (1..=lines).map(|at| format!("Wish {at}\n")).collect();
        long.prompt = Some(text.as_str().into());
        let mut bench = opened(long);
        let height = |bench: &Bench| bench.control("Task").map(|it| it.rect.height());
        let before = height(&bench).expect("a box that scrolls");
        bench.press("Show more of the task");
        bench.settle();
        match height(&bench) {
            Some(after) => {
                assert!(scrolls, "all of it fits");
                assert!(after > before * 2.0 && after < bench.size.y * 0.7);
            }
            None => assert!(!scrolls && bench.has(&format!("Wish {lines}"))),
        }
        bench.press("Show less of the task");
        bench.settle();
        assert_eq!(height(&bench), Some(before));
    }
}

/// *Refer to pasted images*: the history shows it as the field did.
#[test]
fn showing_more_of_a_task_does_not_slide_its_steps() {
    let mut long = task(false);
    let text: String = (1..=50)
        .map(|at| format!("Wish {at}. Say what the caller expects.\n"))
        .collect();
    long.prompt = Some(text.as_str().into());
    long.result = Some(
        "The reviewer said this and that about the files.\n"
            .repeat(8)
            .as_str()
            .into(),
    );
    let mut bench = opened(long);
    bench.say(Event::Item(
        answer("s2", "Three places call it.", ItemState::Done).of("t1".into()),
    ));
    bench.settle();
    let step = |bench: &Bench| {
        bench
            .texts
            .iter()
            .find(|it| it.text.contains("Three places"))
            .map(|it| it.rect.top())
            .expect("the step")
    };
    let before = step(&bench);
    bench.press("Show more of the task");
    let shown = step(&bench);
    assert!(
        shown > before + 100.0,
        "the step is pushed down: {before} {shown}"
    );
    for _ in 0..12 {
        bench.frame(Vec::new());
        assert!(
            (step(&bench) - shown).abs() < 0.5,
            "the step does not slide after it moved"
        );
    }
    bench.press("Show less of the task");
    let folded = step(&bench);
    assert!((folded - before).abs() < 0.5, "{folded} {before}");
    for _ in 0..12 {
        bench.frame(Vec::new());
        assert!(
            (step(&bench) - folded).abs() < 0.5,
            "the step does not slide after it folded"
        );
    }
}

#[test]
fn a_sent_reference_looks_as_in_the_field() {
    let mut message = user("u1", "Worse [Image #1], see [Image #1]");
    let labels = |bench: &Bench| {
        let line = bench.texts.iter().find(|it| it.text.starts_with("Worse"));
        line.map(|line| (line.text.clone(), line.rect.width()))
    };
    let plain = Bench::with(vec![message.clone()]);
    let plain = labels(&plain).unwrap();
    let ItemKind::User(content) = &mut message.kind else {
        unreachable!()
    };
    content.images = vec![picture(40, 30)];
    let bench = Bench::with(vec![message]);
    let shown = labels(&bench).unwrap();
    // The same words, for the clipboard, in the room of a mark each.
    assert_eq!(shown.0, plain.0);
    assert!(shown.1 > plain.1 + 20.0);
}

#[test]
fn what_was_written_to_a_subagent_is_there_again() {
    let mut bench = opened(task(true));
    bench.write("Look there");
    bench.key(Key::Escape);
    bench.settle();
    assert_eq!(bench.view.draft().0, "for later");
    bench.press(AGENT);
    bench.settle();
    assert!(bench.has("Look there"));
    bench.key(Key::Enter);
    let sent = told(&bench);
    assert!(
        sent.len() == 1 && sent[0].contains("Look there"),
        "{sent:?}"
    );
    bench.key(Key::Escape);
    bench.settle();
    bench.press(AGENT);
    bench.settle();
    assert!(bench.has("Message researcher"), "the field is empty");
}
