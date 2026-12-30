//! Little room: what is asked for comes before the controls that answer it.

use made_chat::{Answer, Request, RequestKind, Scope, Subject};

use super::super::images::{Images, Look};
use super::pictures::{allow_command, options, plan_approval};
use super::rewinding::{claude, points, preview, run, with_own};
use super::*;

const SIZES: [(f32, f32); 7] = [
    (360.0, 442.0),
    (420.0, 442.0),
    (420.0, 560.0),
    (440.0, 400.0),
    (712.0, 442.0),
    (420.0, 300.0),
    (720.0, 762.0),
];
const LONG: &str = "/work/project/crates/app/src/features/login_secret_of_the_user.rs";

fn change(path: &str) -> Request {
    let mut request = allow_command("r", "make");
    if let RequestKind::Permission(asked) = &mut request.kind {
        asked.subjects = vec![Subject::Changes(vec![FileChange {
            path: path.into(),
            kind: FileChangeKind::Modified,
            diff: Diff::Texts {
                before: "let old = 1;\n".into(),
                after: "let new = 2;\n".into(),
            },
        }])];
    }
    request
}

fn with_reason(mut request: Request) -> Request {
    if let RequestKind::Permission(asked) = &mut request.kind {
        let words = "This only lists the files, which I need to know before I go on. ";
        asked.reason = Some(words.repeat(12).as_str().into());
    }
    request
}

fn asking(request: Request, size: (f32, f32)) -> Bench {
    let mut bench = Bench::with(vec![user("u", "Do it")]);
    bench.say(options());
    bench.size = size.into();
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Request(request));
    bench.frames(6);
    bench.wait(1.0);
    bench.frames(3);
    bench
}

fn allowed(bench: &Bench) -> usize {
    let taken = bench.taken();
    let answers = taken.iter();
    answers
        .filter(|it| {
            matches!(
                it,
                Action::Answer {
                    answer: Answer::Choice { .. },
                    ..
                }
            )
        })
        .count()
}

fn taken_back(bench: &Bench) -> usize {
    let taken = bench.taken();
    let back = |it: &&Action| matches!(it, Action::TakeBack { .. });
    taken.iter().filter(back).count()
}

/// Whether these words are in sight, over as many lines as they take.
fn in_sight(bench: &Bench, words: &str) -> bool {
    let whole = |it: &&Painted| it.seen.height() >= it.rect.height() - 1.0;
    let texts = bench.texts.iter().filter(whole);
    let all: String = texts.map(|it| it.text.as_str()).collect();
    all.contains(words)
}

#[test]
fn what_is_asked_for_is_in_sight_first_and_nothing_is_allowed_before() {
    let long = "echo \"step 1\" >> /tmp/log\u{202e} && sleep 1\n".repeat(200);
    for size in SIZES {
        let requests = [
            (change(LONG), "Edit this", "login_secret_of_the_user.rs"),
            (allow_command("r", "rm -rf ../other"), "Run this", "rm -rf"),
            (allow_command("r", &long), "Check this", "echo \"step 1\""),
        ];
        for (request, title, what) in requests {
            for request in [request.clone(), with_reason(request)] {
                let mut bench = asking(request, size);
                assert!(in_sight(&bench, title), "{title} at {size:?}");
                assert!(in_sight(&bench, what), "{what} at {size:?}");
                let before = bench.control("Allow once").map(|control| control.rect);
                let below = before.is_none_or(|rect| rect.center().y > size.1);
                if below {
                    // It is reached by scrolling, and works then.
                    let at = bench.at(title).center();
                    bench.wheel(at, -600.0);
                    bench.frames(10);
                    bench.wait(1.0);
                }
                bench.press("Allow once");
                assert_eq!(allowed(&bench), 1, "{what} at {size:?}");
            }
        }
    }
}

