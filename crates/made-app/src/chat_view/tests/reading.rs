//! What the conversation shows, and that nothing moves that is being read.

use made_chat::{ItemId, Reason};

use super::pictures::{commands, tasks};
use super::*;
use crate::chat_view::list::Scroll;

/// A conversation that is much longer than the screen.
pub(super) fn long(count: usize) -> Vec<Item> {
    (0..count)
        .map(|index| {
            let id = format!("i{index}");
            match index % 5 {
                0 => user(&id, &format!("Question {index}")),
                1 | 2 => call(&id, command(&format!("echo {index}")), ItemState::Done),
                3 => answer(&id, &format!("Answer {index}\n\n{ANSWER}"), ItemState::Done),
                _ => answer(&id, &format!("Then {index}"), ItemState::Done),
            }
        })
        .collect()
}

fn append(id: &str, text: &str) -> Event {
    Event::Append {
        id: ItemId::from(id),
        text: text.into(),
    }
}

#[test]
fn every_kind_of_item_shows_in_order() {
    let mut read = Tool::new(ToolUse::Read("/work/project/src/main.rs".into()));
    read.output.push("fn main() {}\n");
    let mut bench = Bench::with(vec![
        user("u", "Look at this"),
        thinking("t", "Where does it begin?", ItemState::Done),
        call("c", read, ItemState::Done),
        answer("a", "It begins **here**.", ItemState::Done),
        plan("p"),
        notice("n", NoticeKind::Error, "The answer was cut off"),
        unknown("x", "hologram"),
        user("u2", "Thanks"),
    ]);
    let order = [
        "Look at this",
        "Thought",
        "src/main.rs",
        "It begins",
        "Write a test for empty input",
        "Error: The answer was cut off",
        "Not shown: hologram",
        "Thanks",
    ];
    let tops: Vec<f32> = order.iter().map(|text| bench.at(text).top()).collect();
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "{tops:?}");
    // What was said by the user stands at the right.
    assert!(bench.at("Thanks").left() > bench.at("It begins").left() + 200.0);
    bench.assert_idle();
}

#[test]
fn an_answer_grows_and_what_is_finished_stays() {
    let mut bench = Bench::with(vec![user("u", "Tell me")]);
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Item(answer("a", "First words.", ItemState::Running)));
    bench.settle_text();
    let first = bench.at("First words.");
    let mut whole = String::from("First words.");
    for part in [
        "\n\nSecond part",
        " goes on.\n\n```rust\nlet x",
        " = 1;\n```\n\nEnd.",
    ] {
        whole.push_str(part);
        bench.say(append("a", part));
        bench.settle_text();
        assert_eq!(bench.at("First words."), first);
    }
    assert!(bench.has("let x = 1;") && bench.has("End."));
    bench.say(Event::ItemState {
        id: "a".into(),
        state: ItemState::Done,
    });
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.settle();
    assert_eq!(bench.at("First words."), first);
    let mut other = Bench::with(vec![
        user("u", "Tell me"),
        answer("a", &whole, ItemState::Done),
    ]);
    other.settle();
    let words = |bench: &Bench| -> Vec<(String, i32)> {
        let texts = bench.texts.iter();
        texts
            .map(|item| (item.text.clone(), item.rect.top().round() as i32))
            .collect()
    };
    assert_eq!(words(&bench), words(&other));
}

