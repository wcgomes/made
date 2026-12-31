//! The artifacts of a conversation (CV-17), its videos, sounds and PDFs
//! (CV-10), and what is copied and found in it (CV-04).

use std::path::Path;

use made_chat::{FilePath, Mention, Task, TaskKind};

use super::pictures::{allow_command, options};
use super::reading::long;
use super::*;

/// A folder with files that the agent may have made.
fn folder(names: &[&str]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for name in names {
        let bytes = match picture(300, 200).source {
            ImageSource::Data { bytes, .. } if name.ends_with(".png") => bytes.to_vec(),
            _ => vec![b'x'; 240 * 1024],
        };
        std::fs::write(folder.path().join(name), bytes).unwrap();
    }
    folder
}

fn in_folder(folder: &tempfile::TempDir) -> Bench {
    let mut bench = Bench::with(Vec::new());
    bench.folder = folder.path().to_path_buf();
    bench.say(Event::Activity(Activity::Working));
    bench
}

fn say(bench: &mut Bench, item: Item) {
    bench.say(Event::Item(item));
    bench.frames(2);
}

fn done(bench: &mut Bench) {
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.settle();
}

fn made(id: &str, path: &Path) -> Item {
    let change = edit(path.to_str().unwrap(), "", "new");
    call(id, change, ItemState::Done)
}

fn shown(id: &str, name: &str) -> Item {
    let mut tool = Tool::new(ToolUse::Other("screenshot".into()));
    let mut image = picture(400, 300);
    image.name = Some(name.into());
    tool.images = vec![image];
    call(id, tool, ItemState::Done)
}

fn talk(bench: &mut Bench, name: &str, count: usize) {
    for index in 0..count {
        let id = format!("{name}{index}");
        say(bench, user(&format!("u-{id}"), &format!("Question {id}")));
        let text = format!("Answer {id}\n\nwith a second paragraph");
        say(bench, answer(&format!("a-{id}"), &text, ItemState::Done));
    }
}

/// *Find an artifact again*.
#[test]
fn an_artifact_is_found_again_in_a_long_conversation() {
    let kept = folder(&["report.html"]);
    let page = kept.path().join("report.html");
    let mut bench = in_folder(&kept);
    talk(&mut bench, "early", 5);
    say(&mut bench, shown("shot", "after.png"));
    talk(&mut bench, "middle", 20);
    say(&mut bench, made("page", &page));
    talk(&mut bench, "late", 10);
    done(&mut bench);
    assert!(!bench.has("Artifacts"));

    bench.press("Artifacts, 2");
    bench.settle();
    assert!(bench.has("Images") && bench.has("Pages and files"));
    assert!(bench.has("after.png") && bench.has("report.html"));
    // The field stays in sight, and nothing runs.
    assert!(bench.has("Message Agent"));
    bench.assert_idle_beside_the_cursor();
    bench.press("Open report.html beside the chat");
    assert_eq!(bench.intents.last(), Some(&ChatIntent::OpenPage(page)));
    bench.press("Enlarge after.png");
    let large = bench.intents.last();
    assert!(matches!(large, Some(ChatIntent::OpenImage(_))), "{large:?}");

    bench.press("Show after.png in chat");
    bench.settle();
    assert!(!bench.has("Pages and files"));
    let image = bench.control("Open image after.png").unwrap().rect;
    let whole = Rect::from_min_size(Pos2::ZERO, bench.size);
    assert!(whole.contains_rect(image), "{image:?}");
    assert!(bench.has("Answer middle0") && !bench.has("Answer late9"));
    // It shone, and does no more.
    bench.wait(2.0);
    bench.frames(2);
    bench.assert_idle_beside_the_cursor();
}

/// *What does not count*.
#[test]
fn what_the_user_sent_and_other_files_are_no_artifacts() {
    let mut bench = Bench::new();
    let mut message = UserMessage {
        text: "Look".into(),
        ..UserMessage::default()
    };
    message.images = vec![picture(40, 40)];
    let sent = Item::new("u", ItemKind::User(message), ItemState::Done);
    say(&mut bench, sent);
    for name in ["a.rs", "b.rs", "c.css"] {
        say(&mut bench, made(name, &Path::new(FOLDER).join(name)));
    }
    // Nor a page that was refused, or only looked for.
    let refused = edit("/work/project/no.html", "", "new");
    say(&mut bench, call("no", refused, ItemState::Refused));
    let text = "See [the parser](src/parser.rs) and [the docs](https://example.org/a.pdf).";
    say(&mut bench, answer("a", text, ItemState::Done));
    bench.settle();
    assert!(bench.control("Artifacts").is_none());
}

