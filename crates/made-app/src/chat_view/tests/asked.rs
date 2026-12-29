//! What the agent asks: nothing is decided but by the user, about what is on
//! screen.

use made_chat::{Answer, Choice, Effect, Incomplete, Lasts, Request, RequestKind};

use super::pictures::{allow_command, plan_approval, questions};
use super::*;

/// A chat that works and asks this.
fn asking(request: Request) -> Bench {
    let mut bench = Bench::with(vec![user("u", "Do it")]);
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Request(request));
    bench.frames(3);
    bench
}

fn answers(bench: &Bench) -> Vec<Answer> {
    let taken = bench.taken();
    let answers = taken.into_iter().filter_map(|action| match action {
        Action::Answer { answer, .. } => Some(answer),
        _ => None,
    });
    answers.collect()
}

fn choice(id: &str) -> Answer {
    Answer::Choice {
        choice: id.into(),
        reason: None,
    }
}

#[test]
fn a_command_is_allowed_by_a_press_after_it_was_seen() {
    let mut bench = asking(allow_command("r", "cargo test"));
    assert!(bench.has("Run this command?") && bench.has("cargo test"));
    assert!(bench.has("The agent says") && bench.has("The tests show whether"));
    assert!(bench.has("Everything that matches cargo test:*"));
    assert!(bench.has("Kept in your user settings"));
    bench.press("Allow once");
    assert!(answers(&bench).is_empty(), "too early");
    bench.wait(0.6);
    // A press that began before, and ends now, is none either.
    bench.press("Allow once");
    assert_eq!(answers(&bench), [choice("once")]);
    assert!(!bench.has("Run this command?"));
}

#[test]
fn a_press_that_began_too_early_decides_nothing() {
    let mut bench = asking(allow_command("r", "cargo test"));
    let at = bench.place("Allow once");
    bench.frame(vec![egui::Event::PointerMoved(at)]);
    bench.button(at, true);
    bench.time += 0.45;
    bench.button(at, false);
    bench.frames(3);
    assert!(answers(&bench).is_empty());
    bench.wait(0.6);
    bench.key(Key::Enter);
    bench.key(Key::Space);
    assert!(
        answers(&bench).is_empty(),
        "it never has the keyboard by itself"
    );
}

#[test]
fn typing_goes_on_in_the_field_when_a_request_appears() {
    let mut bench = Bench::with(vec![user("u", "Do it")]);
    bench.say(Event::Activity(Activity::Working));
    bench.enter();
    bench.write("I think");
    bench.say(Event::Request(allow_command("r", "rm -rf /")));
    bench.write(" that");
    bench.wait(1.0);
    bench.key_with(Key::Space, Modifiers::NONE);
    bench.write(" we");
    assert!(bench.writes());
    bench.key(Key::Enter);
    bench.frames(3);
    assert!(answers(&bench).is_empty());
    assert_eq!(bench.chat.requests().len(), 1);
    assert_eq!(
        bench.chat.queue()[0].prompt().text.as_str(),
        "I think that we"
    );
}

#[test]
fn a_key_must_begin_on_the_control() {
    let mut bench = asking(allow_command("r", "ls"));
    bench.wait(1.0);
    let mut tries = 0;
    while bench.focused_name() != "Allow once" {
        bench.key(Key::Tab);
        bench.frames(1);
        tries += 1;
        assert!(tries < 30, "it is not reached with Tab");
    }
    // Enter that is held since before.
    let enter = |repeat| egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat,
        modifiers: Modifiers::NONE,
    };
    bench
        .ctx
        .input_mut(|input| input.keys_down.insert(Key::Enter));
    bench.frame(vec![enter(true)]);
    assert!(answers(&bench).is_empty());
    bench.ctx.input_mut(|input| input.keys_down.clear());
    bench.key(Key::Enter);
    assert_eq!(answers(&bench), [choice("once")]);
}

#[test]
fn a_request_that_takes_the_place_of_another_gets_no_answer_meant_for_it() {
    let mut bench = asking(allow_command("r1", "ls"));
    bench.wait(1.0);
    let at = bench.place("Allow once");
    bench.frame(vec![egui::Event::PointerMoved(at)]);
    bench.button(at, true);
    bench.say(Event::RequestEnded("r1".into()));
    bench.say(Event::Request(allow_command("r2", "rm x")));
    bench.button(at, false);
    bench.frames(3);
    assert!(answers(&bench).is_empty() && bench.has("rm x"));
    // The same request with other content is another one.
    bench.wait(1.0);
    bench.button(at, true);
    bench.say(Event::Request(allow_command("r2", "rm -rf x")));
    bench.button(at, false);
    bench.frames(3);
    assert!(answers(&bench).is_empty() && bench.has("rm -rf x"));
}

