//! What the conversation shows, and that nothing moves that is being read.

use made_chat::{ItemId, Plan, PlanStep, Reason, StepState, Task, TaskKind, TaskState};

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
        answer("b", "I look for it.", ItemState::Done),
        call("c", read, ItemState::Done),
        answer("a", "It begins **here**.", ItemState::Done),
        plan("p"),
        notice("n", NoticeKind::Error, "The answer was cut off"),
        unknown("x", "hologram"),
        user("u2", "Thanks"),
    ]);
    bench.size.y = 1000.0;
    bench.frames(3);
    let order = [
        "Look at this",
        "Thought",
        "I look for it",
        "src/main.rs",
        "It begins",
        "Tasks \u{b7} 1 of 3",
        "The answer was cut off",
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
        answer("b1", "Then", ItemState::Done),
        call("c2", command("rm x"), ItemState::Refused),
        answer("b2", "And", ItemState::Done),
        call("c3", command("sleep 9"), ItemState::Interrupted),
        answer("a", "I begin", ItemState::Interrupted),
    ]);
    assert!(bench.has("No rule to make target"));
    for words in ["exit code 2", "refused", "interrupted", "Interrupted"] {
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
    assert!(bench.has("src/a.rs") && bench.has("+1") && bench.has("\u{2212}1"));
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
    assert!(bench.intents.is_empty() && bench.has("From example.org") && bench.has("shot"));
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

/// The agent makes a page in a folder of its own.
fn made_page(bench: &mut Bench) -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("report.html");
    std::fs::write(&path, "<p>1</p>").unwrap();
    bench.folder = folder.path().to_path_buf();
    let change = edit(path.to_str().unwrap(), "", "<p>1</p>");
    bench.say(Event::Item(call("c", change, ItemState::Done)));
    bench.settle();
    (folder, path)
}

#[test]
fn a_page_that_is_not_made_yet_has_no_card() {
    let mut bench = Bench::with(Vec::new());
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("report.html");
    bench.folder = folder.path().to_path_buf();
    let change = edit(path.to_str().unwrap(), "", "<p>1</p>");
    bench.say(Event::Item(call("c", change.clone(), ItemState::Running)));
    bench.settle();
    assert!(bench.has("report.html") && !bench.has("Not there any more"));
    assert!(bench.control("Open source").is_none());
    std::fs::write(&path, "<p>1</p>").unwrap();
    bench.say(Event::ItemState {
        id: "c".into(),
        state: ItemState::Done,
    });
    bench.settle();
    assert!(bench.control("Open source").is_some());
}

#[test]
fn a_page_offers_the_browser_only_when_there_is_one() {
    let mut bench = Bench::with(Vec::new());
    let (_kept, path) = made_page(&mut bench);
    bench.press("Open beside chat");
    bench.press("Open source");
    assert_eq!(
        bench.intents,
        [
            ChatIntent::OpenPage(path.clone()),
            ChatIntent::OpenFile { path, line: None }
        ]
    );
    bench.browser = false;
    bench.frames(2);
    assert!(bench.control("Open beside chat").is_none() && bench.control("Open source").is_some());
}

#[test]
fn a_page_that_does_not_open_says_why_in_its_place() {
    let mut bench = Bench::with(Vec::new());
    let (_kept, path) = made_page(&mut bench);
    bench.view.page_failed(path, "The page is missing");
    bench.frames(2);
    let line = bench.at("The page is missing");
    let button = bench.control("Open source").unwrap().rect;
    assert!(line.right() < button.left() && (line.center().y - button.center().y).abs() < 14.0);
    // Another try takes it back.
    bench.press("Open beside chat");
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
    assert!(
        !bench.texts.iter().any(|text| text.text == "Stop"),
        "the stop in the bar is an icon with a tooltip"
    );
    let stop = Action::StopTask("t2".into());
    let at = bench.place("Stop");
    bench.click(at);
    bench.wait(0.5);
    assert!(bench.has("Stop it?"));
    // A second press on the same place takes it back.
    bench.click(at);
    assert!(!bench.has("Stop it?") && !bench.taken().contains(&stop));
    bench.press("Stop");
    bench.wait(0.5);
    bench.press("Confirm stop");
    assert!(bench.taken().contains(&stop) && !bench.has("Stop it?"));
    let mut ended = bench.chat.task(&"t2".into()).unwrap().clone();
    ended.state = made_chat::TaskState::Stopped;
    ended.ended = Some(std::time::SystemTime::now());
    bench.say(Event::Task(ended));
    bench.settle_text();
    assert!(bench.has("stopped") && bench.control("Stop").is_none());
    // It stays readable.
    bench.press("Back to the conversation");
    assert!(bench.control("Subagent: Find the callers").is_some());
    assert!(bench.control("Command: Development server").is_none());
    bench.press("All commands, 1");
    bench.settle_text();
    assert!(bench.has("npm run dev") && bench.has("stopped"));
    bench.press("Command: Development server");
    bench.settle_text();
    assert!(bench.has("listening on 8080") && bench.control("All commands, 1").is_some());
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
    assert!(bench.has("Writing the answer…"));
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
                    assert!(!item.seen.intersects(corner), "{width}: {item:?}");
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

/// A subagent and the call that started it.
fn subagent(bench: &mut Bench, id: &str, change: impl FnOnce(&mut Task)) {
    let mut task = Task::new(id, TaskKind::Subagent, format!("Work of {id}").as_str());
    task.name = Some(id.into());
    change(&mut task);
    bench.say(Event::Task(task));
    let mut tool = Tool::new(ToolUse::Delegate("A task".into()));
    tool.task = Some(id.into());
    let call = call(&format!("call-{id}"), tool, ItemState::Done);
    bench.say(Event::Item(call));
}

#[test]
fn what_works_stands_above_the_field_and_what_the_agent_waits_for_in_the_conversation_too() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    subagent(&mut bench, "explorer", |task| {
        task.model = Some("Haiku".into());
    });
    subagent(&mut bench, "builder", |task| task.background = true);
    bench.say(Event::Task(Task::new(
        "s",
        TaskKind::Command("npm run dev".into()),
        "",
    )));
    bench.frames(3);
    let field = bench.control("Attach").or(bench.control("Add")).unwrap();
    let field = field.rect.top();
    let places = |bench: &Bench, of: &str| -> Vec<Rect> {
        let known = bench.controls.iter();
        let known = known.filter(|it| it.role != accesskit::Role::Label && it.name.starts_with(of));
        let mut places: Vec<Rect> = known.map(|it| it.rect).collect();
        places.sort_by(|a, b| a.top().total_cmp(&b.top()));
        places
    };
    let explorer = places(&bench, "Subagent: explorer");
    let [card, explorer] = explorer[..] else {
        panic!("{explorer:?}")
    };
    let builder = places(&bench, "Subagent: builder");
    let [builder] = builder[..] else {
        panic!("{builder:?}")
    };
    let command = bench.control("Command: npm run dev").unwrap().rect;
    assert!(card.height() > 50.0 && card.bottom() < builder.top());
    assert_eq!(explorer.top(), builder.top());
    assert!(builder.bottom() < field && command.top() == builder.top());
    assert!(bench.has("Started in the background:"));
    // Nothing is said of a model or an effort that the agent did not tell.
    let name = |bench: &Bench, of: &str| bench.control(of).unwrap().name.clone();
    let explorer = name(&bench, "Subagent: explorer");
    assert!(explorer.contains("explorer, Work of explorer, Haiku, "));
    let builder = name(&bench, "Subagent: builder");
    assert!(builder.starts_with("Subagent: builder, Work of builder, "));
    assert!(!builder.contains("Haiku") && !builder.to_lowercase().contains("effort"));
    assert!(builder.contains("in the background") && !explorer.contains("in the background"));
    // Done, it stands where it was started.
    subagent(&mut bench, "builder", |task| {
        task.background = true;
        task.state = TaskState::Done;
    });
    bench.frames(3);
    assert!(bench.control("Subagent: builder").unwrap().rect.height() > 50.0);
    assert!(bench.control("Command: npm run dev").is_some());
}