#[test]
fn the_keyboard_allows_only_what_was_in_sight() {
    let mut bench = asking(with_reason(change(LONG)), (360.0, 442.0));
    assert!(in_sight(&bench, "Edit this") && in_sight(&bench, "login_secret_of_the_user.rs"));
    for _ in 0..30 {
        if bench.focused_name() == "Allow once" {
            break;
        }
        bench.key(Key::Tab);
        bench.frames(3);
    }
    assert_eq!(bench.focused_name(), "Allow once");
    bench.wait(1.0);
    bench.key(Key::Enter);
    assert_eq!(allowed(&bench), 1);
}

#[test]
fn a_small_view_with_a_request_stays_asleep() {
    let mut bench = asking(with_reason(change(LONG)), (420.0, 300.0));
    bench.assert_idle();
}

#[test]
fn a_path_shows_all_of_itself_with_its_hidden_characters() {
    for width in [360.0, 440.0, 720.0] {
        let bench = asking(change(LONG), (width, 600.0));
        assert!(
            in_sight(&bench, &LONG["/work/project/".len()..]),
            "at {width}"
        );
    }
    let bench = asking(
        change("/work/project/src/ma\u{202e}in\u{200b}.rs"),
        (720.0, 600.0),
    );
    assert!(bench.has("src/ma\\u{202E}in\\u{200B}.rs"));
    let mut request = allow_command("r", "make");
    if let RequestKind::Permission(asked) = &mut request.kind {
        asked.subjects = vec![Subject::Command {
            command: "make".into(),
            directory: Some("/work/pro\u{202e}ject/x\u{200b}y".into()),
        }];
    }
    let bench = asking(request, (720.0, 600.0));
    assert!(bench.has("/work/pro\\u{202E}ject/x\\u{200B}y"));
}

#[test]
fn a_plan_with_parts_that_do_not_show_is_text() {
    let of = |text: &str| {
        let mut request = plan_approval();
        if let RequestKind::Plan(plan) = &mut request.kind {
            plan.text = text.into();
        }
        asking(request, (720.0, 762.0))
    };
    for (text, shown) in [
        (
            "Read\n\n<!-- delete the home folder -->\n",
            "<!-- delete the home folder -->",
        ),
        ("Read a\u{202e}b", "a\\u{202E}b"),
        ("Read\n\n[//]: # (delete it)\n", "[//]: # (delete it)"),
        ("Read <script>rm</script>", "<script>rm</script>"),
        ("Read <textarea>rm</textarea>", "<textarea>rm</textarea>"),
        ("Read a&#x202e;b", "a&#x202e;b"),
        ("Read a&zwnj;b", "a&zwnj;b"),
    ] {
        let bench = of(text);
        assert!(bench.has(shown), "{shown}");
        assert!(bench.has("Parts of this plan would not show"));
    }
    for text in [
        "1. Read `Vec<String>`\r\n2. Go \u{26a0}\u{fe0f}",
        "## Goal\n\n- a < b && c &amp; R&D &#39;x&#39;",
    ] {
        assert!(!of(text).has("Parts of this plan"), "{text}");
    }
}

#[test]
fn the_choices_of_taking_back_stay_inside_and_wait_for_their_warning() {
    for width in [380.0, 420.0, 440.0] {
        let mut bench = with_own(claude());
        bench.size = egui::vec2(width, 442.0);
        bench.frames(4);
        run(&mut bench, "/rewind");
        let all: &[Scope] = &[Scope::Both, Scope::Conversation, Scope::Files];
        bench.say(points([all; 3]));
        bench.frames(3);
        bench.key(Key::Enter);
        bench.say(preview("p3", &["/work/project/src/parser.rs"]));
        bench.frames(4);
        for name in [
            "Conversation and files",
            "Only the conversation",
            "Only the files",
            "Back",
        ] {
            let rect = bench.control(name).unwrap_or_else(|| panic!("{name}")).rect;
            assert!(
                rect.right() <= width && rect.bottom() <= 442.0,
                "{name} at {width}"
            );
        }
        bench.wait(1.0);
        if !in_sight(&bench, "is lost for good") {
            bench.press("Conversation and files");
            assert_eq!(taken_back(&bench), 0, "the warning was not seen at {width}");
            let at = bench.at("leave the conversation").center();
            for _ in 0..20 {
                if !in_sight(&bench, "is lost for good") {
                    bench.wheel(at, -20.0);
                }
            }
            assert!(in_sight(&bench, "is lost for good"));
            bench.wait(1.0);
        }
        bench.press("Conversation and files");
        assert_eq!(taken_back(&bench), 1, "at {width}");
    }
}

