//! What the agent did between two texts: one line, the newest calls while it is
//! at it, and what it made.

use made_chat::{Task, TaskKind};

use super::super::list::Scroll;
use super::pictures::quiet;
use super::*;

fn ran(id: &str, state: ItemState) -> Item {
    call(id, command(&format!("make {id}")), state)
}

fn shot(id: &str, name: &str) -> Item {
    let mut tool = Tool::new(ToolUse::Other("screenshot".into()));
    let mut image = picture(400, 300);
    image.name = Some(name.into());
    tool.images = vec![image];
    call(id, tool, ItemState::Done)
}

fn page(id: &str, before: &str, after: &str) -> Item {
    let page = edit("/work/project/report.html", before, after);
    call(id, page, ItemState::Done)
}

fn working(items: Vec<Item>) -> Bench {
    let mut bench = Bench::with(vec![user("u", "Go")]);
    bench.say(Event::Activity(Activity::Working));
    for item in items {
        bench.say(Event::Item(item));
    }
    bench.settle_text();
    bench
}

/// The commands on screen, from the top.
fn shown(bench: &Bench) -> Vec<String> {
    let texts = bench.texts.iter();
    let commands = texts.filter_map(|item| item.text.strip_prefix("make "));
    commands.map(str::to_owned).collect()
}

