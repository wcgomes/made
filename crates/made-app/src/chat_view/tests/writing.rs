//! The message field, and what of it reaches the agent.

use made_chat::{OptionKind, QueuedState, Reason};

use super::pictures::{commands, options};
use super::*;

fn sent(bench: &Bench) -> Vec<made_chat::Prompt> {
    let intents = bench.intents.iter();
    intents
        .filter_map(|intent| match intent {
            ChatIntent::Send(prompt) => Some(prompt.clone()),
            _ => None,
        })
        .collect()
}

fn ready() -> Bench {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.say(options());
    bench.say(commands());
    bench.enter();
    bench
}

#[test]
fn enter_sends_and_shift_enter_starts_a_line() {
    let mut bench = ready();
    bench.key(Key::Enter);
    assert!(bench.intents.is_empty(), "nothing is not sent");
    bench.write("one");
    bench.key_with(Key::Enter, Modifiers::SHIFT);
    bench.write("two ");
    assert_eq!(bench.view.composer.text(), "one\ntwo ");
    assert!(bench.view.has_draft());
    bench.key(Key::Enter);
    let sent = sent(&bench);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].text.as_str(), "one\ntwo ", "as it was written");
    assert!(!bench.view.has_draft() && bench.writes());
}

#[test]
fn enter_that_ends_a_composition_does_not_send() {
    let mut bench = ready();
    let ime = |event| egui::Event::Ime(event);
    bench.write("a");
    bench.frame(vec![ime(egui::ImeEvent::Preedit {
        text: "に".into(),
        active_range_chars: None,
    })]);
    bench.key(Key::Enter);
    assert!(sent(&bench).is_empty());
    let enter = egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    bench.frame(vec![ime(egui::ImeEvent::Commit("に".into())), enter]);
    assert!(sent(&bench).is_empty());
    bench.ctx.input_mut(|input| input.keys_down.clear());
    bench.key(Key::Enter);
    assert_eq!(sent(&bench).len(), 1);
}

#[test]
fn the_field_grows_and_then_scrolls() {
    let mut bench = ready();
    let field = |bench: &Bench| bench.at("Large 5").top();
    let room = |bench: &Bench| 700.0 - bench.control("Message Agent").unwrap().rect.top();
    let empty = room(&bench);
    bench.view.insert_text("a\nb\nc\nd");
    bench.frames(3);
    let some = room(&bench);
    assert!(some > empty + 30.0, "{some} {empty}");
    bench.view.insert_text(&"line\n".repeat(100));
    bench.frames(3);
    assert!(room(&bench) < 700.0 * 0.35 + 120.0);
    assert!(field(&bench) < 700.0, "the controls stay in view");
}

#[test]
fn a_file_is_found_named_and_sent_as_a_reference() {
    let mut bench = ready();
    bench.write("see @ma");
    let asked = ChatIntent::FindFiles("ma".into());
    assert_eq!(bench.intents.last(), Some(&asked));
    assert!(bench.has("Searching"));
    bench.files = vec!["src/main.rs".into(), "src/man/".into()];
    bench.files_for = "ma".into();
    bench.frames(3);
    assert!(bench.has("main.rs") && bench.has("man/"));
    bench.key(Key::ArrowDown);
    bench.key(Key::ArrowUp);
    bench.key(Key::Enter);
    assert!(sent(&bench).is_empty(), "Enter chose from the list");
    assert_eq!(bench.view.composer.text(), "see @src/main.rs ");
    bench.write("please");
    bench.key(Key::Enter);
    let prompt = &sent(&bench)[0];
    assert_eq!(prompt.text.as_str(), "see @src/main.rs please");
    assert_eq!(prompt.mentions.len(), 1);
    let mention = &prompt.mentions[0];
    assert_eq!(
        mention.path.as_path(),
        PathBuf::from("/work/project/src/main.rs")
    );
    assert_eq!(&prompt.text[mention.at.clone()], "@src/main.rs");
    assert!(!mention.folder);
}