#[test]
fn a_subagent_without_a_place_in_the_conversation_stands_above_the_field() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    let task = Task::new("t", TaskKind::Subagent, "Look around");
    bench.say(Event::Task(task));
    bench.frames(3);
    assert!(bench.has("Look around") && bench.control("Subagent: Look around").is_some());
}

fn steps(states: &[StepState]) -> Item {
    let steps = states.iter().enumerate().map(|(index, state)| PlanStep {
        text: format!("Part {index}").as_str().into(),
        state: *state,
    });
    let plan = Plan {
        text: "".into(),
        steps: steps.collect(),
    };
    Item::new("steps", ItemKind::Plan(plan), ItemState::Done)
}

#[test]
fn the_step_at_work_stays_in_sight_until_no_step_is_left() {
    use StepState::{Done, Dropped, Open, Running};
    let mut bench = Bench::with(vec![
        user("u", "Go"),
        steps(&[Done, Running, Open, Dropped]),
    ]);
    bench.say(Event::Activity(Activity::Working));
    bench.settle_text();
    let control = bench.control("Task at work").unwrap();
    assert!(control.name.contains("Part 1, 1 of 3 done"));
    for item in long(20) {
        bench.say(Event::Item(item));
    }
    bench.settle_text();
    assert!(bench.control("Task at work").is_some());
    // The agent stopped, and the step is still to do.
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.settle();
    assert!(bench.control("Task at work").is_none());
    let control = bench.control("Task to do").unwrap();
    assert!(control.name.contains("Part 1, 1 of 3 done"));
    bench.say(Event::Item(steps(&[Done, Done, Done, Dropped])));
    bench.settle();
    assert!(bench.control("Task ").is_none(), "nothing is left");
}

#[test]
fn the_step_at_work_opens_the_list_and_leaves_the_conversation_where_it_is() {
    use StepState::{Done, Open, Running};
    let mut items = vec![user("u", "Go"), steps(&[Done, Running, Open])];
    items.extend(long(20));
    let mut bench = Bench::with(items);
    bench.say(Event::Activity(Activity::Working));
    bench.settle_text();
    let pill = "Task at work";
    assert!(!bench.has("Part 0") && bench.view.thread.is_following());
    bench.press(pill);
    bench.settle_text();
    assert!(bench.has("Part 0") && bench.has("Part 2"));
    assert!(bench.view.thread.is_following(), "the conversation moved");
    // It is as new as the list of the agent.
    bench.say(Event::Item(steps(&[Done, Done, Running, Open])));
    bench.settle_text();
    assert!(bench.has("Part 3") && bench.control(pill).unwrap().name.contains("2 of 4"));
    bench.press(pill);
    bench.settle_text();
    assert!(!bench.has("Part 0"), "a second press closes it");
    bench.press(pill);
    bench.settle_text();
    assert!(bench.has("Part 0"));
    bench.say(Event::Item(steps(&[Done; 4])));
    bench.settle_text();
    assert!(!bench.has("Part 0") && bench.control(pill).is_none());
    // Nor does it come back by itself with the next list.
    bench.say(Event::Item(steps(&[Done, Running])));
    bench.settle_text();
    assert!(!bench.has("Part 0") && bench.control(pill).is_some());
}

#[test]
fn the_keyboard_opens_and_closes_the_list_of_steps() {
    let mut bench = Bench::with(vec![
        user("u", "Go"),
        steps(&[StepState::Done, StepState::Running]),
    ]);
    bench.say(Event::Activity(Activity::Working));
    bench.settle_text();
    for _ in 0..30 {
        if bench.focused_name().starts_with("Task at work") {
            break;
        }
        bench.key(Key::Tab);
    }
    assert!(bench.focused_name().starts_with("Task at work"));
    bench.key(Key::Enter);
    bench.settle_text();
    assert!(bench.has("Part 0"));
    bench.key(Key::Escape);
    bench.settle_text();
    assert!(!bench.has("Part 0"));
    assert!(bench.focused_name().starts_with("Task at work"));
    assert_eq!(*bench.chat.activity(), Activity::Working);
}

#[test]
fn a_long_list_of_steps_opens_at_the_one_at_work_and_scrolls() {
    let mut states = vec![StepState::Done; 40];
    states.push(StepState::Running);
    states.extend([StepState::Open; 20]);
    let mut bench = Bench::with(vec![user("u", "Go"), steps(&states)]);
    bench.say(Event::Activity(Activity::Working));
    bench.settle_text();
    bench.press("Task at work");
    bench.settle_text();
    let seen = |bench: &Bench, name: &str| {
        let screen = Rect::from_min_size(Pos2::ZERO, bench.size);
        let mut rows = bench.controls.iter();
        rows.any(|row| row.name == name && screen.contains_rect(row.rect))
    };
    assert!(seen(&bench, "Part 40, at work") && !seen(&bench, "Part 0, done"));
    assert!(bench.has("40 of 61"), "how far it is stays in sight");
    let list = bench.control("Tasks").unwrap().rect;
    bench.wheel(list.center(), 9000.0);
    bench.settle_text();
    assert!(seen(&bench, "Part 0, done"));
}

#[test]
fn a_list_that_the_agent_emptied_brings_back_no_older_one() {
    use StepState::{Done, Open, Running};
    let named = |id: &str, states: &[StepState]| {
        let mut item = steps(states);
        item.id = id.into();
        item
    };
    let mut bench = Bench::with(vec![
        named("old", &[Done, Open]),
        user("u", "Go"),
        named("new", &[Done, Running]),
    ]);
    // The call that renews a list begins without one.
    let mut begun = named("next", &[]);
    begun.state = ItemState::Running;
    bench.say(Event::Item(begun));
    bench.settle();
    assert!(bench.control("Task to do: Part 1, 1 of 2").is_some());
    bench.say(Event::Item(named("new", &[])));
    bench.settle();
    assert!(bench.control("Task ").is_none());
    bench.say(Event::Item(answer("a", "That is all.", ItemState::Done)));
    bench.settle();
    assert!(bench.control("Task ").is_none());
}