/// Where the image is once it is read, which happens on another thread.
#[track_caller]
fn image_of(bench: &mut Bench, name: &str) -> Rect {
    let name = format!("Open image {name}");
    for _ in 0..2000 {
        if let Some(control) = bench.control(&name) {
            return control.rect;
        }
        bench.frame(Vec::new());
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("{name:?} does not show");
}

#[test]
fn a_block_counts_each_kind_and_keeps_what_went_wrong_in_sight() {
    let mut failed = command("make b");
    failed.exit_code = Some(2);
    failed.error = Some("No rule to make target".into());
    let missing = || {
        let mut item = quiet("missing", Some("missing.rs"));
        item.state = ItemState::Failed;
        item
    };
    let mut bench = Bench::with(vec![
        user("u", "Go"),
        thinking("t", "Where?", ItemState::Done),
        ran("a", ItemState::Done),
        call("b", failed, ItemState::Failed),
        quiet("r1", Some("one.rs")),
        quiet("r2", Some("one.rs")),
        quiet("s", None),
        missing(),
        call(
            "e1",
            edit("/work/project/a.rs", "one\ntwo\n", "one\n2\n3\n"),
            ItemState::Done,
        ),
        call("e2", edit("/work/project/a.rs", "2\n", ""), ItemState::Done),
        ran("r", ItemState::Refused),
        ran("i", ItemState::Interrupted),
        answer("z", "Below", ItemState::Done),
    ]);
    let line =
        "4 commands, 1 edited, 1 read, 1 search, 1 thought, 2 failed, 1 refused, 1 interrupted, \
         2 lines added, 2 removed";
    assert!(bench.control(&format!("{line}. Open")).is_some());
    // The changes of one file are added up, and so are their lines.
    assert!(bench.has("+2") && bench.has("\u{2212}2"));
    assert!(shown(&bench).is_empty() && !bench.has("No rule to make target"));
    bench.press(line);
    bench.settle();
    assert_eq!(shown(&bench), ["a", "b", "r", "i"]);
    assert!(bench.has("No rule to make target") && bench.has("exit code 2"));
    bench.press(line);
    bench.settle();
    assert!(shown(&bench).is_empty());
    bench.assert_idle();
}

#[test]
fn one_call_alone_is_no_block() {
    let bench = Bench::with(vec![
        user("u", "Go"),
        ran("a", ItemState::Done),
        answer("z", "Below", ItemState::Done),
    ]);
    assert_eq!(shown(&bench), ["a"]);
    assert!(bench.control("1 command").is_none());
}

#[test]
fn the_three_newest_show_until_the_agent_writes_again() {
    let mut bench = working(vec![ran("a", ItemState::Done), ran("b", ItemState::Done)]);
    bench.say(Event::Item(thinking("t", "So", ItemState::Done)));
    for id in ["c", "d"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
    }
    bench.settle_text();
    assert!(bench.control("4 commands, 1 thought. Open").is_some());
    assert_eq!(shown(&bench), ["b", "c", "d"]);
    assert!(!bench.has("Thought"));
    // A thought takes a place only while it is what happens.
    bench.say(Event::Item(thinking("t2", "Now", ItemState::Running)));
    bench.settle_text();
    assert_eq!(shown(&bench), ["c", "d"]);
    assert!(bench.has("Thinking"));
    bench.say(Event::ItemState {
        id: "t2".into(),
        state: ItemState::Done,
    });
    bench.say(Event::Item(answer("z", "It works", ItemState::Running)));
    bench.settle_text();
    assert!(bench.has("It works") && shown(&bench).is_empty());
    assert!(bench.control("4 commands, 2 thoughts. Open").is_some());
}

#[test]
fn a_turn_that_ends_without_words_closes_its_block() {
    let mut bench = working(vec![ran("a", ItemState::Done), ran("b", ItemState::Done)]);
    assert_eq!(shown(&bench), ["a", "b"]);
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.settle();
    assert!(shown(&bench).is_empty() && bench.has("commands"));
    bench.assert_idle();
}

#[test]
fn a_block_that_the_user_opened_takes_what_comes() {
    let mut bench = working(
        ["a", "b", "c", "d"]
            .map(|id| ran(id, ItemState::Done))
            .into(),
    );
    bench.press("4 commands");
    bench.settle_text();
    bench.say(Event::Item(ran("e", ItemState::Done)));
    bench.say(Event::Item(answer("z", "Done", ItemState::Done)));
    bench.settle_text();
    assert_eq!(shown(&bench), ["a", "b", "c", "d", "e"]);
}

#[test]
fn a_call_that_the_user_opened_stays_until_it_is_closed() {
    let mut first = command("make a");
    first.output.push("what a said\n");
    let mut bench = working(vec![call("a", first, ItemState::Done)]);
    bench.press("Ran make a");
    bench.settle_text();
    for id in ["b", "c", "d", "e"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
    }
    bench.settle_text();
    assert_eq!(shown(&bench)[0], "a");
    assert!(!shown(&bench).contains(&"b".to_owned()));
    assert!(bench.has("what a said"));
    bench.say(Event::Item(answer("z", "Below", ItemState::Done)));
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.settle();
    assert!(bench.has("what a said") && !shown(&bench).contains(&"e".to_owned()));
    bench.press("Ran make a");
    bench.settle();
    assert!(shown(&bench).is_empty() && !bench.has("what a said"));
    bench.assert_idle();
}

#[test]
fn what_the_agent_made_stands_below_a_closed_block_and_in_its_place_in_an_open_one() {
    let mut bench = Bench::connecting(FakeAgent::silent());
    // All of it fits while the block is closed, and no more once it is open.
    bench.size.y = 800.0;
    bench.open(
        vec![
            user("u", "Go"),
            page("p1", "", "<p>1</p>\n"),
            shot("s", "before.png"),
            page("p2", "<p>1</p>\n", "<p>2</p>\n"),
            ran("a", ItemState::Done),
            answer("z", "Below", ItemState::Done),
        ],
        false,
    );
    bench.settle();
    let count = |bench: &Bench, name: &str| {
        let texts = bench.texts.iter();
        texts.filter(|item| item.text == name).count()
    };
    let line = bench.at("command");
    let (image, card) = (bench.at("before.png"), bench.at("report.html"));
    assert!(line.bottom() < image.top() && image.bottom() < card.top());
    assert!(card.bottom() < bench.at("Below").top());
    assert_eq!(count(&bench, "report.html"), 1, "one file, one card");
    let small = image_of(&mut bench, "before.png");
    assert!(small.width() <= 168.0 && small.height() <= 110.0);
    bench.press("1 command");
    bench.settle();
    assert_eq!(bench.at("command"), line, "it opens in its place");
    assert!(!bench.has("Below"));
    assert!(bench.at("screenshot").bottom() < bench.at("before.png").top());
    bench.view.thread.scroll(Scroll::End);
    bench.settle();
    assert!(bench.at("before.png").bottom() < bench.at("make a").top());
    let large = image_of(&mut bench, "before.png");
    assert!(large.width() > 300.0);
    assert_eq!(count(&bench, "before.png"), 1);
    bench.assert_idle();
}

#[test]
fn a_page_shows_while_the_agent_goes_on() {
    let mut bench = working(vec![page("p", "", "<p>1</p>\n")]);
    for id in ["a", "b", "c", "d"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
        bench.settle_text();
        let mut names = bench.texts.iter().filter(|it| it.text == "report.html");
        let card = names.next_back().expect("the card").rect;
        let last = bench.at(&format!("make {id}"));
        assert!(last.bottom() < card.top());
    }
    assert_eq!(shown(&bench), ["b", "c", "d"]);
}

#[test]
fn many_images_are_the_newest_in_one_row_and_a_way_to_the_others() {
    let names: Vec<String> = (0..7).map(|index| format!("s{index}.png")).collect();
    let items = names.iter().map(|name| shot(name, name)).collect();
    for width in [1000.0, 420.0] {
        let mut bench = Bench::connecting(FakeAgent::silent());
        bench.size.x = width;
        bench.open(Vec::clone(&items), false);
        bench.settle();
        assert!(bench.control("Open image s2.png").is_none());
        let tops: Vec<f32> = names[3..]
            .iter()
            .map(|name| image_of(&mut bench, name).top())
            .collect();
        assert!(tops.iter().all(|top| *top == tops[0]), "{tops:?}");
        assert!(image_of(&mut bench, "s6.png").right() <= width);
        bench.press("Show 3 more images");
        bench.settle();
        bench.view.thread.scroll(Scroll::Start);
        bench.settle();
        image_of(&mut bench, "s0.png");
    }
}

#[test]
fn a_subagent_stands_apart_from_the_blocks() {
    let mut asked = Tool::new(ToolUse::Delegate("Look around".into()));
    asked.task = Some("t".into());
    let mut bench = Bench::with(vec![
        user("u", "Go"),
        ran("a", ItemState::Done),
        ran("b", ItemState::Done),
        call("d", asked, ItemState::Done),
        ran("c", ItemState::Done),
        ran("e", ItemState::Done),
        ran("f", ItemState::Done),
    ]);
    bench.say(Event::Task(Task::new(
        "t",
        TaskKind::Subagent,
        "Look around",
    )));
    bench.settle_text();
    let (first, second) = (bench.at("2"), bench.at("3"));
    let agent = bench.at("Look around");
    assert!(first.bottom() < agent.top() && agent.bottom() < second.top());
}

#[test]
fn the_line_fits_a_narrow_chat() {
    let mut skill = Tool::new(ToolUse::Skill("build".into()));
    skill.exit_code = None;
    let kinds = [
        ToolUse::List("/work/project/src".into()),
        ToolUse::WebSearch("egui".into()),
        ToolUse::Fetch("https://example.com".into()),
        ToolUse::Other("status".into()),
    ];
    let mut items = vec![
        thinking("t", "Hm", ItemState::Done),
        ran("a", ItemState::Done),
        ran("b", ItemState::Failed),
        quiet("r", Some("a.rs")),
        quiet("s", None),
        call("k", skill, ItemState::Done),
        call(
            "e",
            edit("/work/project/a.rs", "", &"line\n".repeat(1234)),
            ItemState::Done,
        ),
    ];
    let others = kinds.into_iter().enumerate();
    items
        .extend(others.map(|(at, what)| call(&format!("o{at}"), Tool::new(what), ItemState::Done)));
    for width in (300..=700).step_by(8).chain([1000]) {
        let width = width as f32;
        let mut bench = Bench::connecting(FakeAgent::silent());
        bench.size.x = width;
        bench.open(items.clone(), false);
        bench.settle();
        let line = bench.control("2 commands, 1 edited").unwrap().rect;
        let failed = bench.at("1 failed");
        // Room for all of its words, and for the mark at the end.
        assert!(failed.width() > 45.0, "{width}: {failed}");
        assert!(
            line.right() - failed.right() > 20.0,
            "{width}: {line} {failed}"
        );
        assert!(
            !bench.has(" commands"),
            "so many kinds are told by their icons"
        );
    }
}

#[test]
fn a_block_opens_in_its_place_with_what_was_opened_in_it() {
    let mut read = quiet("a", Some("a.rs"));
    let ItemKind::Tool(tool) = &mut read.kind else {
        unreachable!()
    };
    tool.output.push("fn inside() {}\n");
    let text = |index: usize| {
        let id = format!("x{index}");
        answer(&id, &format!("Then {index}"), ItemState::Done)
    };
    let mut items: Vec<Item> = (0..40).map(text).collect();
    items.extend([read, quiet("b", Some("b.rs"))]);
    items.extend((40..80).map(text));
    let mut bench = Bench::with(items);
    bench.view.thread.scroll(Scroll::To(40));
    bench.settle();
    let before = bench.control("2 read").unwrap().rect;
    bench.press("2 read");
    bench.settle();
    assert_eq!(bench.control("2 read").unwrap().rect, before);
    bench.press("Read src/a.rs");
    bench.settle();
    assert!(bench.has("fn inside() {}"));
    for _ in 0..2 {
        bench.press("2 read");
        bench.settle();
    }
    assert!(bench.has("fn inside() {}"), "it is as the user left it");
}

/// The line of a block and the text above it stand still while calls take
/// turns below, and glide once when the block closes.
#[test]
fn the_line_stands_still_while_calls_take_turns() {
    let mut bench = Bench::with(
        (0..40)
            .map(|index| {
                answer(
                    &format!("x{index}"),
                    &format!("Then {index}"),
                    ItemState::Done,
                )
            })
            .collect(),
    );
    bench.say(Event::Activity(Activity::Working));
    for id in ["a", "b", "c"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
    }
    bench.settle_text();
    let place = bench.at("Then 39").top();
    for id in ["d", "e"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
        for _ in 0..20 {
            bench.frame(Vec::new());
            assert_eq!(bench.at("Then 39").top(), place);
        }
    }
    bench.say(Event::Item(answer("z", "So it is", ItemState::Done)));
    let mut tops = vec![place];
    for _ in 0..30 {
        bench.frame(Vec::new());
        tops.push(bench.at("Then 39").top());
    }
    assert!(tops.windows(2).all(|pair| pair[0] <= pair[1]), "{tops:?}");
    let (step, way) = (tops[1] - tops[0], tops[30] - tops[0]);
    assert!(way > 20.0 && step < way / 2.0, "{tops:?}");
    assert!(bench.view.thread.is_following());
}

/// Where the texts that begin with `words` are from the left and the top.
fn places(bench: &Bench, words: &str) -> Vec<egui::Pos2> {
    let texts = bench.texts.iter();
    let found = texts.filter(|item| item.text.starts_with(words));
    found.map(|item| item.rect.min).collect()
}

fn numbers(bench: &Bench) -> Vec<&str> {
    let texts = bench.texts.iter().map(|item| item.text.as_str());
    texts.filter(|text| text.parse::<usize>().is_ok()).collect()
}

#[test]
fn a_call_goes_up_into_the_line_that_counts_it() {
    let mut bench = working(["a", "b", "c"].map(|id| ran(id, ItemState::Done)).into());
    let (first, second) = (places(&bench, "make a")[0], places(&bench, "make b")[0]);
    bench.say(Event::Item(ran("d", ItemState::Done)));
    bench.frames(3);
    // Nobody can press the one that goes.
    assert!(bench.control("Ran make a").is_none());
    let (gone, next) = (places(&bench, "make a")[0], places(&bench, "make b")[0]);
    assert!(gone.y < first.y && gone.y > first.y - 30.0);
    assert!(next.y < second.y && next.y > first.y);
    assert_eq!(numbers(&bench), ["3", "4"]);
    bench.wait(0.2);
    assert_eq!(places(&bench, "make b"), [first]);
    assert_eq!(shown(&bench), ["b", "c", "d"]);
    assert_eq!(numbers(&bench), ["4"]);
    // Something else that is done for the first time comes from the left.
    bench.say(Event::Item(page("p", "a\n", "b\n")));
    bench.frames(2);
    let early = places(&bench, " edited")[0];
    bench.wait(0.2);
    let there = places(&bench, " edited")[0];
    assert!(early.x < there.x && early.y == there.y);
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.assert_idle();
    assert!(shown(&bench).is_empty());
}

#[test]
fn nothing_goes_up_without_motion_or_where_a_text_takes_the_place() {
    let calls = || ["a", "b", "c"].map(|id| ran(id, ItemState::Done)).into();
    let mut bench = working(calls());
    bench.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    bench.frames(2);
    bench.say(Event::Item(ran("d", ItemState::Done)));
    bench.frames(1);
    assert_eq!(shown(&bench), ["b", "c", "d"]);
    assert_eq!(numbers(&bench), ["4"]);

    let mut bench = working(calls());
    bench.say(Event::Item(answer("z", "It works", ItemState::Done)));
    bench.frames(1);
    assert!(bench.has("It works") && shown(&bench).is_empty());
}

#[test]
fn a_line_that_comes_into_view_stands_still() {
    let mut items = vec![user("u", "Go")];
    items.extend(["a", "b", "c"].map(|id| ran(id, ItemState::Done)));
    items.extend((0..60).map(|at| answer(&format!("x{at}"), "Then", ItemState::Done)));
    let mut bench = Bench::with(items);
    assert!(!bench.has(" commands"));
    bench.view.thread.scroll(Scroll::Start);
    bench.frames(1);
    let there = places(&bench, " commands");
    assert_eq!((there.len(), numbers(&bench)), (1, vec!["3"]));
    bench.wait(0.3);
    assert_eq!(places(&bench, " commands"), there);
}

/// How strong the text is that begins with `words`, from 0 to 255.
fn strength(bench: &Bench, words: &str) -> u8 {
    fn find(shape: &egui::Shape, words: &str) -> Option<u8> {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, words)),
            egui::Shape::Text(text) if text.galley.job.text.starts_with(words) => {
                let mesh = &text.galley.rows[0].visuals.mesh;
                mesh.vertices.iter().map(|vertex| vertex.color.a()).max()
            }
            _ => None,
        }
    }
    let shapes = bench.drawing.as_ref().unwrap().iter();
    let mut found = shapes.filter_map(|clipped| find(&clipped.shape, words));
    found.next().unwrap()
}