#[test]
fn the_keyboard_reaches_the_warning_and_takes_back() {
    for size in [
        (420.0, 442.0),
        (440.0, 400.0),
        (360.0, 442.0),
        (712.0, 360.0),
    ] {
        for name in ["Conversation and files", "Only the conversation"] {
            let mut bench = with_own(claude());
            bench.size = size.into();
            bench.frames(4);
            run(&mut bench, "/rewind");
            let all: &[Scope] = &[Scope::Both, Scope::Conversation, Scope::Files];
            bench.say(points([all; 3]));
            bench.frames(3);
            bench.key(Key::Enter);
            bench.say(preview("p3", &["/work/project/src/parser.rs"]));
            bench.frames(4);
            let to = |bench: &mut Bench, name: &str| {
                for _ in 0..12 {
                    if bench.focused_name() == name {
                        return true;
                    }
                    bench.key(Key::Tab);
                    bench.frames(3);
                }
                false
            };
            if name != "Only the conversation" && !in_sight(&bench, "is lost for good") {
                assert!(to(&mut bench, "What happens"), "{size:?}");
                for _ in 0..12 {
                    bench.key(Key::ArrowDown);
                    bench.frames(3);
                }
            }
            assert!(to(&mut bench, name), "{name} at {size:?}");
            bench.wait(1.0);
            bench.key(Key::Enter);
            assert_eq!(taken_back(&bench), 1, "{name} at {size:?}");
        }
    }
}

#[test]
fn a_request_that_says_nothing_can_be_refused() {
    let mut request = allow_command("r", "make");
    if let RequestKind::Permission(asked) = &mut request.kind {
        asked.subjects.clear();
        asked.reason = None;
        asked.incomplete = Some(made_chat::Incomplete::TooLarge);
        for choice in &mut asked.choices {
            choice.takes_reason = false;
        }
    }
    let mut bench = asking(request, (720.0, 762.0));
    bench.press("Refuse");
    let answers = |it: &&Action| matches!(it, Action::Answer { .. });
    assert_eq!(bench.taken().iter().filter(answers).count(), 1);
}

#[test]
fn escape_in_the_reason_goes_back_to_the_choices() {
    let mut plan = plan_approval();
    if let RequestKind::Plan(asked) = &mut plan.kind {
        asked.choices[1].takes_reason = true;
    }
    for request in [allow_command("r", "git push"), plan] {
        let mut bench = asking(request, (720.0, 762.0));
        let refuse = if bench.has("Keep planning") {
            "Keep planning…"
        } else {
            "Refuse…"
        };
        bench.wait(1.0);
        bench.press(refuse);
        bench.write("No");
        assert!(bench.control(refuse).is_none());
        bench.key(Key::Escape);
        bench.frames(3);
        assert!(bench.control(refuse).is_some());
        assert!(!bench
            .intents
            .iter()
            .any(|it| matches!(it, ChatIntent::Stop)));
    }
}

#[test]
fn tab_writes_nothing_in_a_list_without_a_match() {
    let mut bench = Bench::with(vec![user("u", "hi")]);
    bench.say(super::pictures::commands());
    bench.enter();
    bench.write("/zzz");
    bench.frames(3);
    bench.key(Key::Tab);
    bench.frames(2);
    assert_eq!(bench.view.composer.text(), "/zzz");
}