/// *File gone*.
#[test]
fn a_file_that_is_gone_stays_listed() {
    let kept = folder(&["report.html", "plot.png"]);
    let mut bench = in_folder(&kept);
    say(&mut bench, made("page", &kept.path().join("report.html")));
    let text = "Here it is: ![plot](plot.png)";
    say(&mut bench, answer("a", text, ItemState::Done));
    talk(&mut bench, "late", 12);
    done(&mut bench);
    std::fs::remove_file(kept.path().join("report.html")).unwrap();
    std::fs::remove_file(kept.path().join("plot.png")).unwrap();
    bench.press("Artifacts, 2");
    bench.settle();
    let gone = bench.texts.iter();
    let gone = gone.filter(|text| text.text == "Not there any more");
    assert_eq!(gone.count(), 2);
    assert!(bench.control("Open report.html").is_none());
    assert!(bench.control("Enlarge").is_none());
    bench.press("Show report.html in chat");
    bench.settle();
    assert!(bench.has("Not there any more") && !bench.has("Answer late11"));
}

/// *Request while it is open*.
#[test]
fn a_request_takes_the_place_of_the_panel_in_a_small_window() {
    let kept = folder(&["report.html"]);
    let mut bench = in_folder(&kept);
    bench.size = egui::vec2(720.0, 480.0);
    say(&mut bench, made("page", &kept.path().join("report.html")));
    bench.press("Artifacts, 1");
    bench.settle_text();
    assert!(bench.view.is_filled() && !bench.has("Message Agent"));
    bench.say(Event::Request(allow_command("r", "cargo test")));
    bench.frames(3);
    assert!(!bench.view.is_filled() && !bench.has("Pages and files"));
    assert!(bench.has("cargo test"));
    let allow = bench.control("Allow once").unwrap().rect;
    assert!(allow.bottom() < 480.0, "{allow:?}");
}

#[test]
fn a_request_and_the_panel_share_a_large_window() {
    let kept = folder(&["report.html"]);
    let mut bench = in_folder(&kept);
    bench.size = egui::vec2(1280.0, 800.0);
    say(&mut bench, made("page", &kept.path().join("report.html")));
    bench.press("Artifacts, 1");
    bench.say(Event::Request(allow_command("r", "cargo test")));
    bench.settle_text();
    let panel = bench.at("Pages and files");
    let allow = bench.control("Allow once").unwrap().rect;
    assert!(allow.top() > panel.bottom() && allow.bottom() < 800.0);
    let row = bench.at("report.html");
    assert!(row.bottom() < allow.top());
}

#[test]
fn the_same_file_counts_once_at_its_latest_place() {
    let kept = folder(&["report.html", "demo.mp4", "talk.mp3", "summary.pdf"]);
    let page = kept.path().join("report.html");
    let mut bench = in_folder(&kept);
    say(&mut bench, made("first", &page));
    talk(&mut bench, "between", 12);
    say(&mut bench, made("second", &page));
    let text = "[demo](demo.mp4), [talk](./talk.mp3), [summary](summary.pdf), [page](report.html)";
    say(&mut bench, answer("files", text, ItemState::Done));
    done(&mut bench);
    bench.press("Artifacts, 4");
    bench.settle();
    assert!(bench.has("PDF · 240 KB") && bench.has("Video · 240 KB"));
    assert!(bench.has("Sound · 240 KB"));
    bench.press("Show report.html in chat");
    bench.settle();
    assert!(bench.has("demo"));
}

#[test]
fn what_a_subagent_showed_is_reached_in_its_own_view() {
    let mut bench = Bench::new();
    for event in pictures::tasks() {
        bench.say(event);
    }
    bench.say(Event::Item(shown("shot", "inner.png").of("t1".into())));
    bench.settle_text();
    bench.press("Artifacts, 1");
    bench.settle_text();
    bench.press("Show inner.png in chat");
    bench.settle_text();
    assert!(bench.has("Three places call it."));
    assert!(bench.control("Open image inner.png").is_some());
    let follow = Action::Follow {
        task: "t1".into(),
        open: true,
    };
    assert!(bench.taken().contains(&follow));
}