#[test]
fn a_list_that_the_mouse_closed_does_not_take_the_keys() {
    let mut bench = Bench::with(vec![user("u", "Go"), steps(&[StepState::Open])]);
    bench.enter();
    bench.press("Task to do");
    bench.settle();
    assert!(bench.has("0 of 1") && bench.control("Tasks").is_some());
    bench.click(Pos2::new(5.0, 5.0));
    bench.settle();
    assert!(!bench.focused_name().starts_with("Task to do"));
}

#[test]
fn a_second_press_closes_the_list_of_steps_in_a_low_chat() {
    for height in [230.0, 250.0, 270.0, 300.0, 480.0] {
        let states = [StepState::Done, StepState::Open, StepState::Open];
        let mut bench = Bench::with(vec![user("u", "Go"), steps(&states)]);
        bench.size = egui::vec2(420.0, height);
        bench.settle();
        let row = "Part 1, to do";
        let is_open = |bench: &Bench| bench.controls.iter().any(|it| it.name == row);
        bench.press("Task to do");
        bench.settle();
        assert!(is_open(&bench), "{height}");
        bench.press("Task to do");
        bench.settle();
        assert!(!is_open(&bench), "{height}");
    }
}

#[test]
fn steps_are_one_line_of_the_conversation_that_opens() {
    use StepState::{Done, Dropped, Open, Running};
    let mut bench = Bench::with(vec![user("u", "Go"), steps(&[Done, Running, Open])]);
    let line = "Tasks \u{b7} 1 of 3";
    assert!(bench.has(line) && !bench.has("Part 0"));
    bench.press(line);
    bench.settle();
    assert!(bench.has("Part 0") && bench.has("Part 2"));
    // It stays open while the agent changes it.
    bench.say(Event::Item(steps(&[Done, Done, Running])));
    bench.settle();
    assert!(bench.has("Tasks \u{b7} 2 of 3") && bench.has("Part 0"));
    let bench = Bench::with(vec![user("u", "Go"), steps(&[Dropped, Dropped])]);
    assert!(bench.has("Tasks dropped") && !bench.has("Part 0"));
}

#[test]
fn steps_that_are_all_done_are_one_line_that_opens() {
    use StepState::{Done, Dropped};
    let mut bench = Bench::with(vec![user("u", "Go"), steps(&[Done, Done, Dropped])]);
    assert!(bench.has("2 tasks done") && !bench.has("Part 0"));
    bench.press("2 tasks done");
    bench.settle();
    assert!(bench.has("Part 0") && bench.has("Part 2") && bench.has("2 of 2"));
}

#[test]
fn a_failed_command_shows_the_end_of_what_it_said_once() {
    let mut failed = command("cargo test");
    failed.exit_code = Some(101);
    for line in 0..30 {
        failed.output.push(&format!("line {line}\n"));
    }
    failed.output.push("error: test failed\n");
    let mut bench = Bench::with(vec![call("c", failed, ItemState::Failed)]);
    assert!(bench.has("error: test failed") && !bench.has("line 3\n"));
    let count = |bench: &Bench| {
        let texts = bench.texts.iter();
        let texts = texts.map(|item| item.text.matches("error: test failed").count());
        texts.sum::<usize>()
    };
    assert_eq!(count(&bench), 1);
    let name = &bench.control("Ran cargo test").unwrap().name;
    assert!(name.contains("failed, exit code 101"), "{name}");
    bench.press("Ran cargo test");
    bench.settle();
    assert_eq!(count(&bench), 1);
}

#[test]
fn a_code_block_shows_the_file_that_it_names_or_its_language() {
    let text = "```rust:src/Main.rs\nlet a = 1;\n```\n\n```toml\nb = 2\n```\n\n```\nc\n```\n";
    let mut bench = Bench::with(vec![answer("a", text, ItemState::Done)]);
    bench.settle();
    assert!(bench.at("src/Main.rs").bottom() < bench.at("let a = 1;").top());
    assert!(bench.at("toml").bottom() < bench.at("b = 2").top());
}

#[test]
fn an_image_that_a_text_names_shows_once_with_its_name() {
    let text = "Before\n\n![The plan](https://example.org/plan.png)\n\nAfter";
    let mut bench = Bench::with(vec![answer("a", text, ItemState::Done)]);
    bench.settle();
    let named = bench.texts.iter();
    let named = named.filter(|item| item.text.contains("The plan")).count();
    assert_eq!(named, 1);
    assert!(bench.at("The plan").top() > bench.at("After").top());
}

/// Rests the pointer on `control`.
fn rest(bench: &mut Bench, control: &str) {
    let at = bench.place(control);
    bench.frame(vec![egui::Event::PointerMoved(at)]);
    bench.wait(0.4);
    bench.frames(3);
}

fn away(bench: &mut Bench) {
    bench.frame(vec![egui::Event::PointerMoved(Pos2::new(5.0, 5.0))]);
    bench.frames(2);
    bench.wait(0.4);
    bench.frames(3);
}

fn server(id: &str, line: &str) -> Event {
    let kind = TaskKind::Command(line.into());
    let mut task = Task::new(id, kind, "");
    task.can_stop = true;
    task.output.push("starting\nready on 5173\n");
    Event::Task(task)
}

#[test]
fn a_pill_opens_what_its_task_does_under_the_pointer() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.say(server("s", "npm run dev"));
    subagent(&mut bench, "builder", |task| {
        task.background = true;
        task.model = Some("Sonnet".into());
    });
    let test = command("cargo test");
    let step = call("step", test, ItemState::Running);
    bench.say(Event::Item(step.of("builder".into())));
    bench.settle_text();
    assert!(bench.has("Work of builder"));
    assert!(!bench.has("Sonnet") && !bench.has("ready on 5173"));
    rest(&mut bench, "Subagent: builder");
    assert!(bench.has("Sonnet"));
    away(&mut bench);
    assert!(!bench.has("Sonnet"));
    rest(&mut bench, "Command: npm run dev");
    assert!(bench.has("ready on 5173"));
    // The pointer goes into it, and it stays.
    rest(&mut bench, "Stop npm run dev");
    bench.wait(1.0);
    assert!(bench.has("ready on 5173"));
}