#[test]
fn a_conversation_that_opens_stands_still() {
    for activity in [Activity::Working, Activity::Idle(Outcome::Completed)] {
        let mut bench = Bench::new();
        bench.say(Event::Activity(activity));
        bench.say(Event::Item(user("u", "Go")));
        for id in ["a", "b", "c", "d"] {
            bench.say(Event::Item(ran(id, ItemState::Done)));
        }
        bench.frames(1);
        let there = places(&bench, " commands");
        let calls = places(&bench, "make d");
        assert_eq!(there.len(), 1);
        bench.wait(0.3);
        assert_eq!(places(&bench, " commands")[0].x, there[0].x);
        assert_eq!(places(&bench, "make d").len(), calls.len());
        for (now, before) in places(&bench, "make d").iter().zip(&calls) {
            let line = places(&bench, " commands")[0].y;
            assert_eq!(now.y - line, before.y - there[0].y);
        }
    }
}

#[test]
fn what_came_while_the_tab_was_hidden_does_not_move() {
    let mut bench = working(["a", "b", "c"].map(|id| ran(id, ItemState::Done)).into());
    for id in ["d", "e", "f", "g", "h"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
    }
    bench.wait(600.0);
    assert_eq!(shown(&bench), ["f", "g", "h"]);
    assert_eq!(numbers(&bench), ["8"]);
    let there = places(&bench, "make");
    bench.wait(0.3);
    assert_eq!(places(&bench, "make"), there);
}