#[test]
fn controls_that_were_hidden_must_be_seen_again() {
    let mut bench = asking(allow_command("r", "ls"));
    bench.wait(1.0);
    // Another tab was in front, and the click that brought this one back
    // lands on the control.
    for _ in 0..3 {
        bench.time += 0.1;
        let raw = egui::RawInput {
            time: Some(bench.time),
            ..Default::default()
        };
        let _ = bench.ctx.run_ui(raw, |_| {});
    }
    bench.frame(Vec::new());
    bench.press("Allow once");
    assert!(answers(&bench).is_empty());
    // A dialog over the chat hides it as well.
    bench.wait(1.0);
    bench.active = false;
    bench.wait(1.0);
    bench.press("Allow once");
    bench.active = true;
    bench.press("Allow once");
    assert!(answers(&bench).is_empty());
}

#[test]
fn refusing_can_say_why() {
    let mut bench = asking(allow_command("r", "git push"));
    bench.wait(1.0);
    bench.press("Refuse…");
    assert!(answers(&bench).is_empty(), "it is a step, not the answer");
    assert!(bench.control("Allow once").is_none());
    bench.write("Not on Friday");
    bench.key(Key::Enter);
    assert!(answers(&bench).is_empty(), "Enter there decides nothing");
    // The controls of the second step must be seen, too.
    bench.press("Refuse and tell the agent");
    assert!(answers(&bench).is_empty(), "too early");
    bench.wait(0.6);
    bench.press("Refuse and tell the agent");
    assert_eq!(
        answers(&bench),
        [Answer::Choice {
            choice: "no".into(),
            reason: Some("Not on Friday".into())
        }]
    );
}

#[test]
fn refusing_can_be_taken_back() {
    let mut bench = asking(allow_command("r", "git push"));
    bench.wait(1.0);
    bench.press("Refuse…");
    bench.write("No");
    bench.wait(0.6);
    bench.press("Back");
    assert!(bench.control("Refuse and tell").is_none());
    bench.wait(0.6);
    bench.press("Allow once");
    assert_eq!(answers(&bench), [choice("once")]);
}

/// A refusal that takes no words is one press.
#[test]
fn refusing_without_a_reason_needs_no_second_step() {
    let mut request = allow_command("r", "ls");
    if let RequestKind::Permission(asked) = &mut request.kind {
        for choice in &mut asked.choices {
            choice.takes_reason = false;
        }
    }
    let mut bench = asking(request);
    bench.wait(1.0);
    bench.press("Refuse");
    assert_eq!(answers(&bench), [choice("no")]);
}

#[test]
fn a_long_command_can_be_read_to_its_end() {
    let lines: Vec<String> = (1..=200).map(|line| format!("step {line};")).collect();
    let mut bench = asking(allow_command("r", &lines.join("\n")));
    for size in [egui::vec2(1000.0, 700.0), egui::vec2(700.0, 390.0)] {
        bench.size = size;
        bench.frames(4);
        assert!(bench.has("step 1;") && bench.has("more lines") && bench.has("Read all 200 lines"));
        for name in ["Allow once", "Refuse", "Always allow"] {
            let rect = bench.control(name).unwrap().rect;
            assert!(
                rect.bottom() < size.y && rect.top() > 0.0,
                "{name} {rect:?}"
            );
        }
        assert!(bench.has("Run this command?"));
    }
    let at = bench.at("step 1;").center();
    for _ in 0..12 {
        bench.wheel(at, -2000.0);
    }
    assert!(bench.has("step 200;") && !bench.has("more line"));
}

#[test]
fn hidden_characters_show_as_escapes() {
    let bench = asking(allow_command("r", "echo a\u{202e}b\u{200b}c\u{1b}[2J\tend"));
    for escape in ["\\u{202E}", "\\u{200B}", "\\u{1B}[2J"] {
        assert!(bench.has(escape), "{escape}");
    }
    assert!(!bench.has("\u{202e}") && !bench.has("\u{1b}"));
}