#[test]
fn task_status_marks_stay_aligned_after_the_duration() {
    let now = std::time::SystemTime::now();
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.size.x = 760.0;
    for (name, seconds) in [("alpha", 65), ("beta", 3725)] {
        subagent(&mut bench, name, |task| {
            task.background = true;
            task.can_stop = true;
            task.model = Some("DeepSeek V4.1 Flash 1214".into());
            task.started = now.checked_sub(Duration::from_secs(seconds));
        });
    }
    bench.settle_text();
    rest(&mut bench, "Subagent: alpha");
    let stops: Vec<Rect> = ["alpha", "beta"]
        .map(|name| bench.control(&format!("Stop {name}")).unwrap().rect)
        .to_vec();
    bench.drawing = Some(Vec::new());
    bench.frame(Vec::new());
    let drawn = bench.drawing.take().unwrap();
    fn circles(shapes: &[egui::epaint::ClippedShape], found: &mut Vec<Pos2>) {
        fn visit(shape: &Shape, found: &mut Vec<Pos2>) {
            match shape {
                Shape::Circle(circle) => found.push(circle.center),
                Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
                _ => {}
            }
        }
        for clipped in shapes {
            visit(&clipped.shape, found);
        }
    }
    let mut found = Vec::new();
    circles(&drawn, &mut found);
    found.sort_by(|a, b| a.y.total_cmp(&b.y));
    found.dedup_by(|a, b| (*a - *b).length() < 0.5);
    let mut marks = Vec::new();
    for stop in &stops {
        let mark = found
            .iter()
            .find(|at| (at.y - stop.center().y).abs() < 2.0)
            .unwrap_or_else(|| panic!("a status mark in the row at {}", stop.center().y));
        marks.push(*mark);
    }
    assert!(
        (marks[0].x - marks[1].x).abs() < 0.5,
        "the marks share a column: {marks:?}"
    );
    let mut models = Vec::new();
    for (stop, mark) in stops.iter().zip(&marks) {
        let in_row = |text: &&Painted| (text.rect.center().y - stop.center().y).abs() < 2.0;
        let duration = bench
            .texts
            .iter()
            .find(|text| (text.text.contains(" min") || text.text.contains(" h")) && in_row(text))
            .unwrap_or_else(|| panic!("a duration in the row at {}", stop.center().y));
        assert!(
            mark.x > duration.rect.right(),
            "the status mark follows the duration: {:?} {mark:?}",
            duration.rect
        );
        let model = bench
            .texts
            .iter()
            .find(|text| text.text == "DeepSeek V4.1 Flash 1214" && in_row(text))
            .unwrap_or_else(|| panic!("a model in the row at {}", stop.center().y));
        assert!(model.rect.right() < duration.rect.left());
        models.push(model.rect);
    }
    assert!(
        (models[0].right() - models[1].right()).abs() < 0.5,
        "the models share a right edge whatever the counter says: {models:?}"
    );
}

#[test]
fn a_task_stops_from_its_row_after_a_question() {
    let stop = Action::StopTask("s1".into());
    let mut bench = Bench::with(vec![user("u", "Go")]);
    for (id, line) in [("s1", "npm run dev"), ("s2", "cargo watch")] {
        bench.say(server(id, line));
    }
    // Too many for a pill each.
    for index in 0..7 {
        bench.say(server(&format!("more{index}"), &format!("watch {index}")));
    }
    bench.settle_text();
    bench.press("9 commands");
    bench.settle_text();
    bench.press("Stop npm run dev");
    bench.frames(2);
    assert!(bench.has("Stop it?") && bench.control("Stop cargo watch").is_some());
    assert!(!bench.taken().contains(&stop));
    // A second press on the same place takes it back.
    let at = bench.place("Cancel");
    bench.click(at);
    assert!(!bench.has("Stop it?") && !bench.taken().contains(&stop));
    bench.press("Stop npm run dev");
    bench.wait(0.5);
    // The question outlasts the pointer.
    away(&mut bench);
    bench.press("Confirm stop");
    assert_eq!(
        bench.taken().iter().filter(|it| **it == stop).count(),
        1,
        "{:?}",
        bench.taken()
    );
    assert!(!bench.has("Stop it?"));
    // What the agent does not let stop has no control for it.
    let mut task = bench.chat.task(&"s2".into()).unwrap().clone();
    task.can_stop = false;
    bench.say(Event::Task(task));
    bench.frames(2);
    assert!(bench.has("cargo watch") && bench.control("Stop cargo watch").is_none());
}

#[test]
fn a_screen_reader_opens_a_task_and_confirms_its_stop() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    for index in 0..9 {
        bench.say(server(&format!("s{index}"), &format!("watch {index}")));
    }
    bench.settle_text();
    let click = |bench: &mut Bench, name: &str| {
        let control = bench.control(name).unwrap_or_else(|| panic!("no {name}"));
        let request = accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: control.id,
            data: None,
        };
        bench.frame(vec![egui::Event::AccessKitActionRequest(request)]);
        bench.settle_text();
    };
    // The keyboard was used last.
    bench.key(Key::Tab);
    click(&mut bench, "9 commands");
    click(&mut bench, "Stop watch 3");
    assert!(bench.has("Stop it?"));
    click(&mut bench, "Confirm stop");
    assert!(bench.taken().contains(&Action::StopTask("s3".into())));
    click(&mut bench, "Command: watch 5");
    assert!(bench.has("ready on 5173"));
}

#[test]
fn the_keyboard_opens_the_tasks_of_a_pill_and_leads_back() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    for (id, line) in [("s1", "npm run dev"), ("s2", "cargo watch")] {
        bench.say(server(id, line));
    }
    // Too many for a pill each.
    for index in 0..7 {
        bench.say(server(&format!("more{index}"), &format!("watch {index}")));
    }
    bench.settle_text();
    for _ in 0..40 {
        if bench.focused_name().starts_with("9 commands") {
            break;
        }
        bench.key(Key::Tab);
    }
    assert!(bench.focused_name().starts_with("9 commands"));
    bench.key(Key::Enter);
    bench.settle_text();
    assert!(bench.focused_name().starts_with("Command: npm run dev"));
    bench.key(Key::Tab);
    assert_eq!(bench.focused_name(), "Stop npm run dev");
    bench.key(Key::Enter);
    bench.frames(2);
    assert_eq!(bench.focused_name(), "Confirm stop");
    bench.key(Key::Escape);
    bench.frames(3);
    assert!(!bench.has("Stop it?") && !bench.has("ready on 5173"));
    assert!(bench.focused_name().starts_with("9 commands"));
    assert!(!bench.taken().contains(&Action::StopTask("s1".into())));
}

#[test]
fn several_tasks_of_a_kind_share_one_pill_in_any_width() {
    for width in [360.0, 500.0, 1000.0] {
        let mut bench = Bench::with(vec![user("u", "Go")]);
        bench.size.x = width;
        for index in 0..12 {
            bench.say(server(&format!("c{index}"), &format!("watch {index}")));
        }
        for index in 0..12 {
            subagent(&mut bench, &format!("agent{index}"), |task| {
                task.background = true;
                task.description = "".into();
                task.prompt = Some("Look for old names".into());
            });
        }
        bench.settle_text();
        let agents = bench.control("12 subagents").unwrap().rect;
        let commands = bench.control("12 commands").unwrap().rect;
        assert!(agents.right() < commands.left() && commands.right() < width);
        bench.press("12 subagents");
        bench.settle_text();
        assert!(bench.has("agent0") && bench.has("Look for old names"));
        assert!(!bench.has("watch 0"));
        let at = bench.place("Subagent: agent0");
        for _ in 0..4 {
            bench.wheel(at, -400.0);
        }
        bench.press("Subagent: agent11");
        bench.settle_text();
        assert!(bench.control("Back to the conversation").is_some());
        assert!(!bench.has("agent10"));
        bench.press("12 commands");
        bench.settle_text();
        assert!(bench.has("watch 0") && bench.has("watch 2"));
    }
}