#[test]
fn escape_closes_the_panel_before_anything_else() {
    let kept = folder(&["report.html"]);
    let mut bench = in_folder(&kept);
    say(&mut bench, made("page", &kept.path().join("report.html")));
    // The agent works, which Escape would stop.
    bench.press("Artifacts, 1");
    bench.frames(3);
    assert_eq!(bench.focused_name(), "Close artifacts");
    bench.key(Key::Tab);
    bench.key(Key::Tab);
    bench.frames(2);
    assert_eq!(bench.focused_name(), "Show report.html in chat");
    bench.key(Key::Escape);
    bench.frames(2);
    assert!(!bench.has("Pages and files") && bench.taken().is_empty());
    assert!(bench.writes());
    bench.key(Key::Escape);
    assert_eq!(bench.taken(), [Action::Stop]);
}

#[test]
fn opening_the_panel_loads_nothing_from_the_web_and_offers_earlier_messages() {
    let mut bench = Bench::connecting(FakeAgent::silent());
    let text = "![chart](https://example.org/chart.png)";
    let mut items = long(40);
    items.push(answer("web", text, ItemState::Done));
    bench.open(items, true);
    bench.settle();
    bench.press("Artifacts, 1");
    bench.settle();
    let loads = |bench: &Bench| {
        let intents = bench.intents.iter();
        let loads = intents.filter(|intent| matches!(intent, ChatIntent::LoadImage(_)));
        loads.count()
    };
    assert_eq!(loads(&bench), 0);
    assert!(bench.has("From example.org"));
    // All of it is looked through, up to a limit.
    assert!(bench.taken().contains(&Action::LookBack));
    assert!(!bench.has("Earlier messages are not loaded"));
    bench.say(Event::Earlier {
        items: Default::default(),
        whole: false,
    });
    bench.settle();
    assert!(bench.has("Earlier messages are not loaded"));
    bench.press("Load them");
    let more = ChatIntent::LoadOlder { parent: None };
    assert_eq!(bench.intents.last(), Some(&more));
    bench.press("Load chart");
    assert_eq!(loads(&bench), 1);
}

#[test]
fn what_was_made_before_the_loaded_messages_shows_and_is_gone_to() {
    let kept = folder(&["report.html"]);
    let page = made("page", &kept.path().join("report.html"));
    let mut bench = Bench::connecting(FakeAgent::silent());
    bench.folder = kept.path().to_path_buf();
    bench.open(long(40), true);
    bench.settle();
    assert!(bench.control("Artifacts, 1").is_none());
    let looks = |bench: &Bench| {
        let taken = bench.taken().into_iter();
        taken.filter(|action| *action == Action::LookBack).count()
    };
    bench.frames(5);
    assert_eq!(looks(&bench), 1);
    bench.say(Event::Earlier {
        items: [page.clone()].into(),
        whole: true,
    });
    bench.settle();
    bench.press("Artifacts, 1");
    bench.settle();
    assert!(bench.has("report.html") && !bench.has("Earlier messages are not loaded"));

    // Its place is two pages away.
    bench.press("Show report.html in chat");
    bench.frames(2);
    let loads = |bench: &Bench| {
        let taken = bench.taken().into_iter();
        let loads = taken.filter(|action| matches!(action, Action::LoadOlder { .. }));
        loads.count()
    };
    assert_eq!(loads(&bench), 1);
    bench.say(Event::Older {
        parent: None,
        items: (0..30).map(|n| user(&format!("m{n}"), "Between")).collect(),
        more: true,
    });
    bench.frames(2);
    assert_eq!(loads(&bench), 2);
    bench.say(Event::Older {
        parent: None,
        items: vec![user("first", "Make a report"), page],
        more: false,
    });
    bench.settle();
    assert!(bench.has("Make a report"));
    assert!(bench.control("Artifacts, 1").is_some());
    bench.frames(5);
    assert_eq!((loads(&bench), looks(&bench)), (2, 1));
}

#[test]
fn a_new_artifact_shines_once() {
    let kept = folder(&["report.html", "other.html"]);
    let mut bench = in_folder(&kept);
    say(&mut bench, made("page", &kept.path().join("report.html")));
    done(&mut bench);
    bench.wait(3.0);
    bench.frames(2);
    bench.assert_idle_beside_the_cursor();
    // What was made before the chat opened is no news.
    let mut old = Bench::connecting(FakeAgent::silent());
    old.folder = kept.path().to_path_buf();
    old.open(vec![made("page", &kept.path().join("report.html"))], false);
    old.settle();
    assert!(old.control("Artifacts, 1").is_some());
    old.assert_idle_beside_the_cursor();

    // Without motion it only changes and changes back.
    bench.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    bench.say(Event::Activity(Activity::Working));
    say(&mut bench, made("other", &kept.path().join("other.html")));
    done(&mut bench);
    assert!(bench.delay > Duration::from_millis(40));
    bench.wait(3.0);
    bench.frames(2);
    bench.assert_idle_beside_the_cursor();
}