#[test]
fn what_came_out_of_sight_does_not_move() {
    let before = (0..40).map(|at| answer(&format!("x{at}"), "Then", ItemState::Done));
    let mut bench = Bench::with(before.collect());
    bench.say(Event::Activity(Activity::Working));
    for id in ["a", "b", "c"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
    }
    bench.settle_text();
    bench.view.thread.scroll(Scroll::Start);
    bench.settle_text();
    for id in ["d", "e", "f"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
    }
    bench.settle_text();
    bench.wait(30.0);
    bench.drawing = Some(Vec::new());
    bench.view.thread.scroll(Scroll::End);
    let mut frames = 0;
    while !bench.has("make f") {
        bench.frames(1);
        frames += 1;
        assert!(frames < 60, "they never show");
    }
    assert_eq!(numbers(&bench), ["6"]);
    assert_eq!(shown(&bench), ["d", "e", "f"]);
    let early = ["make d", "make f"].map(|words| strength(&bench, words));
    bench.wait(0.3);
    assert_eq!(
        early,
        ["make d", "make f"].map(|words| strength(&bench, words))
    );
}

#[test]
fn calls_that_come_fast_go_on_from_where_they_are() {
    let mut bench = working(["a", "b", "c"].map(|id| ran(id, ItemState::Done)).into());
    bench.drawing = Some(Vec::new());
    bench.say(Event::Item(ran("d", ItemState::Done)));
    bench.frames(3);
    let (place, early) = (places(&bench, "make d")[0], strength(&bench, "make d"));
    bench.say(Event::Item(ran("e", ItemState::Done)));
    bench.frames(1);
    let (now, later) = (places(&bench, "make d")[0], strength(&bench, "make d"));
    assert!((now.y - place.y).abs() < 2.0, "{place:?} {now:?}");
    assert!(later.abs_diff(early) < 10, "{early} {later}");
    bench.wait(0.2);
    assert!(strength(&bench, "make d") > later);
}