#[test]
fn tasks_have_a_pill_each_while_they_fit() {
    let work = [
        "Find the callers",
        "Write the banner",
        "Review the forecast",
    ];
    for (width, count, agents, commands) in [
        (1000.0, 2, true, true),
        (1000.0, 3, true, false),
        (420.0, 3, false, false),
    ] {
        let mut bench = Bench::with(vec![user("u", "Go")]);
        bench.size.x = width;
        for (id, line) in [("s1", "npm run dev"), ("s2", "cargo watch")] {
            bench.say(server(id, line));
        }
        for (index, words) in work.iter().enumerate().take(count) {
            subagent(&mut bench, &format!("general{index}"), |task| {
                task.background = true;
                task.name = Some("general".into());
                task.description = (*words).into();
            });
        }
        bench.settle_text();
        let grouped = |name: &str| bench.control(name).is_some();
        let found = (
            grouped(&format!("{count} subagents")),
            grouped("2 commands"),
        );
        assert_eq!(found, (!agents, !commands), "{width} {count}");
        let strip = |control: &&Control| {
            control.name.starts_with("Subagent: ") || control.name.starts_with("Command: ")
        };
        for control in bench.controls.iter().filter(strip) {
            assert!(control.rect.right() <= width, "{width} {control:?}");
        }
        if agents {
            // Any of them opens the panel of all, which stays from one to
            // the next.
            let pills = bench.controls.iter().filter(strip);
            let pills = pills.filter(|control| control.name.starts_with("Subagent"));
            let places: Vec<Pos2> = pills.map(|control| control.rect.center()).collect();
            assert_eq!(places.len(), count);
            let shown = |bench: &Bench| {
                let rows = bench.controls.iter();
                let rows = rows.filter(|control| control.name.starts_with("Subagent"));
                rows.count() - count
            };
            bench.frame(vec![egui::Event::PointerMoved(places[0])]);
            bench.wait(0.4);
            bench.frames(3);
            assert_eq!(shown(&bench), count);
            for place in places {
                bench.frame(vec![egui::Event::PointerMoved(place)]);
                bench.wait(0.5);
                bench.frames(2);
                assert_eq!(shown(&bench), count);
            }
        }
    }
}

/// Nine commands that run: too many for a pill each.
fn nine_commands(bench: &mut Bench) {
    for index in 0..9 {
        bench.say(server(&format!("c{index}"), &format!("watch {index}")));
    }
    bench.settle_text();
}

fn fail(bench: &mut Bench, id: &str) {
    let mut task = bench.chat.task(&id.into()).unwrap().clone();
    task.state = made_chat::TaskState::Failed;
    task.ended = Some(std::time::SystemTime::now());
    bench.say(Event::Task(task));
    bench.frames(3);
}

#[test]
fn a_panel_that_is_closed_stays_closed_under_a_resting_pointer() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.say(Event::Activity(Activity::Working));
    nine_commands(&mut bench);
    let open = |bench: &Bench| bench.has("watch 0");
    rest(&mut bench, "9 commands");
    assert!(open(&bench));
    bench.key(Key::Escape);
    bench.wait(1.0);
    bench.frames(3);
    assert!(!open(&bench) && !bench.taken().contains(&Action::Stop));
    // Nothing is in the way of the agent's stop any more.
    bench.key(Key::Escape);
    bench.frames(2);
    assert!(bench.taken().contains(&Action::Stop));
    // A press keeps it open, the next one closes it.
    away(&mut bench);
    rest(&mut bench, "9 commands");
    let at = bench.place("9 commands");
    bench.click(at);
    bench.wait(1.0);
    bench.frames(2);
    assert!(open(&bench));
    bench.click(at);
    bench.wait(1.0);
    bench.frames(3);
    assert!(!open(&bench));
    // It opens again for a pointer that comes back.
    away(&mut bench);
    rest(&mut bench, "9 commands");
    assert!(open(&bench));
}

#[test]
fn several_failures_open_their_panel_and_are_then_seen() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    for id in ["f1", "f2"] {
        // The conversation names them, so no pill would.
        let mut tool = command("make");
        tool.task = Some(id.into());
        bench.say(Event::Item(call(&format!("i{id}"), tool, ItemState::Done)));
        bench.say(server(id, &format!("serve {id}")));
    }
    bench.settle_text();
    fail(&mut bench, "f1");
    fail(&mut bench, "f2");
    let pill = "Command: serve f2 and 1 more failed";
    assert!(bench.control(pill).is_some(), "{:?}", bench.controls);
    bench.press(pill);
    bench.settle_text();
    let rows = |bench: &Bench| {
        let names = bench.controls.iter().map(|control| control.name.as_str());
        let row = |name: &&str| name.starts_with("Command: serve") && *name != pill;
        names
            .filter(row)
            .filter(|name| name.contains("failed,") || name.contains(", failed"))
            .count()
    };
    assert!(rows(&bench) >= 2, "{:?}", bench.controls);
    bench.key(Key::Escape);
    bench.frames(4);
    assert!(bench.control("Command: serve f2 and").is_none());
    // Nothing opens by itself later.
    away(&mut bench);
    bench.wait(30.0);
    bench.say(server("s", "npm run dev"));
    bench.settle_text();
    assert!(!bench.has("ready on 5173"));
}

#[test]
fn a_look_at_what_runs_keeps_the_news_of_a_failure() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.say(server("s1", "npm run dev"));
    bench.say(server("s2", "cargo watch"));
    bench.settle_text();
    fail(&mut bench, "s2");
    let news = "Command: cargo watch failed";
    assert!(bench.control(news).is_some());
    let place = bench.place("Command: npm run dev");
    rest(&mut bench, "Command: npm run dev");
    bench.wait(1.0);
    bench.frames(3);
    assert!(bench.has("ready on 5173"));
    // The row of the panel has the same name.
    let mut controls = bench.controls.iter();
    assert!(controls.any(|control| {
        control.name.starts_with("Command: npm run dev") && control.rect.center() == place
    }));
    away(&mut bench);
    assert!(bench.control(news).is_some());
}