#[test]
fn the_view_follows_the_end_only_while_it_is_there() {
    let mut bench = Bench::with(long(60));
    assert!(bench.view.thread.is_following() && bench.has("Then 59"));
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Item(answer("new", "Fresh", ItemState::Running)));
    bench.settle_text();
    assert!(bench.has("Fresh"));

    // The user reads something above.
    bench.wheel(Pos2::new(500.0, 200.0), 900.0);
    bench.settle_text();
    assert!(!bench.view.thread.is_following() && !bench.has("Fresh"));
    let read: Vec<Painted> = above_field(&bench);
    for line in 0..12 {
        bench.say(append("new", &format!("\n\nMore {line}")));
        bench.settle_text();
    }
    bench.say(Event::Item(answer("last", "Another", ItemState::Running)));
    bench.settle_text();
    for item in &read {
        assert_eq!(bench.at(&item.text), item.rect, "{}", item.text);
    }
    // The way back says that there is something new, and leads to it.
    assert!(bench.has("New messages"));
    bench.press("New messages");
    bench.settle_text();
    assert!(bench.view.thread.is_following() && bench.has("Another"));
    assert!(bench.control("Newest").is_none());
}

/// Distinct texts of the conversation on screen, apart from its edges.
fn above_field(bench: &Bench) -> Vec<Painted> {
    let mut kept: Vec<Painted> = Vec::new();
    for item in &bench.texts {
        let inside = item.rect.top() > 30.0 && item.rect.bottom() < 500.0;
        let once = bench
            .texts
            .iter()
            .filter(|known| known.text.contains(&item.text));
        if inside && item.text.len() > 6 && once.count() == 1 {
            kept.push(item.clone());
        }
    }
    assert!(!kept.is_empty());
    kept
}

#[test]
fn earlier_messages_come_without_moving_what_is_read() {
    let mut bench = Bench::connecting(FakeAgent::silent());
    let items = long(80);
    bench.open(items[40..].to_vec(), true);
    bench.settle();
    assert!(!bench
        .taken()
        .iter()
        .any(|action| matches!(action, Action::LoadOlder { .. })));
    bench.view.thread.scroll(Scroll::Start);
    bench.settle();
    let asked = |bench: &Bench| {
        let taken = bench.taken();
        let older = taken
            .iter()
            .filter(|action| matches!(action, Action::LoadOlder { .. }));
        older.count()
    };
    assert_eq!(asked(&bench), 1);
    assert!(bench.has("Loading earlier messages"));
    let before = above_field(&bench);
    bench.say(Event::Older {
        parent: None,
        items: items[..40].to_vec(),
        more: false,
    });
    bench.settle();
    for item in &before {
        assert_eq!(bench.at(&item.text), item.rect, "{}", item.text);
    }
    bench.view.thread.scroll(Scroll::Start);
    bench.settle();
    assert!(bench.has("Question 0") && !bench.has("Loading earlier"));
    assert_eq!(asked(&bench), 1);
}

