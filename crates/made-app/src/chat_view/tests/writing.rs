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
fn the_field_grows_without_moving_the_controls() {
    let mut bench = ready();
    bench.frames(3);
    let model = |bench: &Bench| bench.control("Model: Large 5").unwrap().rect;
    let field = |bench: &Bench| bench.control("Message Agent").unwrap().rect;
    let (was_model, mut was_field) = (model(&bench), field(&bench));
    bench.view.insert_text("a\nb");
    for frame in 0..8 {
        bench.frame(Vec::new());
        let now_model = model(&bench);
        let now_field = field(&bench);
        assert_eq!(
            (now_model.top(), now_model.left()),
            (was_model.top(), was_model.left()),
            "the model control stays still"
        );
        if frame == 0 {
            assert!(now_field.top() < was_field.top(), "the field grew");
            was_field = now_field;
        } else {
            assert_eq!(now_field, was_field, "the field settles in one frame");
        }
    }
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
fn a_command_can_be_chosen_by_an_alias() {
    let mut bench = ready();
    bench.write("/summ");
    bench.frames(2);
    assert!(bench.has("/summarize") && !bench.has("/compact"));
    bench.key(Key::Enter);
    assert_eq!(bench.view.composer.text(), "/summarize ");
    bench.write("now");
    bench.key(Key::Enter);
    let sent = sent(&bench);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].command.as_ref().map(|id| id.as_str()), Some("2"));
    assert_eq!(sent[0].text.as_str(), "now");
}

/// The first parts of the text of the field, each with its color.
fn colors(bench: &Bench, text: &str) -> Vec<(String, egui::Color32)> {
    let field = bench.texts.iter().find(|painted| painted.text == text);
    let sections = &field.expect("the text of the field").job.sections;
    let part = |section: &egui::text::LayoutSection| {
        let range = section.byte_range.start.0..section.byte_range.end.0;
        (text[range].to_owned(), section.format.color)
    };
    sections.iter().map(part).collect()
}

#[test]
fn a_command_stands_out_in_the_field_when_the_agent_knows_it() {
    let mut bench = ready();
    let plain = theme::TEXT_PRIMARY;
    for (name, rest) in [("review", " the parser"), ("summarize", "")] {
        let text = format!("/{name}{rest}");
        bench.write(&text);
        bench.key(Key::Escape);
        bench.frames(2);
        let colors = colors(&bench, &text);
        assert_eq!(colors[0], ("/".to_owned(), theme::ACCENT), "{text}");
        assert_eq!(colors[1].0, name);
        assert!(![plain, theme::ACCENT].contains(&colors[1].1));
        for (_, color) in &colors[2..] {
            assert_eq!(*color, plain);
        }
        bench.key_with(Key::A, Modifiers::COMMAND);
        bench.key(Key::Backspace);
    }
    for text in ["/unknown thing", "see /review", "/reviews"] {
        bench.write(text);
        bench.key(Key::Escape);
        bench.frames(2);
        let colors = colors(&bench, text);
        assert!(colors.iter().all(|(_, color)| *color == plain), "{text}");
        bench.key_with(Key::A, Modifiers::COMMAND);
        bench.key(Key::Backspace);
    }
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
    // Its own name and color mark it, and the words are there on request.
    assert!(bench.has("Bypass") && !bench.has("Runs without asking"));
    let control = "Permissions: Bypass. Runs without asking";
    assert!(bench.control(control).is_some());
}

#[test]
fn a_menu_that_the_mouse_opened_takes_the_keys() {
    for (control, current) in [
        ("Permissions: Ask first", "Ask first"),
        ("Model: Large 5, Effort: High", "Large 5"),
    ] {
        let mut bench = ready();
        bench.press(control);
        bench.settle();
        let name = bench.focused_name();
        assert!(name.contains(current) && name != control, "{name}");
    }
}