#[test]
fn a_key_that_is_held_does_not_confirm_a_stop() {
    let hold = |bench: &mut Bench| {
        for _ in 0..4 {
            bench.time += 0.5;
            // The first is new, the others repeat until the key goes up.
            bench.frame(vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
    };
    let release = |bench: &mut Bench| {
        bench.frame(vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    };
    let tab_to = |bench: &mut Bench, name: &str| {
        for _ in 0..40 {
            if bench.focused_name().starts_with(name) {
                return;
            }
            bench.key(Key::Tab);
        }
        panic!("{name} not reached");
    };
    for in_panel in [true, false] {
        let mut bench = Bench::with(vec![user("u", "Go")]);
        nine_commands(&mut bench);
        let stop = Action::StopTask("c0".into());
        if in_panel {
            tab_to(&mut bench, "9 commands");
            bench.key(Key::Enter);
            bench.settle_text();
            tab_to(&mut bench, "Stop watch 0");
        } else {
            bench.press("9 commands");
            bench.settle_text();
            bench.press("Command: watch 0");
            bench.settle_text();
            tab_to(&mut bench, "Stop");
        }
        hold(&mut bench);
        assert!(bench.has("Stop it?") && !bench.taken().contains(&stop));
        release(&mut bench);
        bench.wait(0.5);
        assert_eq!(bench.focused_name(), "Confirm stop");
        hold(&mut bench);
        release(&mut bench);
        let stops = bench.taken().iter().filter(|it| **it == stop).count();
        assert_eq!(stops, 1, "{in_panel}");
        let left = bench.control("Back to the conversation").is_some();
        assert_eq!(left, !in_panel, "it opened the task");
        if !in_panel {
            // There the button asks again.
            continue;
        }
        // The keyboard stays where it was.
        assert!(bench.focused_name().starts_with("Command: watch 0"));
    }
}

#[test]
fn step_failure_and_tasks_fit_in_a_narrow_window() {
    for width in [360.0, 420.0, 500.0, 600.0, 1000.0] {
        for failures in [1, 2] {
            let mut items = vec![user("u", "Go"), plan("p")];
            items.extend(long(40));
            let mut bench = Bench::with(items);
            bench.size.x = width;
            bench.say(Event::Activity(Activity::Working));
            for index in 0..3 + failures {
                bench.say(server(&format!("c{index}"), &format!("watch {index}")));
            }
            for index in 0..3 {
                subagent(&mut bench, &format!("agent{index}"), |task| {
                    task.background = true;
                });
            }
            bench.settle_text();
            for index in 0..failures {
                fail(&mut bench, &format!("c{index}"));
            }
            bench.settle_text();
            let case = format!("{width} {failures}");
            assert!(bench.control("Task at work").is_some(), "{case}");
            let line = bench.control("Task at work").unwrap().rect.center().y;
            let on_line = |control: &&Control| (control.rect.center().y - line).abs() < 1.0;
            let mut pills: Vec<Rect> = bench
                .controls
                .iter()
                .filter(on_line)
                .map(|c| c.rect)
                .collect();
            pills.sort_by(|a, b| a.left().total_cmp(&b.left()));
            assert!(pills.len() >= 4, "{case}: {pills:?}");
            assert!(
                pills.iter().all(|pill| pill.right() <= width),
                "{case}: {pills:?}"
            );
            let apart = pills
                .windows(2)
                .all(|pair| pair[0].right() <= pair[1].left());
            assert!(apart, "{case}: {pills:?}");
        }
    }
}

#[test]
fn the_keyboard_brings_the_rows_of_a_panel_on_screen() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    for index in 0..20 {
        bench.say(server(&format!("c{index}"), &format!("watch {index}")));
    }
    bench.settle_text();
    bench.press("20 commands");
    bench.settle_text();
    for _ in 0..80 {
        if bench.focused_name().starts_with("Command: watch 19") {
            break;
        }
        bench.key(Key::Tab);
    }
    bench.frames(3);
    assert!(bench.focused_name().starts_with("Command: watch 19"));
    let words = bench.texts.iter().find(|item| item.text == "watch 19");
    assert!(words.is_some_and(|item| item.seen.height() > 8.0));
}

#[test]
fn code_in_a_message_of_the_user_is_shown_as_code() {
    let text = "Run `cargo test`:\n```sh\nls -la\n```\nThen stop";
    let bench = Bench::with(vec![user("u", text)]);
    assert!(bench.has("Run cargo test:") && bench.has("ls -la") && bench.has("Then stop"));
    assert!(!bench.has("`"));
    assert!(bench.at("ls -la").top() > bench.at("Run cargo test:").bottom());
    let mut bench = bench;
    let control = bench.control("Copy code").unwrap().rect;
    assert!(!control.intersects(bench.at("ls -la")), "it covers no code");
    bench.press("Copy code");
    assert_eq!(bench.copied.as_deref(), Some("ls -la"));
}

#[test]
fn what_runs_in_the_background_is_not_what_the_agent_does_now() {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.say(Event::Activity(Activity::Working));
    let mut task = Task::new("s", TaskKind::Command("npm run dev".into()), "");
    task.background = true;
    bench.say(Event::Task(task));
    let mut tool = command("npm run dev");
    tool.task = Some("s".into());
    bench.say(Event::Item(call("c", tool, ItemState::Running)));
    bench.frames(50);
    assert!(bench.has("Working…") && !bench.has("Running npm run dev"));
    // A subagent is told when there is nothing else to tell.
    let mut task = Task::new("a", TaskKind::Subagent, "Look");
    task.background = true;
    bench.say(Event::Task(task));
    let mut tool = Tool::new(ToolUse::Delegate("Read the parser".into()));
    tool.task = Some("a".into());
    bench.say(Event::Item(call("d", tool, ItemState::Running)));
    bench.frames(50);
    assert!(bench.has("Read the parser") && !bench.has("Working…"));
    let titles = "**Planning the change**";
    bench.say(Event::Item(thinking("t", titles, ItemState::Running)));
    bench.frames(50);
    bench.at("Planning the change…");
}

#[test]
fn the_line_says_what_the_agent_does_now() {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    let mut now = |events: Vec<Event>, words: &str| {
        for event in events {
            bench.say(event);
        }
        // Each stays for a moment.
        bench.frames(50);
        bench.at(words);
    };
    let item = |item: Item| vec![Event::Item(item)];
    let running = ItemState::Running;
    now(vec![Event::Activity(Activity::Working)], "Working…");
    now(item(thinking("t", "Hm", running)), "Thinking…");
    let titles = "**First**\n\nIt\n\n**Reading the parser**\n\nand more";
    now(item(thinking("t2", titles, running)), "Reading the parser…");
    let mut tests = command("cargo test --workspace");
    now(
        item(call("c", tests.clone(), running)),
        "Running cargo test --workspace…",
    );
    tests.description = Some("Run all tests".into());
    now(item(call("c", tests.clone(), running)), "Run all tests…");
    now(
        item(call("d", command("ls"), running)),
        "Running ls and 1 more…",
    );
    now(
        vec![Event::Compacting(true)],
        "Summarizing the conversation…",
    );
    now(
        vec![Event::Activity(Activity::Idle(Outcome::Completed))],
        "Hello",
    );
    assert!(!bench.has("Summarizing") && !bench.has("Working…"));
}

/// They may run for hours beside a chat in which nothing else happens (RE-01).
#[test]
fn the_marks_of_what_works_ask_for_few_frames() {
    let frames = |agents: usize, commands: usize| {
        let mut bench = Bench::with(vec![user("u", "Go")]);
        for index in 0..agents {
            subagent(&mut bench, &format!("a{index}"), |task| {
                task.background = true
            });
        }
        for index in 0..commands {
            bench.say(server(&format!("c{index}"), "npm run dev"));
        }
        bench.settle_text();
        // As the window: each frame when it was asked for, and no other.
        let (end, step) = (bench.time + 40.0, bench.step);
        let mut frames = 0;
        while bench.time < end {
            assert!(bench.delay < Duration::from_secs(5), "it goes on");
            bench.step = bench.delay.as_secs_f64().max(0.001);
            bench.frame(Vec::new());
            frames += 1;
        }
        bench.step = step;
        frames
    };
    // Four for a blink and fifteen for a glow, ten times.
    for (agents, commands, least, most) in [
        (1, 0, 40, 60),
        (4, 0, 40, 100),
        (3, 2, 150, 240),
        (4, 2, 150, 240),
        (20, 0, 40, 60),
        (0, 1, 150, 175),
        (20, 8, 150, 230),
    ] {
        let frames = frames(agents, commands);
        let what = format!("{agents} and {commands}: {frames}");
        assert!((least..=most).contains(&frames), "{what}");
    }
}

/// CV-09, *All that worked*.
#[test]
fn what_ended_stays_listed_at_the_end_of_the_line() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.settle_text();
    assert!(bench.control("All ").is_none());
    let end = |bench: &mut Bench, id: &str| {
        let mut task = bench.chat.task(&id.into()).unwrap().clone();
        task.state = made_chat::TaskState::Done;
        task.ended = Some(std::time::SystemTime::now());
        bench.say(Event::Task(task));
        bench.settle_text();
    };
    // One in the background and one that its agent waited for.
    subagent(&mut bench, "builder", |task| task.background = true);
    subagent(&mut bench, "reviewer", |_| ());
    bench.say(server("s", "npm run dev"));
    bench.settle_text();
    assert!(bench.control("All ").is_none());
    end(&mut bench, "reviewer");
    assert!(bench.control("All ").is_none(), "the pills have the lists");
    end(&mut bench, "builder");
    let button = bench.control("All subagents, 2").unwrap().rect;
    let pill = bench.control("Command: npm run dev").unwrap().rect;
    assert!(button.left() > pill.right() && button.width() < 40.0);
    assert!((button.center().y - pill.center().y).abs() < 1.0);
    end(&mut bench, "s");
    let commands = bench.control("All commands, 1").unwrap().rect;
    assert!(commands.left() > bench.control("All subagents, 2").unwrap().rect.right());

    bench.press("All subagents, 2");
    bench.settle_text();
    assert!(bench.control("Subagent: builder").is_some());
    bench.press("Subagent: reviewer");
    bench.settle_text();
    assert!(bench.control("Back to the conversation").is_some());

    // While another one works, also in the conversation, only the icon of the
    // commands stays.
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.say(server("s", "npm run dev"));
    subagent(&mut bench, "builder", |task| task.background = true);
    end(&mut bench, "s");
    end(&mut bench, "builder");
    assert!(bench.control("All subagents, 1").is_some());
    subagent(&mut bench, "reviewer", |_| ());
    bench.settle_text();
    assert!(bench.control("All subagents").is_none());
    assert!(bench.control("All commands, 1").is_some());
    end(&mut bench, "reviewer");
    assert!(bench.control("All subagents, 2").is_some());

    // A list that is open when the last one ends stays where it is.
    let mut bench = Bench::with(vec![user("u", "Go")]);
    for id in ["s", "t", "v", "w"] {
        bench.say(server(id, &format!("npm run {id}")));
    }
    bench.size.x = 420.0;
    bench.settle_text();
    bench.press("4 commands");
    bench.settle_text();
    let row = bench.control("Command: npm run s").unwrap().rect;
    for id in ["s", "t", "v", "w"] {
        end(&mut bench, id);
    }
    let left = bench.control("Command: npm run s").unwrap().rect.left();
    assert_eq!(left, row.left());
    assert!(bench.control("All ").is_none());
    bench.click(Pos2::new(300.0, 60.0));
    bench.settle_text();
    assert!(bench.control("All commands, 4").is_some());

    // The keyboard goes from the pill to the button that takes its place.
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.say(server("s", "npm run dev"));
    bench.say(server("t", "cargo watch"));
    subagent(&mut bench, "builder", |task| task.background = true);
    end(&mut bench, "builder");
    let field = bench.view.field_id();
    bench.ctx.memory_mut(|memory| memory.request_focus(field));
    bench.frames(2);
    // From the end of the line to its beginning.
    bench.key_with(Key::Tab, Modifiers::SHIFT);
    assert_eq!(bench.focused_name(), "All subagents, 1");
    bench.key_with(Key::Tab, Modifiers::SHIFT);
    let name = bench.focused_name();
    assert!(name.starts_with("Command: "), "{name}");
    for index in 0..7 {
        bench.say(server(&format!("more{index}"), &format!("watch {index}")));
    }
    bench.settle_text();
    for _ in 0..40 {
        if bench.focused_name().starts_with("9 commands") {
            break;
        }
        bench.key(Key::Tab);
    }
    bench.key(Key::Enter);
    bench.settle_text();
    for id in ["s", "t"] {
        end(&mut bench, id);
    }
    for index in 0..7 {
        end(&mut bench, &format!("more{index}"));
    }
    assert!(bench.has("9 finished"));
    bench.key(Key::Escape);
    bench.frames(3);
    assert_eq!(bench.focused_name(), "All commands, 9");

    // One that its agent waits for keeps the pill as well.
    let mut bench = Bench::with(vec![user("u", "Go")]);
    subagent(&mut bench, "builder", |task| task.background = true);
    subagent(&mut bench, "reviewer", |_| ());
    bench.settle_text();
    rest(&mut bench, "Subagent: builder");
    end(&mut bench, "builder");
    assert!(!bench.has("1 finished") && bench.control("All ").is_none());
    end(&mut bench, "reviewer");
    assert!(bench.has("2 finished") && bench.control("All ").is_none());
}

/// CV-09, *Who works*: a mark without words in the list, and the word where the
/// subagent is open.
#[test]
fn the_list_and_the_open_subagent_tell_what_is_in_the_background() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    subagent(&mut bench, "builder", |task| task.background = true);
    subagent(&mut bench, "explorer", |_| ());
    bench.settle_text();
    rest(&mut bench, "Subagent: builder");
    bench.settle_text();
    let word = |bench: &Bench| bench.texts.iter().any(|it| it.text == "background");
    assert!(!word(&bench));
    // What is drawn between the name and what the subagent does.
    let marks = |bench: &mut Bench, name: &str| {
        bench.drawing = Some(Vec::new());
        bench.frame(Vec::new());
        let row = bench.controls.iter().filter(|control| {
            control.name.starts_with(&format!("Subagent: {name}")) && control.rect.width() > 300.0
        });
        let row = row.map(|control| control.rect);
        let row = row
            .min_by(|a, b| a.height().total_cmp(&b.height()))
            .unwrap();
        let inside = |text: &str| {
            let mut texts = bench.texts.iter();
            let text = texts.find(|it| it.text == text && row.contains_rect(it.rect));
            text.expect("a text of the row").rect
        };
        let (name, does) = (inside(name), inside(&format!("Work of {name}")));
        let between = Rect::from_x_y_ranges(name.right()..=does.left(), row.y_range());
        let drawn = bench.drawing.take().unwrap().into_iter();
        let shapes = drawn.map(|clipped| clipped.shape.visual_bounding_rect());
        shapes
            .filter(|bounds| bounds.is_positive() && between.contains_rect(*bounds))
            .count()
    };
    assert!(marks(&mut bench, "builder") > 0);
    assert_eq!(marks(&mut bench, "explorer"), 0);
    for (name, background) in [("builder", true), ("explorer", false)] {
        let mut bench = Bench::with(vec![user("u", "Go")]);
        subagent(&mut bench, name, |task| task.background = background);
        bench.settle_text();
        bench.press(&format!("Subagent: {name}"));
        bench.settle_text();
        assert_eq!(word(&bench), background, "{name}");
    }

    // With little room the model gives way to the word, and a long title to
    // the mark.
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.size.x = 480.0;
    subagent(&mut bench, "builder", |task| {
        task.background = true;
        task.model = Some("Sonnet 5.6".into());
        task.effort = Some("high".into());
    });
    bench.settle_text();
    bench.press("Subagent: builder");
    bench.settle_text();
    assert!(word(&bench));

    let marks = |background: bool| {
        let mut bench = Bench::with(vec![user("u", "Go")]);
        bench.size.x = 420.0;
        let title = "Find every caller of the parser in all of the crates and list them";
        let mut task = Task::new("long", TaskKind::Subagent, title);
        task.background = background;
        task.can_stop = true;
        bench.say(Event::Task(task));
        bench.settle_text();
        rest(&mut bench, "Subagent: Find");
        bench.settle_text();
        bench.drawing = Some(Vec::new());
        bench.frame(Vec::new());
        let rows = bench.controls.iter().filter(|control| {
            control.name.starts_with("Subagent: Find") && control.rect.width() > 300.0
        });
        let row = rows
            .map(|control| control.rect)
            .min_by(|a, b| a.height().total_cmp(&b.height()));
        let row = row.unwrap();
        let mut texts = bench.texts.iter();
        let title = texts.find(|it| it.text.starts_with("Find") && row.contains_rect(it.rect));
        let title = title.unwrap().rect;
        let after = Rect::from_x_y_ranges(title.right()..=title.right() + 24.0, row.y_range());
        let drawn = bench.drawing.take().unwrap().into_iter();
        let shapes = drawn.map(|clipped| clipped.shape.visual_bounding_rect());
        shapes
            .filter(|bounds| bounds.is_positive() && after.contains_rect(*bounds))
            .count()
    };
    assert!(
        marks(true) > marks(false),
        "{} {}",
        marks(true),
        marks(false)
    );
}