#[test]
fn an_open_call_does_not_go_up() {
    let mut long = command("make a");
    for line in 0..12 {
        long.output.push(&format!("out {line}\n"));
    }
    let mut items = vec![call("a", long, ItemState::Done)];
    items.extend(["b", "c"].map(|id| ran(id, ItemState::Done)));
    let mut bench = working(items);
    bench.press("3 commands");
    bench.settle_text();
    bench.press("Ran make a");
    bench.settle_text();
    bench.press("3 commands");
    bench.settle_text();
    assert!(bench.has("out 3"));
    bench.say(Event::Item(ran("d", ItemState::Done)));
    bench.frames(2);
    assert!(!bench.has("out 3") && !shown(&bench).contains(&"a".to_owned()));
}

#[test]
fn a_block_closes_at_the_next_text_though_a_call_still_runs() {
    let mut items = vec![ran("bg", ItemState::Running)];
    items.extend(["b", "c", "d"].map(|id| ran(id, ItemState::Done)));
    items.push(answer("z", "Meanwhile", ItemState::Running));
    let bench = working(items);
    assert!(bench.has("Meanwhile") && shown(&bench).is_empty());
}

#[test]
fn an_answer_is_followed_after_a_block_was_opened() {
    let mut bench = working(vec![
        ran("a", ItemState::Done),
        ran("b", ItemState::Done),
        answer("z", "Start", ItemState::Running),
    ]);
    bench.press("2 commands");
    bench.settle_text();
    assert!(bench.has("Start"));
    for index in 0..60 {
        bench.say(Event::Append {
            id: "z".into(),
            text: format!("\n\nPart {index}").into(),
        });
        bench.frames(4);
    }
    bench.settle_text();
    assert!(bench.has("Part 59") && bench.view.thread.is_following());
}