#[test]
fn scrolling_through_never_jumps() {
    let mut bench = Bench::with(long(200));
    // Up through items that were never laid out, whose heights are estimates.
    let mut last: Option<(String, f32)> = None;
    for _ in 0..150 {
        bench.frame(vec![
            egui::Event::PointerMoved(Pos2::new(500.0, 200.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 120.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Trackpad,
            },
        ]);
        if let Some((text, top)) = &last {
            if let Some(item) = bench.texts.iter().find(|item| item.text == *text) {
                let moved = item.rect.top() - top;
                assert!((-1.0..=400.0).contains(&moved), "{text} moved by {moved}");
            }
        }
        let mark = bench.texts.iter().find(|item| {
            let own = item.text.starts_with("Question") || item.text.starts_with("Then");
            own && item.rect.top() > 0.0 && item.rect.top() < 400.0
        });
        last = mark.map(|item| (item.text.clone(), item.rect.top()));
    }
    bench.settle();
    assert!(!bench.view.thread.is_following());
}

#[test]
fn a_call_is_one_line_and_opens_where_it_stands() {
    let mut run = command("cargo test");
    run.output.push("running 3 tests\nok\n");
    run.exit_code = Some(0);
    let mut items = vec![user("u", "Test it"), call("c", run, ItemState::Done)];
    items.push(answer("a", "All pass.", ItemState::Done));
    let mut bench = Bench::with(items);
    let line = bench.at("cargo test");
    assert!(!bench.has("running 3 tests"));
    bench.press("Ran cargo test");
    bench.settle();
    assert_eq!(
        bench.at("cargo test"),
        line,
        "the line stays under the pointer"
    );
    assert!(bench.has("running 3 tests"));
    let below = bench.at("All pass.").top();
    assert!(below > bench.at("running 3 tests").bottom());
    bench.press("Ran cargo test");
    bench.settle();
    assert!(!bench.has("running 3 tests") && bench.at("All pass.").top() < below);
    bench.assert_idle();
}

#[test]
fn a_call_opens_within_a_fifth_of_a_second_or_at_once() {
    for still in [false, true] {
        let mut run = command("ls");
        run.output.push("a\nb\nc\nd\n");
        let mut bench = Bench::with(vec![
            call("c", run, ItemState::Done),
            answer("a", "Below", ItemState::Done),
        ]);
        if still {
            bench.ctx.all_styles_mut(|style| style.animation_time = 0.0);
            bench.settle();
        }
        let at = bench.place("Ran ls");
        bench.frame(vec![egui::Event::PointerMoved(at)]);
        bench.button(at, true);
        bench.button(at, false);
        let mut tops = Vec::new();
        for _ in 0..13 {
            bench.frame(Vec::new());
            tops.push(bench.at("Below").top());
        }
        let last = *tops.last().unwrap();
        assert!(
            tops.windows(2).all(|pair| pair[0] <= pair[1] + 0.5),
            "{tops:?}"
        );
        assert_eq!(tops[0] == last, still, "{tops:?}");
        bench.frames(30);
        assert_eq!(bench.at("Below").top(), last);
    }
}

#[test]
fn a_failed_call_shows_its_error_and_each_state_has_words() {
    let mut failed = command("make");
    failed.exit_code = Some(2);
    failed.error = Some("No rule to make target".into());
    let bench = Bench::with(vec![
        call("c1", failed, ItemState::Failed),
        call("c2", command("rm x"), ItemState::Refused),
        call("c3", command("sleep 9"), ItemState::Interrupted),
        answer("a", "I begin", ItemState::Interrupted),
    ]);
    assert!(bench.has("No rule to make target"));
    for words in [
        "failed, exit code 2",
        "refused",
        "interrupted",
        "Interrupted",
    ] {
        assert!(bench.has(words), "{words}");
    }
}

#[test]
fn a_running_command_shows_what_it_says() {
    let mut bench = Bench::with(vec![user("u", "Build")]);
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Item(call("c", command("make"), ItemState::Running)));
    bench.settle_text();
    bench.say(append("c", "compiling one\n"));
    bench.settle_text();
    assert!(bench.has("compiling one"));
    bench.press("Running make");
    bench.settle_text();
    for line in 0..80 {
        bench.say(append("c", &format!("step {line}\n")));
        bench.frame(Vec::new());
    }
    bench.settle_text();
    // The end of the output stays in view, in its own box.
    assert!(bench.has("step 79") && !bench.has("step 9\n"));
}

#[test]
fn a_changed_file_opens_as_a_difference_and_in_made() {
    let mut bench = Bench::with(vec![call(
        "c",
        edit("/work/project/src/a.rs", "one\ntwo\n", "one\n2\n"),
        ItemState::Done,
    )]);
    assert!(bench.has("src/a.rs") && bench.has("+1") && bench.has("-1"));
    bench.press("Edited src/a.rs");
    bench.settle();
    assert!(bench.has("two") && bench.has("2"));
    bench.press("Open src/a.rs");
    assert_eq!(
        bench.intents,
        [ChatIntent::OpenFile {
            path: "/work/project/src/a.rs".into(),
            line: None
        }]
    );
}