/// CV-09: a subagent blinks and a command goes between its color and green.
#[test]
fn the_marks_of_what_works_in_the_background_move() {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.say(server("s", "npm run dev"));
    subagent(&mut bench, "builder", |task| task.background = true);
    bench.settle_text();
    // The mark of a pill: the shapes left of its words.
    let mark = |bench: &mut Bench, words: &str| -> Vec<egui::Shape> {
        bench.drawing = Some(Vec::new());
        bench.frame(Vec::new());
        // The conversation has the name too, above.
        let mut texts = bench.texts.iter().filter(|it| it.text == words);
        let words = texts.next_back().expect(words).rect;
        let place = Rect::from_min_max(
            Pos2::new(words.left() - 26.0, words.center().y - 11.0),
            Pos2::new(words.left() - 1.0, words.center().y + 11.0),
        );
        let drawn = bench.drawing.take().unwrap().into_iter();
        let shapes = drawn.map(|clipped| clipped.shape);
        shapes
            .filter(|shape| place.contains_rect(shape.visual_bounding_rect()))
            .collect()
    };
    let looks = |bench: &mut Bench, words: &str| -> Vec<Vec<egui::Shape>> {
        let mut looks = Vec::new();
        for _ in 0..260 {
            let look = mark(bench, words);
            if !looks.contains(&look) {
                looks.push(look);
            }
        }
        looks
    };
    let colors = |looks: &[Vec<egui::Shape>]| -> std::collections::HashSet<egui::Color32> {
        let shapes = looks.iter().flatten();
        let colors = shapes.filter_map(|shape| match shape {
            egui::Shape::Path(path) => match path.stroke.color {
                egui::epaint::ColorMode::Solid(color) => Some(color),
                egui::epaint::ColorMode::UV(_) => None,
            },
            egui::Shape::LineSegment { stroke, .. } => Some(stroke.color),
            _ => None,
        });
        colors.collect()
    };
    let agent = looks(&mut bench, "builder");
    assert_eq!(agent.len(), 3, "open, half open and closed");
    assert_eq!(colors(&agent).len(), 1, "its color stays");
    let command = looks(&mut bench, "npm run dev");
    let shades = colors(&command);
    assert!(shades.len() > 5, "{shades:?}");
    let green = |color: &egui::Color32| i32::from(color.g()) - i32::from(color.r());
    let most = shades.iter().map(green).max().unwrap();
    let least = shades.iter().map(green).min().unwrap();
    assert!(most > green(&theme::ACCENT) - 12, "{shades:?}");
    assert!(least < green(&theme::TEXT_SECONDARY) + 12, "{shades:?}");

    bench.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    for (words, color) in [
        ("builder", None),
        ("npm run dev", Some(theme::TEXT_SECONDARY)),
    ] {
        let steady = looks(&mut bench, words);
        assert_eq!(steady.len(), 1, "{words}");
        if let Some(color) = color {
            assert!(colors(&steady).contains(&color));
        }
    }
}