#[test]
fn a_command_runs_when_it_is_in_the_list_and_not_otherwise() {
    let mut bench = ready();
    bench.write("/re");
    bench.frames(2);
    assert!(bench.has("/review") && bench.has("Reviews the changes"));
    assert!(bench.has("/release-notes") && !bench.has("/compact"));
    bench.key(Key::Tab);
    assert_eq!(bench.view.composer.text(), "/review ");
    assert!(bench.writes());
    bench.write("the parser");
    bench.key(Key::Enter);
    // Written by hand.
    bench.write("/compact");
    bench.key(Key::Escape);
    bench.key(Key::Enter);
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    for text in ["/unknown thing", "!rm -rf x"] {
        bench.write(text);
        bench.key(Key::Enter);
    }
    let sent = sent(&bench);
    let told: Vec<(Option<&str>, &str)> = sent
        .iter()
        .map(|prompt| {
            let command = prompt.command.as_ref().map(|id| id.as_str());
            (command, prompt.text.as_str())
        })
        .collect();
    assert_eq!(
        told,
        [
            (Some("1"), "the parser"),
            (Some("2"), ""),
            (None, "/unknown thing"),
            (None, "!rm -rf x"),
        ]
    );
}

#[test]
fn both_paste_chords_ask_the_tab() {
    let mut bench = ready();
    let chord = Modifiers {
        command: true,
        mac_cmd: true,
        ..Modifiers::NONE
    };
    bench.key_with(Key::V, chord);
    bench.key_with(Key::V, Modifiers::CTRL);
    assert_eq!(bench.intents, [ChatIntent::Paste, ChatIntent::Paste]);
    // The window may have made a paste of it, an empty one of an image.
    for text in ["", "words"] {
        bench.intents.clear();
        bench.frame(vec![egui::Event::Paste(text.into())]);
        assert_eq!(bench.intents, [ChatIntent::Paste]);
        assert_eq!(bench.view.composer.text(), "");
    }
    bench.view.insert_text("from\r\nthe clipboard");
    bench.frames(2);
    assert_eq!(bench.view.composer.text(), "from\nthe clipboard");
    bench.key_with(Key::A, chord);
    bench.key_with(Key::X, chord);
    assert_eq!(bench.copied.as_deref(), Some("from\nthe clipboard"));
    assert_eq!(bench.view.composer.text(), "");
}

#[test]
fn images_attach_up_to_the_limits_and_can_be_removed() {
    let mut bench = ready();
    bench.view.attach_image(picture(40, 30));
    bench.view.attach_image(picture(50, 30));
    bench.settle();
    assert!(bench.view.has_draft());
    bench.press("Remove image 1, screen.png");
    bench.key(Key::Enter);
    assert_eq!(sent(&bench)[0].images.len(), 1);
    for _ in 0..5 {
        bench.view.attach_image(picture(20, 20));
    }
    bench.settle();
    assert!(bench.has("at most 4 images"));
    let mut other = picture(9, 9);
    if let ImageSource::Data { media_type, .. } = &mut other.source {
        *media_type = "image/bmp".into();
    }
    bench.press("Remove image 1");
    bench.view.attach_image(other);
    bench.frames(3);
    assert!(bench.has("does not take this kind"));
}

#[test]
fn an_image_is_chosen_from_the_files_and_attached() {
    let mut bench = ready();
    bench.press("Add images or files");
    bench.write("shot");
    bench.files = vec!["shots/shot.png".into()];
    bench.files_for = "shot".into();
    bench.frames(3);
    bench.intents.clear();
    bench.key(Key::Enter);
    let path = PathBuf::from(FOLDER).join("shots/shot.png");
    assert_eq!(bench.intents, [ChatIntent::AttachFiles(vec![path])]);
    assert_eq!(bench.view.composer.text(), "");
}

#[test]
fn lines_go_in_at_the_cursor_and_the_text_around_them_stays() {
    let mut bench = ready();
    bench.write("Please fix:thanks");
    for _ in 0.."thanks".len() {
        bench.key(Key::ArrowLeft);
    }
    bench.view.insert_lines("Comments\n1. too low");
    bench.frames(2);
    bench.write("!");
    let text = "Please fix:\nComments\n1. too low\n!thanks";
    assert_eq!(bench.view.composer.text(), text);
    assert!(sent(&bench).is_empty());
}

#[test]
fn dropped_files_go_to_the_tab() {
    #[derive(Debug)]
    struct Dropped(PathBuf);
    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("not read here".to_owned())
        }
    }
    let mut bench = ready();
    let path = PathBuf::from("/work/project/a.txt");
    bench.frame_of(egui::RawInput {
        dropped_files: vec![Arc::new(Dropped(path.clone()))],
        ..Default::default()
    });
    assert_eq!(bench.intents, [ChatIntent::AttachFiles(vec![path.clone()])]);
    bench.view.insert_file(path);
    bench.frames(2);
    assert_eq!(bench.view.composer.text(), "@a.txt ");
}