#[test]
fn thumbnails_are_read_only_while_they_show() {
    let mut bench = Bench::new();
    for index in 0..60 {
        let mut tool = Tool::new(ToolUse::Other("screenshot".into()));
        let mut image = picture(400, 300 + index);
        image.name = Some(format!("{index}.png").as_str().into());
        tool.images = vec![image];
        say(
            &mut bench,
            call(&format!("s{index}"), tool, ItemState::Done),
        );
    }
    talk(&mut bench, "late", 10);
    bench.settle();
    assert_eq!(bench.view.gallery.looked, 0);
    bench.press("Artifacts, 60");
    bench.settle();
    bench.view.gallery.looked = 0;
    bench.frame(Vec::new());
    let looked = bench.view.gallery.looked;
    assert!((2..=12).contains(&looked), "{looked}");
    bench.assert_idle_beside_the_cursor();
    // The wheel moves the panel, not the conversation behind it.
    let behind = bench.at("Answer late9");
    let over = bench.at("Images").center() + egui::vec2(0.0, 100.0);
    bench.wheel(over, -600.0);
    bench.settle();
    assert!(!bench.has("59.png"));
    assert_eq!(bench.at("Answer late9"), behind);
}

#[test]
fn a_file_of_the_user_shows_as_a_card() {
    let kept = folder(&["notes.pdf"]);
    let mut bench = in_folder(&kept);
    let path: FilePath = kept.path().join("notes.pdf").into();
    let message = UserMessage {
        text: "Read @notes.pdf".into(),
        mentions: vec![Mention {
            path,
            folder: false,
            at: 5..15,
        }],
        ..UserMessage::default()
    };
    say(
        &mut bench,
        Item::new("u", ItemKind::User(message), ItemState::Done),
    );
    done(&mut bench);
    assert!(bench.has("PDF · 240 KB"));
    assert!(bench.control("Artifacts").is_none());
    bench.press("Open beside chat");
    let open = ChatIntent::OpenPage(kept.path().join("notes.pdf"));
    assert_eq!(bench.intents.last(), Some(&open));
    bench.browser = false;
    bench.frames(2);
    assert!(bench.control("Open beside chat").is_none());
    assert!(bench.has("There is no browser to open it"));
}

// ── Copying and finding ─────────────────────────────────────────────────────

#[test]
fn a_finished_answer_can_be_copied_whole() {
    let mut bench = Bench::new();
    let first = "First, **some** words:\n\n- one\n- two\n";
    say(&mut bench, user("u1", "Go"));
    say(&mut bench, answer("a1", first, ItemState::Done));
    say(&mut bench, answer("a2", ANSWER, ItemState::Running));
    bench.say(Event::Activity(Activity::Working));
    bench.settle_text();
    let copies = |bench: &Bench| {
        let controls = bench.controls.iter();
        let copies = controls.filter(|control| control.name == "Copy answer");
        let mut places: Vec<_> = copies.map(|copy| copy.rect).collect();
        places.sort_by(|one, other| one.top().total_cmp(&other.top()));
        places
    };
    assert_eq!(copies(&bench).len(), 1, "not the one that still grows");
    say(&mut bench, answer("a2", ANSWER, ItemState::Done));
    done(&mut bench);
    let places = copies(&bench);
    assert_eq!(places.len(), 2);
    bench.click(places[1].center());
    assert_eq!(bench.copied.as_deref(), Some(ANSWER));
    bench.click(copies(&bench)[0].center());
    assert_eq!(bench.copied.as_deref(), Some(first));
}

fn find(bench: &mut Bench, words: &str) {
    let command = Modifiers {
        command: true,
        mac_cmd: true,
        ..Modifiers::NONE
    };
    bench.key_with(Key::F, command);
    bench.frames(2);
    bench.write(words);
    bench.settle();
}