#[test]
fn links_go_to_the_tab() {
    let text = "[web](https://example.org/x) and [file](src/a.rs#L7) and [abs](/work/project/b.rs)";
    let mut bench = Bench::with(vec![answer("a", text, ItemState::Done)]);
    for (word, letters) in [("web", 1.0), ("file", 1.0), ("abs", 1.0)] {
        let line = bench.at("web and file and abs");
        let share = "web and file and abs".find(word).unwrap() as f32 / 20.0;
        let at = Pos2::new(
            line.left() + line.width() * share + 8.0 * letters,
            line.center().y,
        );
        bench.click(at);
    }
    let file = |path: &str, line| ChatIntent::OpenFile {
        path: path.into(),
        line,
    };
    assert_eq!(
        bench.intents,
        [
            ChatIntent::OpenLink("https://example.org/x".into()),
            file("/work/project/src/a.rs", Some(7)),
            file("/work/project/b.rs", None),
        ]
    );
}

#[test]
fn text_can_be_selected_and_only_in_one_place() {
    let mut bench = Bench::with(vec![
        user("u", "Words of the user"),
        answer("a", "Words of the agent", ItemState::Done),
    ]);
    for (text, start) in [("Words of the agent", 0.0), ("Words of the user", 0.0)] {
        let rect = bench.at(text);
        let from = Pos2::new(rect.left() + start, rect.center().y);
        let to = Pos2::new(rect.right() + 3.0, rect.center().y);
        bench.frame(vec![egui::Event::PointerMoved(from)]);
        bench.button(from, true);
        bench.frame(vec![egui::Event::PointerMoved(to)]);
        bench.button(to, false);
        bench.frame(vec![egui::Event::Copy]);
        assert_eq!(bench.copied.take().as_deref(), Some(text));
    }
}

#[test]
fn an_image_opens_large_and_one_from_elsewhere_loads_only_when_asked() {
    let mut message = UserMessage {
        text: "See".into(),
        ..UserMessage::default()
    };
    message.images = vec![picture(200, 100)];
    let mut bench = Bench::with(vec![
        Item::new("u", ItemKind::User(message), ItemState::Done),
        answer(
            "a",
            "![shot](https://example.org/shot.png)",
            ItemState::Done,
        ),
    ]);
    bench.press("Open image screen.png");
    let opened = bench.intents.pop();
    assert!(
        matches!(opened, Some(ChatIntent::OpenImage(_))),
        "{opened:?}"
    );
    assert!(bench.intents.is_empty() && bench.has("Image from example.org"));
    bench.press("Load image");
    let address = "https://example.org/shot.png";
    assert_eq!(bench.intents, [ChatIntent::LoadImage(address.into())]);
    let ImageSource::Data { bytes, .. } = picture(80, 80).source else {
        unreachable!()
    };
    bench.view.image_loaded(address, Some(bytes));
    bench.settle();
    assert!(bench.control("Open image").is_some() && !bench.has("Image from"));
    // One that cannot be read says so.
    bench.say(Event::Item(answer(
        "b",
        "![x](nowhere.png)",
        ItemState::Done,
    )));
    bench.settle();
    assert!(bench.has("cannot be shown"));
}

#[test]
fn a_page_offers_the_browser_only_when_there_is_one() {
    let items = || {
        vec![call(
            "c",
            edit("/work/project/report.html", "", "<p>1</p>"),
            ItemState::Done,
        )]
    };
    let mut bench = Bench::with(items());
    bench.press("Open page");
    bench.press("Open source");
    let path = PathBuf::from("/work/project/report.html");
    assert_eq!(
        bench.intents,
        [
            ChatIntent::OpenPage(path.clone()),
            ChatIntent::OpenFile { path, line: None }
        ]
    );
    bench.browser = false;
    bench.frames(2);
    assert!(bench.control("Open page").is_none() && bench.control("Open source").is_some());
}