/// A call at work changes in each frame. That is no reason to go to the end
/// when its block opens.
#[test]
fn a_block_at_work_opens_in_its_place() {
    let mut items: Vec<Item> = (0..40)
        .map(|index| ran(&format!("c{index}"), ItemState::Done))
        .collect();
    items.push(ran("last", ItemState::Running));
    let mut bench = working(items);
    let line = bench.control("41 commands").unwrap().rect;
    bench.press("41 commands");
    for index in 0..10 {
        bench.say(Event::Append {
            id: "last".into(),
            text: format!("line {index}\n").into(),
        });
        bench.frames(2);
    }
    bench.settle_text();
    assert_eq!(bench.control("41 commands").unwrap().rect, line);
}

#[test]
fn earlier_calls_that_join_a_block_leave_the_text_in_its_place() {
    for opened in [false, true] {
        let calls = |name: &str, count: usize| -> Vec<Item> {
            let ids = (0..count).map(|index| format!("{name}{index}"));
            ids.map(|id| ran(&id, ItemState::Done)).collect()
        };
        let texts = |name: &str| -> Vec<Item> {
            let ids = (0..40).map(|index| format!("{name}{index}"));
            ids.map(|id| answer(&id, &format!("Text {id}"), ItemState::Done))
                .collect()
        };
        let mut bench = Bench::connecting(FakeAgent::silent());
        let mut items = calls("c", 5);
        items.push(answer("z", "Below it", ItemState::Done));
        items.extend(texts("n"));
        // The list of what the agent made is there from the start.
        items.push(shot("last", "last.png"));
        bench.open(items, true);
        bench.settle();
        bench.view.thread.scroll(Scroll::Start);
        bench.settle();
        if opened {
            bench.press("5 commands");
            bench.settle();
        }
        let place = bench.at("Below it").top();
        let mut items = texts("o");
        items.extend(calls("e", 2));
        // An image keeps its room while it loads below a closed block.
        items.push(if opened {
            ran("e2", ItemState::Done)
        } else {
            let mut wide = shot("e2", "e2.png");
            if let ItemKind::Tool(tool) = &mut wide.kind {
                let name = tool.images[0].name.take();
                tool.images[0] = picture(480, 120);
                tool.images[0].name = name;
            }
            wide
        });
        bench.say(Event::Older {
            parent: None,
            items,
            more: false,
        });
        for _ in 0..40 {
            bench.frame(Vec::new());
            assert_eq!(bench.at("Below it").top(), place, "opened: {opened}");
        }
        let line = if opened {
            "8 commands"
        } else {
            "7 commands, 1 tool"
        };
        assert!(bench.control(line).is_some());
    }
}