#[test]
fn the_effort_is_chosen_in_the_menu_of_the_model() {
    let effort = |value: &str| ChatIntent::SetOption {
        option: OptionKind::Effort,
        value: value.into(),
    };
    let control = "Model: Large 5, Effort: High";
    let mut bench = ready();
    bench.press(control);
    bench.settle();
    assert!(bench.has("Small 5") && bench.has("Low"));
    bench.press("Effort: Low");
    assert_eq!(bench.intents, [effort("low")]);
    bench.settle();
    assert!(!bench.has("Small 5"));
    assert!(bench.control("Model: Large 5, Effort: Low…").is_some());

    // The keyboard goes back to where it came from.
    let mut bench = ready();
    bench.press(control);
    bench.settle();
    let mut steps = 0;
    while !bench.focused_name().starts_with("Effort: Max") {
        bench.key(Key::Tab);
        bench.frames(1);
        steps += 1;
        assert!(steps < 12, "{}", bench.focused_name());
    }
    bench.key(Key::Enter);
    assert_eq!(bench.intents, [effort("max")]);
    bench.settle();
    assert_eq!(bench.focused_name(), "Model: Large 5, Effort: Max…");
}

/// Codex has seven, some with long names.
#[test]
fn many_levels_of_effort_stand_in_full_lines() {
    let names = [
        "Low",
        "Medium",
        "High",
        "Extra high",
        "Max",
        "Ultra",
        "Persistent",
    ];
    let more = ["Through the night", "Until it is done"];
    for names in [names.to_vec(), [&names[..], &more].concat()] {
        let Event::Options(mut options) = options() else {
            unreachable!()
        };
        let effort = options.iter_mut().find(|it| it.kind == OptionKind::Effort);
        let effort = effort.unwrap();
        let values = names
            .iter()
            .map(|name| made_chat::OptionValue::new(*name, *name));
        effort.values = values.collect();
        effort.current = Some("Medium".into());
        let mut bench = ready();
        bench.say(Event::Options(options));
        bench.frames(2);
        bench.press("Model: Large 5, Effort: Medium");
        bench.settle();
        let place = |name: &str| bench.control(&format!("Effort: {name}")).unwrap().rect;
        let mut lines: Vec<(f32, f32)> = Vec::new();
        for name in &names {
            let rect = place(name);
            let mut texts = bench.texts.iter().filter(|it| it.text == *name);
            assert!(texts.any(|it| rect.contains_rect(it.rect)), "{name} is cut");
            match lines.last_mut() {
                Some((top, right)) if (*top - rect.top()).abs() < 1.0 => *right = rect.right(),
                _ => lines.push((rect.top(), rect.right())),
            }
        }
        assert_eq!(lines.len(), if names.len() == 7 { 1 } else { 2 });
        let ends = lines.iter().all(|line| (line.1 - lines[0].1).abs() < 1.0);
        assert!(ends, "a line is not full: {lines:?}");
    }
}

#[test]
fn an_agent_without_models_still_has_its_effort() {
    let mut bench = ready();
    let Event::Options(mut options) = options() else {
        unreachable!()
    };
    options.remove(0);
    bench.say(Event::Options(options));
    bench.frames(2);
    bench.press("Effort: High");
    bench.settle();
    assert_eq!(
        bench.focused_name(),
        "Effort: High. Thinks longer before it acts"
    );
}