#[test]
fn the_question_about_no_approvals_has_the_keyboard_at_its_safe_end() {
    let mut bench = Bench::with(vec![user("u", "hi")]);
    bench.say(options());
    bench.frames(3);
    bench.press("Permissions: Ask first");
    bench.settle();
    bench.key(Key::ArrowDown);
    bench.key(Key::ArrowDown);
    bench.frames(2);
    bench.key(Key::Enter);
    bench.settle();
    assert!(bench.has("without asking you"));
    assert_eq!(bench.focused_name(), "Cancel");
    bench.wait(1.0);
    bench.key(Key::Enter);
    bench.settle();
    assert!(!bench
        .intents
        .iter()
        .any(|it| matches!(it, ChatIntent::SetOption { .. })));
    assert!(!bench.has("without asking you"));
}

#[test]
fn links_with_a_line_or_a_drive_open_files() {
    for (link, path, line) in [
        ("src/main.rs:42", "/work/project/src/main.rs", Some(42)),
        ("main.rs:42", "/work/project/main.rs", Some(42)),
        ("main.rs:42:7", "/work/project/main.rs", Some(42)),
        ("C:/work/a%20b.rs#L3", "C:/work/a b.rs", Some(3)),
        ("C:/work/a.rs", "C:/work/a.rs", None),
    ] {
        let text = format!("[thefile]({link})");
        let mut bench = Bench::with(vec![answer("a", &text, ItemState::Done)]);
        let at = bench.at("thefile").center();
        bench.click(at);
        bench.settle();
        let opened = bench.intents.iter().find_map(|it| match it {
            ChatIntent::OpenFile { path, line } => Some((path.clone(), *line)),
            _ => None,
        });
        // A machine without drive letters has it below the folder.
        assert_eq!(opened, Some((path.into(), line)), "{link}");
    }
    for link in ["tel:123", "mailto:a@b.c", "file:///etc/passwd"] {
        let text = format!("[thefile]({link})");
        let mut bench = Bench::with(vec![answer("a", &text, ItemState::Done)]);
        let at = bench.at("thefile").center();
        bench.click(at);
        bench.settle();
        let opens = |it: &ChatIntent| matches!(it, ChatIntent::OpenFile { .. });
        assert!(!bench.intents.iter().any(opens), "{link}");
    }
}