/// *Running command*.
#[test]
fn what_runs_has_its_own_icon_in_green_and_pulsing() {
    // The marks left of the words of the line, without their colors.
    let marks = |bench: &mut Bench| -> (Vec<Rect>, String) {
        bench.drawing = Some(Vec::new());
        bench.frame(Vec::new());
        let words = bench.at("cargo test");
        let left = Rect::from_min_max(
            Pos2::new(words.left() - 160.0, words.top() - 6.0),
            words.left_bottom() + egui::vec2(-1.0, 6.0),
        );
        let drawn = bench.drawing.take().unwrap();
        let shapes = drawn.iter().map(|clipped| &clipped.shape).filter(|shape| {
            let bounds = shape.visual_bounding_rect();
            let is_text = matches!(shape, egui::Shape::Text(_));
            !is_text && bounds.is_positive() && left.contains_rect(bounds)
        });
        let shapes: Vec<_> = shapes.collect();
        let bounds = shapes.iter().map(|shape| shape.visual_bounding_rect());
        (bounds.collect(), format!("{shapes:?}"))
    };
    let item = |state| Event::Item(call("c", command("cargo test"), state));
    let mut bench = Bench::with(vec![user("u", "Test it")]);
    bench.say(Event::Activity(Activity::Working));
    bench.say(item(ItemState::Running));
    bench.settle_text();
    let (running, first) = marks(&mut bench);
    assert!(!running.is_empty(), "{:?}", bench.at("cargo test"));
    bench.frames(20);
    assert_ne!(marks(&mut bench).1, first, "it pulses");
    bench.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let steady = marks(&mut bench).1;
    assert!(steady.contains(&format!("{:?}", theme::ACCENT)), "{steady}");
    bench.frames(20);
    assert_eq!(marks(&mut bench).1, steady, "it is steady without motion");

    bench.say(item(ItemState::Done));
    bench.settle_text();
    assert_eq!(marks(&mut bench).0, running, "the same icon");
}