#[test]
fn a_page_that_does_not_open_says_why_in_its_place() {
    let mut bench = Bench::with(vec![call(
        "c",
        edit("/work/project/report.html", "", "<p>1</p>"),
        ItemState::Done,
    )]);
    let path = PathBuf::from("/work/project/report.html");
    bench.view.page_failed(path, "The page is missing");
    bench.frames(2);
    let line = bench.at("The page is missing");
    let button = bench.control("Open source").unwrap().rect;
    assert!(line.left() > button.right() && line.center().y - button.center().y < 4.0);
    // Another try takes it back.
    bench.press("Open page");
    bench.frames(2);
    assert!(!bench.has("The page is missing"));
}

#[test]
fn a_subagent_opens_and_leads_back_to_the_same_place() {
    let mut bench = Bench::with(long(40));
    for event in tasks() {
        bench.say(event);
    }
    bench.settle_text();
    bench.wheel(Pos2::new(500.0, 200.0), 700.0);
    bench.settle_text();
    let before = above_field(&bench);
    bench.press("Subagent: Find the callers");
    bench.settle_text();
    assert!(bench.has("Find every caller of Parser::finish"));
    assert!(bench.has("Three places call it.") && bench.has("Searched for"));
    assert!(!bench.has(&before[0].text));
    bench.key(Key::Escape);
    bench.settle_text();
    for item in &before {
        assert_eq!(bench.at(&item.text), item.rect);
    }
    let follow = |open| Action::Follow {
        task: "t1".into(),
        open,
    };
    assert_eq!(bench.taken(), [follow(true), follow(false)]);
}

#[test]
fn a_background_command_shows_its_output_and_stops_where_it_can() {
    let mut bench = Bench::with(vec![user("u", "Serve")]);
    for event in tasks() {
        bench.say(event);
    }
    bench.frames(3);
    bench.press("Command: Development server");
    bench.say(Event::TaskOutput {
        id: "t2".into(),
        text: "listening on 8080\n".into(),
    });
    bench.settle_text();
    assert!(bench.has("npm run dev") && bench.has("listening on 8080"));
    bench.press("Stop");
    assert!(bench.taken().contains(&Action::StopTask("t2".into())));
    let mut ended = bench.chat.task(&"t2".into()).unwrap().clone();
    ended.state = made_chat::TaskState::Stopped;
    ended.ended = Some(std::time::SystemTime::now());
    bench.say(Event::Task(ended));
    bench.settle_text();
    assert!(bench.has("stopped") && bench.control("Stop").is_none());
    // It stays readable.
    bench.press("Back to the conversation");
    bench.press("2 finished tasks");
    bench.settle_text();
    assert!(bench.has("Development server"));
}

#[test]
fn the_states_of_a_connection_are_distinct() {
    let mut bench = Bench::connecting(FakeAgent::silent());
    assert!(bench.has("Starting Agent"));
    bench.say(Event::Activity(Activity::Loading));
    bench.frames(2);
    assert!(bench.has("Loading the conversation"));
    bench.open(Vec::new(), false);
    assert!(bench.has("What are we building?"));
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Item(answer("a", "I begin with", ItemState::Running)));
    bench.settle_text();
    assert!(bench.has("Working"));
    bench.say(Event::Activity(Activity::Ended(Reason::Ended.into())));
    bench.settle();
    assert!(bench.has("I begin with") && bench.has("Interrupted"));
    assert!(bench.has("Agent stopped unexpectedly"));
    bench.press("Reconnect");
    assert_eq!(bench.intents, [ChatIntent::Reopen]);
    bench.chat.reopen();
    bench.frames(3);
    assert!(bench.has("Connecting again") && bench.has("I begin with"));
}

#[test]
fn an_old_version_and_a_missing_sign_in_lead_to_the_terminal() {
    let old = Reason::TooOld {
        needed: "2.1.0",
        installed: "1.0.88".into(),
    };
    for (reason, words) in [
        (old, vec!["1.0.88", "2.1.0"]),
        (Reason::SignedOut, vec!["Sign in to"]),
    ] {
        let mut bench = Bench::connecting(FakeAgent::silent());
        bench.say(Event::Activity(Activity::Ended(reason.into())));
        bench.frames(3);
        for words in words {
            assert!(bench.has(words), "{words}");
        }
        bench.press("Open terminal");
        assert_eq!(bench.intents, [ChatIntent::UseTerminal]);
    }
}