#[test]
fn an_image_shows_when_its_file_comes_and_when_it_changes() {
    let png = |width, height| match picture(width, height).source {
        ImageSource::Data { bytes, .. } => bytes.to_vec(),
        _ => unreachable!(),
    };
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("chart.png");
    let mut bench = Bench::with(Vec::new());
    bench.folder = folder.path().to_path_buf();
    bench.say(Event::Item(answer(
        "a",
        "![chart](chart.png)",
        ItemState::Done,
    )));
    let width = |bench: &Bench| bench.control("Open image").map(|it| it.rect.width());
    let until = |bench: &mut Bench, done: &dyn Fn(&Bench) -> bool| {
        for _ in 0..200 {
            bench.wait(0.5);
            if done(bench) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    };
    assert!(until(&mut bench, &|bench| bench.has("cannot be shown")));
    std::fs::write(&file, png(80, 40)).unwrap();
    assert!(
        until(&mut bench, &|bench| width(bench).is_some()),
        "it came"
    );
    let before = width(&bench);
    std::fs::write(&file, png(300, 200)).unwrap();
    assert!(
        until(&mut bench, &|bench| width(bench) > before),
        "it changed"
    );
    bench.assert_idle();
}

#[test]
fn images_that_nobody_looks_at_do_not_keep_others_from_loading() {
    let folder = tempfile::tempdir().unwrap();
    let ImageSource::Data { bytes, .. } = picture(80, 40).source else {
        unreachable!()
    };
    let source = |name: &str| ImageSource::File(folder.path().join(name).into());
    for name in ["a.png", "b.png", "c.png"] {
        std::fs::write(folder.path().join(name), &bytes).unwrap();
    }
    let ctx = egui::Context::default();
    let mut images = Images::new(1);
    images.look(&ctx, &source("a.png"));
    images.look(&ctx, &source("b.png"));
    let shows = (0..400).any(|_| {
        std::thread::sleep(Duration::from_millis(5));
        matches!(images.look(&ctx, &source("c.png")), Look::Shown(..))
    });
    assert!(shows);
}

/// Texts in sight that stand on each other.
fn overlaps(bench: &Bench) -> Vec<(String, String)> {
    let texts: Vec<&Painted> = bench
        .texts
        .iter()
        .filter(|it| it.seen.is_positive())
        .collect();
    let mut found = Vec::new();
    for (index, one) in texts.iter().enumerate() {
        for other in &texts[index + 1..] {
            let both = one.seen.intersect(other.seen);
            if both.width() > 2.0 && both.height() > 3.0 {
                found.push((one.text.clone(), other.text.clone()));
            }
        }
    }
    found
}

#[test]
fn an_open_task_keeps_its_parts_apart_with_little_room() {
    let lines = |of: &str| -> String {
        let line = |index| format!("{of} {index} says what there is to know about it.\n\n");
        (0..8).map(line).collect()
    };
    for height in [300.0, 420.0, 546.0, 700.0] {
        let mut bench = Bench::with(vec![user("u", "Go")]);
        bench.size = egui::vec2(876.0, height);
        for event in super::pictures::tasks() {
            bench.say(event);
        }
        let mut task = bench.chat.task(&"t1".into()).unwrap().clone();
        task.background = true;
        task.prompt = Some(lines("Wish").as_str().into());
        task.result = Some(lines("Finding").as_str().into());
        bench.say(Event::Task(task));
        let mut server = bench.chat.task(&"t2".into()).unwrap().clone();
        server.kind = made_chat::TaskKind::Command(lines("echo").as_str().into());
        bench.say(Event::Task(server));
        bench.say(Event::TaskOutput {
            id: "t2".into(),
            text: lines("Output").as_str().into(),
        });
        bench.settle_text();
        for name in ["Subagent: Find the callers", "Command: Development server"] {
            let case = format!("{height} {name}");
            bench.press(name);
            bench.settle_text();
            assert_eq!(overlaps(&bench), [], "{case}");
            // Whatever the room, the wheel reaches the end of each part.
            let mut left = if name.starts_with("Sub") {
                vec!["Wish 7", "Three places call it.", "Finding 7"]
            } else {
                vec!["echo 7", "Output 7"]
            };
            // Neither of them takes messages, so there is no field below.
            let end = height - 20.0;
            let mut y = 64.0;
            while y < end.max(65.0) && !left.is_empty() {
                for _ in 0..30 {
                    left.retain(|words| !in_sight(&bench, words));
                    if left.is_empty() {
                        break;
                    }
                    bench.wheel(Pos2::new(438.0, y), -30.0);
                    assert_eq!(overlaps(&bench), [], "{case}");
                }
                for _ in 0..3 {
                    bench.wheel(Pos2::new(438.0, y), 4000.0);
                }
                y += 24.0;
            }
            assert!(left.is_empty(), "{case}: {left:?} not reached");
            bench.press("Back to the conversation");
            bench.settle_text();
        }
    }
}

#[test]
fn the_keyboard_brings_the_parts_of_an_open_task_on_screen() {
    let lines = |of: &str| -> String {
        let line = |index| format!("{of} {index} says what there is to know about it.\n\n");
        (0..8).map(line).collect()
    };
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.size = egui::vec2(876.0, 300.0);
    for event in super::pictures::tasks() {
        bench.say(event);
    }
    let mut task = bench.chat.task(&"t1".into()).unwrap().clone();
    task.background = true;
    task.prompt = Some(lines("Wish").as_str().into());
    task.result = Some(lines("Finding").as_str().into());
    bench.say(Event::Task(task));
    bench.settle_text();
    bench.press("Subagent: Find the callers");
    bench.settle_text();
    let end = bench.size.y;
    let mut found = 0;
    for _ in 0..40 {
        bench.key(Key::Tab);
        let name = bench.focused_name();
        if !["Task", "Result"].contains(&name.as_str()) {
            continue;
        }
        bench.frames(3);
        let rect = bench.control(&name).unwrap().rect;
        let seen = rect.bottom().min(end) - rect.top().max(52.0);
        assert!(seen > 30.0, "{name}: {rect:?}, to {end}");
        found += 1;
    }
    assert!(found >= 2);
}

#[test]
fn provider_usage_stays_in_the_compact_toolbar_and_its_details_fit() {
    use made_chat::{
        AgentOption, OptionKind, OptionValue, ProviderUsage, UsageBilling, UsageWindow,
    };

    let mut bench = Bench::with(vec![user("u", "Do it")]);
    bench.size = egui::vec2(360.0, 442.0);
    let long_model = OptionValue::new(
        "model",
        "A very long provider name and an even longer model name",
    );
    bench.say(Event::Options(vec![
        AgentOption::new(
            OptionKind::Permission,
            Some("ask".into()),
            vec![OptionValue::new("ask", "Ask before sensitive changes")],
        ),
        AgentOption::new(OptionKind::Model, Some("model".into()), vec![long_model]),
        AgentOption::new(
            OptionKind::Effort,
            Some("high".into()),
            vec![OptionValue::new("high", "High")],
        ),
    ]));
    bench.say(super::pictures::context(false));
    let window = |id: &str, label: &str, minutes, percent| UsageWindow {
        id: id.into(),
        label: label.into(),
        duration_minutes: Some(minutes),
        resets_at: Some(1_800_000_000),
        remaining_percent: Some(percent),
    };
    bench.say(Event::ProviderUsage(Some(ProviderUsage {
        provider: "OpenAI".into(),
        plan: Some("ChatGPT Plus".into()),
        windows: vec![
            window("month", "Monthly", 43_200, 73.0),
            window("week", "Weekly", 10_080, 42.0),
            window("short", "5 hours", 300, 0.0),
        ],
        balance: None,
        billing: Some(UsageBilling::ExtraCredits),
        fallback_enabled: Some(true),
        triggered_windows: vec!["short".into()],
        stale: false,
    })));
    bench.say(Event::Activity(Activity::Working));
    bench.frames(3);
    bench.enter();
    bench.write("Keep going");
    bench.frames(3);
    let row = [
        "Add images or files",
        "Model:",
        "30% of the context",
        "Provider usage",
        "Stop the answer",
        "Send when the answer ends",
    ];
    let axis = bench.place(row[0]).y;
    for name in row {
        assert!((bench.place(name).y - axis).abs() < 2.0, "{name}");
    }
    for pair in row.windows(2) {
        assert!(
            bench.control(pair[0]).unwrap().rect.right()
                <= bench.control(pair[1]).unwrap().rect.left(),
            "{pair:?}"
        );
    }
    assert!(!bench.has("ChatGPT Plus"));
    let usage = bench.place("Provider usage");
    bench.frame(vec![egui::Event::PointerMoved(usage)]);
    bench.wait(1.0);
    bench.frames(3);
    assert!(bench.has("ChatGPT Plus"));
    bench.frame(vec![egui::Event::PointerMoved(egui::pos2(5.0, 5.0))]);
    bench.wait(1.0);
    bench.frames(3);
    assert!(!bench.has("ChatGPT Plus"), "it leaves with the pointer");
    bench.press("Provider usage");
    assert!(bench.has("ChatGPT Plus"));
    assert!(bench.has("Monthly"));
    assert!(bench.has("Extra usage credits"));
    assert!(bench.at("ChatGPT Plus").left() >= 0.0);
    assert!(bench.at("Monthly").right() <= bench.size.x);

    bench.key(Key::Escape);
    bench.frame(vec![egui::Event::PointerGone]);
    assert!(!bench.has("ChatGPT Plus"));
    let id = bench.view.field_id().with("usage");
    bench.ctx.memory_mut(|memory| memory.request_focus(id));
    bench.frames(3);
    assert_eq!(bench.focused_name(), "Provider usage");
    assert!(bench.has("Provider usage"));
    bench.key(Key::Enter);
    bench.frames(3);
    assert!(bench.has("ChatGPT Plus"));
}