#[test]
fn words_are_found_one_after_the_other() {
    let mut bench = Bench::new();
    talk(&mut bench, "early", 3);
    let text = "The **needle** is here.\n\n| a | b |\n|---|---|\n| x | a Needle too |";
    say(&mut bench, answer("table", text, ItemState::Done));
    talk(&mut bench, "middle", 30);
    say(&mut bench, user("last", "Where is\nthe needle?"));
    done(&mut bench);
    find(&mut bench, "needle");
    assert!(bench.has("3 of 3"));
    assert_eq!(bench.intents.len(), 0);
    bench.key(Key::Enter);
    bench.settle();
    assert!(bench.has("2 of 3") && bench.has("a Needle too"));
    assert!(bench.focused_name().is_empty() || !bench.writes());
    let selected = |bench: &Bench, id: &str| {
        let body = bench.view.thread.body(id).unwrap();
        let texts = body.documents().filter_map(|it| it.selected_text());
        texts.collect::<String>()
    };
    assert_eq!(selected(&bench, "table"), "Needle");
    bench.press("Earlier place");
    bench.settle();
    assert!(bench.has("1 of 3"));
    assert_eq!(selected(&bench, "table"), "needle");
    bench.assert_idle_beside_the_cursor();
    // And around, back to the newest.
    bench.press("Earlier place");
    bench.settle();
    assert!(bench.has("3 of 3") && bench.has("Where is"));
    bench.press("Later place");
    bench.settle();
    assert!(bench.has("1 of 3"));

    bench.key(Key::Escape);
    bench.frames(3);
    assert!(!bench.has("of 3") && bench.writes());
    find(&mut bench, "nowhere");
    assert!(bench.has("Not found"));
}

#[test]
fn the_search_tells_when_messages_are_missing() {
    let mut bench = Bench::connecting(FakeAgent::silent());
    bench.open(long(40), true);
    bench.settle();
    find(&mut bench, "zebra");
    assert!(bench.has("Not found") && bench.has("Earlier messages are not loaded"));
    bench.press("Load them");
    let more = ChatIntent::LoadOlder { parent: None };
    assert_eq!(bench.intents.last(), Some(&more));
    bench.say(Event::History {
        parent: None,
        items: vec![user("old", "A zebra crossed")],
        more: false,
    });
    bench.settle();
    assert!(bench.has("1 of 1") && bench.has("A zebra crossed"));
    assert!(!bench.has("not loaded"));
}

// ── What failed ─────────────────────────────────────────────────────────────

#[test]
fn a_task_that_failed_says_so_until_it_was_seen() {
    let mut bench = Bench::new();
    let mut task = Task::new("t", TaskKind::Command("npm run dev".into()), "Server");
    task.background = true;
    bench.say(Event::Task(task.clone()));
    bench.frames(3);
    assert!(!bench.has("failed"));
    task.state = made_chat::TaskState::Failed;
    bench.say(Event::Task(task.clone()));
    bench.settle();
    assert!(bench.has("failed"));
    bench.assert_idle();
    bench.press("Command: npm run dev failed");
    bench.settle();
    bench.key(Key::Escape);
    bench.settle();
    assert!(bench.control("Command: npm run dev failed").is_none());

    // One that failed before the chat was opened is no news.
    let mut old = Bench::new();
    task.ended = Some(std::time::SystemTime::UNIX_EPOCH);
    old.say(Event::Task(task));
    old.settle();
    assert!(old.control("Command: npm run dev failed").is_none());
}

// ── The context in use ──────────────────────────────────────────────────────

#[test]
fn the_context_in_use_shows_only_when_it_is_known() {
    let mut bench = Bench::new();
    bench.say(options());
    bench.settle();
    assert!(bench.control("74% of the context").is_none());
    bench.say(Event::Context(Some(made_chat::ContextUse {
        used: 148_000,
        total: 200_000,
        parts: Vec::new(),
        cache: None,
    })));
    bench.settle();
    let ring = bench.control("74% of the context").unwrap().rect;
    assert!(ring.width() <= 30.0 && !bench.has("148K of 200K tokens"));
    bench.frame(vec![egui::Event::PointerMoved(ring.center())]);
    bench.wait(1.0);
    bench.frames(3);
    assert!(bench.has("74%") && bench.has("148K of 200K tokens"));
    // No more than the agent told.
    for word in ["cost", "cache", "Messages"] {
        assert!(!bench.has(word), "{word}");
    }
}