#[test]
fn a_message_waits_while_the_agent_works_and_stopping_keeps_it() {
    let mut bench = ready();
    bench.say(Event::Activity(Activity::Working));
    bench.write("next");
    bench.key(Key::Enter);
    bench.frames(2);
    assert!(bench.has("next") && bench.has("Queued"));
    assert!(bench.taken().is_empty());
    bench.key(Key::Escape);
    assert_eq!(bench.taken(), [Action::Stop]);
    assert!(bench.writes(), "Escape leaves the keyboard in the field");
    bench.say(Event::Activity(Activity::Idle(Outcome::Stopped)));
    bench.frames(3);
    assert!(bench.has("Not sent"));
    assert_eq!(*bench.chat.queue()[0].state(), QueuedState::Held);
    // Taken back into the field, or sent.
    bench.press("Edit");
    assert_eq!(bench.view.composer.text(), "next");
    assert!(bench.chat.queue().is_empty());
    bench.key(Key::Enter);
    assert!(matches!(bench.taken().last(), Some(Action::Prompt { .. })));
}

#[test]
fn a_refused_message_says_why_and_is_kept() {
    let mut bench = ready();
    bench.write("too much");
    bench.key(Key::Enter);
    let id = bench.chat.queue()[0].id();
    bench.say(Event::PromptRefused {
        prompt: id,
        error: made_chat::ChatError::with_detail(Reason::Refused, "The limit is reached"),
    });
    bench.frames(3);
    assert!(bench.has("Not sent: The limit is reached"));
    bench.press("Remove the message");
    assert!(bench.chat.queue().is_empty());
}

#[test]
fn what_was_written_survives_the_end_of_the_connection() {
    let mut bench = ready();
    bench.write("half a thought");
    bench.say(Event::Activity(Activity::Ended(Reason::Ended.into())));
    bench.frames(3);
    bench.key(Key::Enter);
    assert!(sent(&bench).is_empty());
    assert_eq!(bench.view.composer.text(), "half a thought");
}

#[test]
fn an_option_changes_and_its_state_shows() {
    let mut bench = ready();
    bench.press("Model: Large 5");
    bench.settle();
    assert!(bench.has("Small 5") && bench.has("Fast answers"));
    bench.press("Small 5");
    let change = ChatIntent::SetOption {
        option: OptionKind::Model,
        value: "small".into(),
    };
    assert_eq!(bench.intents, [change]);
    bench.frames(2);
    assert!(bench.has("Small 5…"));
    bench.say(Event::OptionRefused {
        option: OptionKind::Model,
        error: made_chat::ChatError::with_detail(Reason::Refused, "Not in your plan"),
    });
    bench.frames(3);
    assert!(bench.has("Large 5") && bench.has("Model not changed. Not in your plan"));
}

#[test]
fn a_mode_without_approvals_asks_first_and_stays_marked() {
    let mut bench = ready();
    for (answer, changes) in [("Cancel", 0), ("Run without asking", 1)] {
        bench.press("Permissions: Ask first");
        bench.settle();
        bench.press("Bypass");
        bench.frames(4);
        assert!(bench.intents.is_empty());
        assert!(bench.has("without asking you, until you change it back"));
        // The press that opened the question is no answer.
        bench.press("Run without asking");
        assert!(bench.intents.is_empty());
        bench.wait(0.6);
        bench.settle();
        bench.press(answer);
        assert_eq!(bench.intents.len(), changes);
        bench.settle();
    }
    let Event::Options(mut options) = options() else {
        unreachable!()
    };
    options[2].current = Some("free".into());
    bench.say(Event::Options(options));
    bench.frames(3);
    assert!(bench.has("Runs without asking"));
}

#[test]
fn a_menu_that_the_mouse_opened_takes_the_keys() {
    for (control, current) in [
        ("Permissions: Ask first", "Ask first"),
        ("Effort: High", "High"),
    ] {
        let mut bench = ready();
        bench.press(control);
        bench.settle();
        let name = bench.focused_name();
        assert!(name.contains(current) && name != control, "{name}");
    }
}

#[test]
fn an_option_that_changes_the_default_says_so_first() {
    let mut bench = ready();
    let Event::Options(mut options) = options() else {
        unreachable!()
    };
    options[0].changes_default = true;
    options.remove(1);
    bench.say(Event::Options(options));
    bench.frames(2);
    assert!(
        bench.control("Effort").is_none(),
        "no control without levels"
    );
    bench.press("Model: Large 5");
    bench.settle();
    assert!(bench.has("Also changes the default for later conversations"));
}