#[test]
fn a_long_model_name_leaves_the_controls_in_one_row() {
    let mut bench = ready();
    let Event::Options(mut options) = options() else {
        unreachable!()
    };
    options[0].values[0].name = "A model with quite a long name".into();
    bench.say(Event::Options(options));
    for width in [1000.0, 420.0, 330.0] {
        bench.size.x = width;
        bench.settle();
        let model = bench.place("Model: ");
        let mode = bench.place("Permissions: ");
        assert_eq!(model.y, mode.y, "{width} wide");
        assert_eq!(bench.has("High"), width > 350.0, "{width} wide");
        assert!(bench.has("Ask first"));
        assert!(mode.x < bench.place("Send").x);
    }
    // With everything that can stand there.
    bench.size.x = 420.0;
    bench.say(super::servers::plain());
    bench.say(super::pictures::context(true));
    bench.settle();
    let row = bench.place("Model: ").y;
    for control in ["Permissions: ", "MCP servers"] {
        assert_eq!(bench.place(control).y, row, "{control}");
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

#[test]
fn enter_begins_a_line_within_lines_of_code() {
    let mut bench = ready();
    bench.write("```");
    bench.key(Key::Enter);
    bench.write("ls @src");
    bench.frames(2);
    let asked = |bench: &Bench| {
        let mut intents = bench.intents.iter();
        intents.any(|intent| matches!(intent, ChatIntent::FindFiles(_)))
    };
    assert!(!asked(&bench), "no list opens in code");
    bench.key(Key::Enter);
    assert!(sent(&bench).is_empty());
    bench.write("```");
    assert_eq!(bench.view.composer.text(), "```\nls @src\n```");
    // After its end it sends, and before it with the key for commands.
    bench.key(Key::Enter);
    bench.write("```");
    bench.key(Key::Enter);
    bench.write("ls");
    bench.key_with(Key::Enter, Modifiers::COMMAND);
    let texts: Vec<_> = sent(&bench)
        .iter()
        .map(|one| one.text.to_string())
        .collect();
    assert_eq!(texts, ["```\nls @src\n```", "```\nls"]);
}

#[test]
fn what_the_agent_suggests_is_written_with_tab_and_never_sent_by_itself() {
    let mut bench = ready();
    let next = || Event::Suggestion("run the tests".into());
    bench.say(next());
    bench.frames(2);
    assert!(bench.has("run the tests") && bench.has("Tab"));
    let named = "Message Agent. Tab writes: run the tests";
    assert!(bench.control(named).is_some());
    assert_eq!(bench.view.composer.text(), "");
    bench.key(Key::Enter);
    assert!(sent(&bench).is_empty(), "nothing was written");
    bench.key(Key::Tab);
    assert_eq!(bench.view.composer.text(), "run the tests");
    assert!(bench.writes());
    bench.key(Key::Enter);
    assert_eq!(sent(&bench)[0].text.as_str(), "run the tests");

    // The keys are their own again without one, and while something is
    // written.
    for (written, at_work) in [("", true), ("a", false)] {
        let mut bench = ready();
        bench.say(next());
        bench.write(written);
        if at_work {
            bench.say(Event::Activity(Activity::Working));
        }
        bench.frames(2);
        assert!(!bench.has("run the tests") && bench.control(named).is_none());
        bench.key(Key::Tab);
        assert_eq!(bench.view.composer.text(), written);
        assert!(!bench.writes(), "Tab leads on");
    }
    let mut bench = ready();
    bench.say(next());
    bench.frames(2);
    bench.key_with(Key::Tab, Modifiers::SHIFT);
    bench.frames(2);
    assert!(!bench.writes() && bench.view.composer.text().is_empty());

    let mut bench = ready();
    bench.say(next());
    bench.frames(2);
    bench.key_with(Key::Tab, Modifiers::CTRL);
    assert_eq!(bench.view.composer.text(), "", "no tab is written");
}

#[test]
fn enter_before_the_end_of_lines_of_code_begins_a_line() {
    let mut bench = ready();
    bench.write("```");
    bench.key(Key::Enter);
    bench.write("ls");
    bench.key(Key::Enter);
    bench.write("```");
    // Before the backticks that end them.
    bench.key(Key::Home);
    bench.key(Key::Enter);
    assert!(sent(&bench).is_empty());
    assert_eq!(bench.view.composer.text(), "```\nls\n\n```");
}

#[test]
fn much_code_in_the_field_is_drawn_only_where_it_shows() {
    let mut bench = ready();
    bench.view.composer.insert_text(&"`a` b\n".repeat(3_000));
    bench.frames(3);
    let began = std::time::Instant::now();
    bench.frames(10);
    let each = began.elapsed() / 10;
    // One way through the text for each piece took seconds.
    assert!(each < Duration::from_millis(400), "{each:?}");
}