#[test]
fn the_details_of_the_meters_follow_the_pointer_until_a_press_keeps_them() {
    let mut bench = Bench::new();
    bench.say(super::pictures::context(true));
    bench.say(super::pictures::quota(false));
    bench.settle();
    let (context, usage) = ("301K of 1M tokens", "Weekly");
    let ring = bench.place("30% of the context");
    let bars = bench.place("Provider usage");
    let rest = |bench: &mut Bench, at: egui::Pos2| {
        bench.frame(vec![egui::Event::PointerMoved(at)]);
        bench.wait(1.0);
        bench.frames(3);
    };
    // Passing over it opens nothing.
    bench.frame(vec![egui::Event::PointerMoved(ring)]);
    bench.frames(2);
    assert!(!bench.has(context));
    rest(&mut bench, ring);
    assert!(bench.has(context) && !bench.has(usage));
    // Into the details and back they stay.
    let inside = bench.at(context).center();
    rest(&mut bench, inside);
    assert!(bench.has(context));
    // The other control takes over.
    rest(&mut bench, bars);
    assert!(!bench.has(context), "gives way");
    assert!(bench.has(usage), "opens");
    let away = egui::pos2(5.0, 5.0);
    rest(&mut bench, away);
    assert!(!bench.has(usage));

    // A press keeps what is open, and another one closes it.
    rest(&mut bench, ring);
    bench.press("30% of the context");
    rest(&mut bench, away);
    assert!(bench.has(context));
    bench.press("30% of the context");
    bench.wait(1.0);
    bench.frames(3);
    assert!(!bench.has(context), "not again under the same pointer");
    rest(&mut bench, away);
    rest(&mut bench, ring);
    assert!(bench.has(context));
    // Escape stops the answer all the same, as nothing holds the keyboard.
    bench.say(Event::Activity(Activity::Working));
    bench.frames(2);
    assert!(bench.has(context));
    bench.view.writer().focus();
    bench.frames(2);
    bench.intents.clear();
    bench.key(Key::Escape);
    assert_eq!(bench.intents, [ChatIntent::Stop]);
    // What a press keeps takes the first one.
    rest(&mut bench, away);
    bench.press("30% of the context");
    bench.intents.clear();
    bench.key(Key::Escape);
    bench.frames(2);
    assert!(bench.intents.is_empty() && !bench.has(context));
}

#[test]
fn the_context_in_use_shows_its_parts_and_what_was_paid() {
    let mut bench = Bench::new();
    bench.say(super::pictures::context(true));
    let cost = |millionths, estimate| {
        Event::Cost(made_chat::Cost {
            millionths,
            estimate,
        })
    };
    bench.say(cost(4_301_250, true));
    bench.settle();
    bench.press("30% of the context");
    bench.settle();
    assert!(bench.has("301K of 1M tokens"));
    assert!(bench.has("Estimated session cost") && bench.has("$4.30"));
    assert!(bench.has("Last request from cache") && bench.has("99%"));
    assert!(bench.has("296K read  ·  1.2K written  ·  4 new"));
    let told = |bench: &Bench, words: &str| bench.controls.iter().any(|it| it.name == words);
    for words in [
        "Estimated session cost $4.30",
        "Last request from cache 99%",
        "Messages: 275K, 28%",
    ] {
        assert!(told(&bench, words), "{words}");
    }
    let summary = bench.at("296K read").bottom();
    for (part, tokens, share) in [
        ("Messages", "275K", "28%"),
        ("System prompt", "3.6K", "0.4%"),
    ] {
        let line = bench.at(part);
        assert!(line.top() > summary, "{part} is below the summary");
        for number in [tokens, share] {
            let at = bench.at(number).center().y;
            assert!((at - line.center().y).abs() < 2.0, "{number} of {part}");
        }
    }
    bench.say(cost(4_200, false));
    bench.frames(2);
    assert!(bench.has("Session cost") && bench.has("$0.0042"));
}

#[test]
fn many_parts_of_the_context_end_in_one() {
    let mut bench = Bench::new();
    let parts = (1..=12).map(|at| made_chat::ContextPart {
        name: format!("Part {at}").into(),
        tokens: 1_000,
    });
    bench.say(Event::Context(Some(made_chat::ContextUse {
        used: 12_000,
        total: 100_000,
        parts: parts.collect(),
        cache: None,
    })));
    bench.settle();
    bench.press("12% of the context");
    bench.settle();
    assert!(bench.has("Part 7") && !bench.has("Part 8"));
    let rest = bench.at("Other").center().y;
    assert!((bench.at("5%").center().y - rest).abs() < 2.0);
}