#[test]
fn an_incomplete_request_offers_no_approval() {
    for why in [Incomplete::Missing, Incomplete::Cut, Incomplete::TooLarge] {
        let mut request = allow_command("r", "part of");
        if let RequestKind::Permission(asked) = &mut request.kind {
            asked.incomplete = Some(why);
        }
        let mut bench = asking(request);
        bench.wait(1.0);
        assert!(bench.has("cannot be allowed here"));
        assert!(bench.control("Allow once").is_none());
        assert!(bench.control("Always allow").is_none());
        bench.press("Open terminal");
        assert_eq!(bench.intents, [ChatIntent::UseTerminal]);
        bench.press("Refuse…");
        bench.wait(0.6);
        bench.press("Refuse");
        assert_eq!(answers(&bench), [choice("no")]);
    }
    let unknown = Request::new(
        "r",
        RequestKind::Unknown {
            name: "warp".into(),
            choices: vec![
                Choice::new("yes", Effect::Allow, Lasts::Once),
                Choice::new("no", Effect::Refuse, Lasts::Once),
            ],
        },
    );
    let bench = asking(unknown);
    assert!(bench.has("The agent asks for warp"));
    assert!(bench.control("Allow once").is_none() && bench.control("Refuse").is_some());
}

#[test]
fn several_requests_come_one_after_the_other() {
    let mut second = allow_command("r2", "git status");
    second.task = Some("t1".into());
    let mut bench = Bench::with(vec![user("u", "Do it")]);
    for event in super::pictures::tasks() {
        bench.say(event);
    }
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Request(allow_command("r1", "ls")));
    bench.say(Event::Request(second));
    bench.frames(3);
    assert!(bench.has("1 of 2") && !bench.has("git status"));
    bench.wait(1.0);
    bench.press("Allow once");
    bench.frames(3);
    assert!(bench.has("git status") && !bench.has("1 of 2"));
    assert!(bench.has("Asked by") && bench.has("Find the callers of the parser"));
    // It has to be seen, too.
    bench.press("Allow once");
    assert_eq!(answers(&bench).len(), 1);
}

#[test]
fn a_question_is_answered_with_a_key_or_a_press() {
    let mut bench = asking(questions());
    assert!(bench.has("Storage") && bench.has("Which store should hold"));
    assert!(bench.has("One file each, easy to read"));
    bench.key(Key::Num2);
    bench.press("Plain files");
    bench.wait(0.6);
    bench.press("Answer");
    assert!(answers(&bench).is_empty(), "nothing is chosen yet");
    bench.press("SQLite");
    // The card has the keyboard now.
    while !bench.focused_name().starts_with("SQLite") {
        bench.key(Key::Tab);
    }
    bench.key(Key::Num2);
    bench.press("Answer");
    let reply = made_chat::Reply {
        question: "q1".into(),
        selected: vec!["files".into()],
        written: None,
    };
    assert_eq!(answers(&bench), [Answer::Replies(vec![reply])]);
}

#[test]
fn a_question_takes_own_words_or_none() {
    let mut bench = asking(questions());
    bench.wait(0.6);
    bench.press("Something else…");
    bench.write("Both 2");
    bench.press("Answer");
    let [Answer::Replies(replies)] = &answers(&bench)[..] else {
        panic!("{:?}", bench.taken())
    };
    assert_eq!(replies[0].written.as_ref().unwrap().as_str(), "Both 2");
    assert!(replies[0].selected.is_empty());

    let mut bench = asking(questions());
    bench.wait(0.6);
    bench.key(Key::Escape);
    assert!(bench.taken().is_empty(), "Escape does not stop here");
    bench.press("Skip");
    assert_eq!(answers(&bench), [Answer::Skip]);
}

#[test]
fn several_questions_go_in_steps_and_a_secret_stays_hidden() {
    let mut request = questions();
    if let RequestKind::Questions(asked) = &mut request.kind {
        let mut secret = made_chat::Question::new("q2", "The key?", Vec::new());
        secret.written = made_chat::Written::Secret;
        asked.questions[0].multiple = true;
        asked.questions.push(secret);
    }
    let mut bench = asking(request);
    bench.wait(0.6);
    bench.press("SQLite");
    bench.press("Plain files");
    bench.press("Next");
    bench.frames(2);
    assert!(bench.has("The key?") && bench.has("2 of 2"));
    bench.press("Hidden while you type");
    bench.write("hunter2");
    assert!(!bench.has("hunter2"));
    // The question changed, so its controls must be seen again.
    bench.wait(0.6);
    bench.press("Answer");
    let [Answer::Replies(replies)] = &answers(&bench)[..] else {
        panic!("{:?}", bench.taken())
    };
    assert_eq!(replies[0].selected.len(), 2);
    assert_eq!(replies[1].written.as_ref().unwrap().as_str(), "hunter2");
}