/// Comparing changes takes time, which many of them take in turns.
#[test]
fn many_changes_are_added_up_over_several_frames() {
    let before: String = (0..450).map(|line| format!("let a{line} = 1;\n")).collect();
    let after = before.replacen("a7 ", "b ", 1);
    let mut items = vec![user("u", "Go")];
    items.extend((0..200).map(|index| {
        let path = format!("/work/project/f{index}.rs");
        call(
            &format!("e{index}"),
            edit(&path, &before, &after),
            ItemState::Done,
        )
    }));
    items.push(answer("z", "Below", ItemState::Done));
    let mut bench = Bench::connecting(FakeAgent::silent());
    bench.open(items, false);
    bench.settle();
    let whole = "200 edited, 200 lines added, 200 removed. Open";
    assert!(bench.control(whole).is_some());
    assert!(bench.has("+200"));
    bench.assert_idle();
}

#[test]
fn the_keyboard_goes_to_the_line_when_its_control_is_gone() {
    let tab_to = |bench: &mut Bench, name: &str| {
        for _ in 0..30 {
            if bench.focused_name().starts_with(name) {
                return;
            }
            bench.key(Key::Tab);
        }
        panic!("{name} is not reached");
    };
    let mut items = vec![user("u", "Go")];
    items.extend((0..7).map(|index| shot(&format!("s{index}"), &format!("s{index}.png"))));
    items.push(answer("z", "Below", ItemState::Done));
    let mut bench = Bench::with(items);
    tab_to(&mut bench, "Show 3 more images");
    bench.key(Key::Enter);
    bench.settle();
    assert_eq!(bench.focused_name(), "7 tools. Close");

    let mut first = command("make a");
    first.output.push("what a said\n");
    let mut bench = working(vec![call("a", first, ItemState::Done)]);
    bench.press("Ran make a");
    for id in ["b", "c", "d", "e"] {
        bench.say(Event::Item(ran(id, ItemState::Done)));
    }
    bench.settle_text();
    tab_to(&mut bench, "Ran make a");
    bench.key(Key::Enter);
    bench.settle_text();
    assert_eq!(bench.focused_name(), "5 commands. Open");
}