#[test]
fn every_control_is_reached_with_tab_and_has_a_name() {
    let mut run = command("ls");
    run.output.push("a\n");
    let mut bench = Bench::with(vec![
        user("u", "List"),
        call("c", run, ItemState::Done),
        answer("a", "A [link](src/a.rs) here", ItemState::Done),
    ]);
    bench.say(super::pictures::options());
    bench.say(commands());
    bench.frames(3);
    let mut names = Vec::new();
    for _ in 0..14 {
        bench.key(Key::Tab);
        bench.frames(2);
        let name = bench.focused_name();
        assert!(!name.is_empty(), "no name after {names:?}");
        if names.first() == Some(&name) {
            break;
        }
        names.push(name);
    }
    for expected in [
        "Messages",
        "Ran ls",
        "Message Agent",
        "Add images or files",
        "Model: Large 5",
        "Permissions: Ask first",
    ] {
        assert!(
            names.iter().any(|name| name.starts_with(expected)),
            "{expected} not in {names:?}"
        );
    }
    // Back again as well.
    let forward = bench.focused_name();
    bench.key_with(Key::Tab, Modifiers::SHIFT);
    bench.key(Key::Tab);
    bench.frames(2);
    assert_eq!(bench.focused_name(), forward);
}

#[test]
fn the_list_scrolls_with_the_keyboard() {
    let mut bench = Bench::with(long(60));
    bench.enter();
    bench.key(Key::PageUp);
    bench.settle();
    assert!(!bench.view.thread.is_following() && bench.writes());
    bench.key(Key::PageDown);
    bench.key(Key::PageDown);
    bench.settle();
    assert!(bench.view.thread.is_following());
}

#[test]
fn hidden_characters_of_a_command_are_visible() {
    let bench = Bench::with(vec![call(
        "c",
        command("echo \u{202e}abc\u{200b}"),
        ItemState::Done,
    )]);
    assert!(bench.has("\\u{202E}") && bench.has("\\u{200B}"));
}

#[test]
fn a_document_that_fails_shows_its_text_and_the_chat_goes_on() {
    let mut bench = Bench::with(vec![
        user("u", "Tell me"),
        answer("a", "Some **bold** words", ItemState::Done),
        answer("b", "Another", ItemState::Done),
    ]);
    bench.view.thread.body_mut("a").unwrap().fail_documents();
    bench.settle();
    assert!(bench.has("Some **bold** words") && bench.has("could not be laid out"));
    assert!(bench.has("Another"));
    bench.assert_idle();
}

#[test]
fn the_corner_of_the_switch_and_the_globe_stays_free() {
    for width in [480.0, 720.0, 900.0, 1280.0] {
        for open in [false, true] {
            let mut bench = Bench::with(long(60));
            bench.size = egui::vec2(width, 480.0);
            for event in tasks() {
                bench.say(event);
            }
            bench.frames(3);
            if open {
                bench.press("Command: Development server");
            } else {
                bench.view.thread.scroll(Scroll::Page(-2.0));
            }
            let corner = Rect::from_min_max(Pos2::new(width - 60.0, 0.0), Pos2::new(width, 32.0));
            for _ in 0..12 {
                bench.wheel(Pos2::new(width / 2.0, 200.0), 7.0);
                for item in &bench.texts {
                    assert!(!item.seen.intersects(corner), "{width}: {}", item.text);
                }
                for control in &bench.controls {
                    // The list and its rows are cut off there, as their
                    // texts show; a name of it tells the whole place.
                    let whole = control.rect.width() > width * 0.8 || control.name == "Copy code";
                    assert!(
                        whole || !control.rect.intersects(corner),
                        "{width}: {control:?}"
                    );
                }
            }
        }
    }
}