#[test]
fn a_plan_shows_as_a_document_and_is_approved() {
    let mut bench = asking(plan_approval());
    bench.settle_text();
    assert!(
        bench.has("Goal")
            && !bench.has("## Goal")
            && bench.has("2 steps")
            && bench.has("Keep the open block")
    );
    bench.wait(0.6);
    bench.press("Approve");
    assert_eq!(answers(&bench), [choice("yes")]);
}

#[test]
fn what_was_asked_and_chosen_stays_in_the_conversation() {
    let RequestKind::Questions(asked) = questions().kind else {
        unreachable!()
    };
    // Until then only the card has it.
    let open = made_chat::QuestionRecord {
        questions: asked.questions.clone(),
        ..Default::default()
    };
    let open = Item::new("q", ItemKind::Question(open), ItemState::Running);
    let mut waits = Bench::with(vec![answer("a", "Before it.", ItemState::Done), open]);
    assert!(waits.has("Before it") && !waits.has("Which store should hold"));
    waits.say(Event::Activity(Activity::Working));
    waits.say(Event::Request(questions()));
    waits.wait(1.0);
    let shown = waits.texts.iter();
    let shown = shown.filter(|it| it.text.contains("Which store should hold"));
    assert_eq!(shown.count(), 1);

    let record = made_chat::QuestionRecord {
        questions: asked.questions,
        replies: vec![made_chat::Reply {
            question: "q1".into(),
            selected: vec!["db".into()],
            written: None,
        }],
        skipped: false,
    };
    let bench = Bench::with(vec![Item::new(
        "q",
        ItemKind::Question(record),
        ItemState::Done,
    )]);
    assert!(bench.has("Which store should hold") && bench.has("SQLite"));
    assert!(!bench.has("Plain files"));
}

#[test]
fn a_question_that_nobody_answered_is_in_the_conversation() {
    let RequestKind::Questions(asked) = questions().kind else {
        unreachable!()
    };
    let record = made_chat::QuestionRecord {
        questions: asked.questions,
        ..Default::default()
    };
    let open = Item::new("q", ItemKind::Question(record), ItemState::Running);
    let ends = [
        Activity::Idle(Outcome::Stopped),
        Activity::Ended(made_chat::Reason::Ended.into()),
    ];
    for end in ends {
        let mut bench = Bench::with(vec![user("u", "Ask me")]);
        bench.say(Event::Activity(Activity::Working));
        bench.say(Event::Item(open.clone()));
        bench.settle_text();
        assert!(!bench.has("Which store should hold"));
        bench.say(Event::Activity(end));
        bench.settle();
        assert!(bench.has("Which store should hold"));
        assert!(bench.has("Not answered"));
    }
}

/// `Keyboard only` of CV-15, for what the view itself has. The switch is the
/// tab's.
#[test]
fn a_small_view_is_used_with_the_keyboard_alone() {
    let mut bench = Bench::with(vec![call("c", command("cargo test"), ItemState::Done)]);
    bench.size = egui::vec2(720.0, 480.0);
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Request(allow_command("r", "ls")));
    bench.frames(3);
    bench.wait(1.0);
    let reach = |bench: &mut Bench, wanted: &dyn Fn(&str) -> bool| {
        let mut seen = Vec::new();
        for _ in 0..40 {
            bench.key(Key::Tab);
            bench.frames(2);
            let name = bench.focused_name();
            seen.push(name.clone());
            if wanted(&name) {
                let place = bench.control(&name).unwrap().rect;
                let screen = Rect::from_min_size(Pos2::ZERO, bench.size);
                assert!(screen.contains_rect(place), "{name} is at {place:?}");
                return;
            }
        }
        panic!("not reached with Tab, but {seen:?}");
    };
    // The call opens, and is left again.
    reach(&mut bench, &|name| name.contains("cargo test"));
    let closed = bench.controls.len();
    bench.key(Key::Enter);
    bench.settle();
    assert!(bench.controls.len() > closed, "the call did not open");
    reach(&mut bench, &|name| name == "Allow once");
    bench.key(Key::Enter);
    assert_eq!(answers(&bench), [choice("once")]);
    bench.say(Event::RequestEnded("r".into()));
    bench.frames(3);
    if !bench.writes() {
        reach(&mut bench, &|name| name == "Write the next message");
    }
    bench.write("thanks");
    assert_eq!(bench.view.composer.text(), "thanks");
}
