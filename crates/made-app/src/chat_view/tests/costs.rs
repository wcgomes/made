//! What the chat costs: frames, and work in a frame.

use std::time::Instant;

use super::reading::long;
use super::*;
use crate::chat_view::list::Scroll;
use crate::chat_view::TEXT_INTERVAL;

#[test]
fn a_chat_at_rest_asks_for_no_frame() {
    Bench::new().assert_idle();
    let mut bench = Bench::with(long(100));
    bench.assert_idle();
    bench.view.thread.scroll(Scroll::Page(-3.0));
    bench.assert_idle();
    bench.view.thread.scroll(Scroll::Start);
    bench.assert_idle();
    // What stands in the field, and a list, ask for none but the cursor's.
    bench.view.insert_text("a draft");
    bench.settle();
    bench.ctx.memory_mut(|memory| {
        if let Some(id) = memory.focused() {
            memory.surrender_focus(id);
        }
    });
    bench.assert_idle();
}

#[test]
fn an_arriving_answer_asks_for_no_frame_at_once() {
    let mut bench = Bench::with(long(100));
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Item(answer("a", "word", ItemState::Running)));
    bench.settle_text();
    let mut glides = 0;
    for index in 0..120 {
        if index % 4 == 0 {
            bench.say(Event::Append {
                id: "a".into(),
                text: format!("\n\nLine {index}").into(),
            });
        }
        bench.frame(Vec::new());
        glides += usize::from(bench.view.thread.glides());
        assert!(bench.delay > Duration::from_millis(2), "{:?}", bench.delay);
    }
    assert!(glides > 60, "{glides}");
}

#[test]
fn text_is_drawn_at_most_thirty_times_a_second() {
    let mut bench = Bench::with(vec![user("u", "Write")]);
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Item(answer("a", "word", ItemState::Running)));
    bench.settle_text();
    bench.step = 1.0 / 120.0;
    let mut drawn = 0;
    let mut last = String::new();
    for index in 0..120 {
        bench.say(Event::Append {
            id: "a".into(),
            text: format!(" w{index}").into(),
        });
        bench.frame(Vec::new());
        let now = bench.at("word").width().to_string();
        let text = bench.texts.iter().find(|item| item.text.contains("word"));
        let text = text.map_or(now, |item| item.text.clone());
        if text != last {
            drawn += 1;
            last = text;
        } else {
            // Text waits, and has a frame of its own to come.
            assert!(bench.delay <= TEXT_INTERVAL, "{:?}", bench.delay);
        }
    }
    assert!((20..=32).contains(&drawn), "{drawn} times in a second");
    // The last words are not forgotten.
    bench.settle_text();
    assert!(bench.has("w119"));
}

#[test]
fn only_what_is_near_the_screen_is_laid_out() {
    let mut counts = Vec::new();
    for count in [100, 2000] {
        let mut bench = Bench::with(long(count));
        bench.view.thread.scroll(Scroll::Page(-2.0));
        bench.settle();
        bench.frame(Vec::new());
        counts.push(bench.view.thread.laid_out);
        let held = |bench: &Bench| {
            (0..count)
                .filter(|index| bench.view.thread.body(&format!("i{index}")).is_some())
                .count()
        };
        for _ in 0..200 {
            bench.view.thread.scroll(Scroll::Page(-1.0));
            bench.frame(Vec::new());
        }
        assert!(held(&bench) < 220, "{} are held", held(&bench));
    }
    assert!(counts[0] <= 30 && counts[1] <= counts[0] + 2, "{counts:?}");
}

#[test]
fn what_an_answer_costs_does_not_grow_with_the_conversation() {
    let parsed = |count: usize| {
        let mut bench = Bench::with(long(count));
        bench.say(Event::Activity(Activity::Working));
        bench.say(Event::Item(answer("new", ANSWER, ItemState::Running)));
        bench.settle_text();
        let work = |bench: &Bench| {
            let bodies = (0..count).map(|index| format!("i{index}"));
            let bodies = bodies.chain(["new".to_owned()]);
            let documents = bodies.filter_map(|id| {
                let body = bench.view.thread.body(&id)?;
                Some(
                    body.documents()
                        .map(|known| known.work().parsed)
                        .sum::<usize>(),
                )
            });
            documents.sum::<usize>()
        };
        let before = work(&bench);
        for _ in 0..10 {
            bench.say(Event::Append {
                id: "new".into(),
                text: " more".into(),
            });
            bench.frames(3);
        }
        work(&bench) - before
    };
    assert_eq!(parsed(20), parsed(1000));
}

#[test]
fn the_end_glides_into_view_and_arrives() {
    let mut bench = Bench::with(long(40));
    let before = bench.at("Then 39").top();
    bench.say(Event::Item(answer(
        "n",
        "One\n\nTwo\n\nThree",
        ItemState::Done,
    )));
    let mut tops = Vec::new();
    for _ in 0..20 {
        bench.frame(Vec::new());
        tops.push(bench.at("Then 39").top());
    }
    assert!(
        tops[0] > before - 30.0,
        "it does not jump: {before} {tops:?}"
    );
    assert!(
        tops.windows(2).all(|pair| pair[1] <= pair[0] + 0.5),
        "{tops:?}"
    );
    assert_eq!(tops[13], tops[19], "it arrives within 0.2 s: {tops:?}");
    bench.assert_idle();
    // Without motion it is there at once.
    bench.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    bench.settle();
    bench.say(Event::Item(answer("m", "Four\n\nFive", ItemState::Done)));
    bench.frames(2);
    let there = bench.at("Then 39").top();
    bench.frames(20);
    assert_eq!(bench.at("Then 39").top(), there);
}

#[test]
fn only_the_models_in_sight_are_laid_out() {
    for count in [50, 500] {
        let mut bench = Bench::with(vec![user("u", "Hello")]);
        bench.say(super::models::told(super::models::many(count), "p1/m1"));
        bench.frames(2);
        bench.press("Model: ");
        bench.settle();
        let rows = |bench: &Bench| {
            let controls = bench.controls.iter();
            controls
                .filter(|known| known.role == accesskit::Role::RadioButton)
                .filter(|known| !known.name.starts_with("Effort: "))
                .count()
        };
        assert!((5..12).contains(&rows(&bench)), "{} rows", rows(&bench));
        bench.key(Key::ArrowUp);
        assert!(rows(&bench) < 12);
        bench.write("model");
        assert!(rows(&bench) < 12);
    }
}

/// `cargo test --release -p made-app --lib chat_view::tests::costs -- --ignored --nocapture`
#[test]
#[ignore = "measures time; run it in a release build"]
fn a_list_of_five_hundred_models_opens_and_filters_within_a_frame() {
    let mut bench = Bench::with(varied(200));
    bench.size = egui::vec2(1280.0, 800.0);
    bench.triangles = true;
    bench.say(super::models::told(super::models::many(500), "p20/m241"));
    bench.settle();
    let mut opening = Vec::new();
    let mut writing = Vec::new();
    let mut moving = Vec::new();
    let time = |bench: &mut Bench, into: &mut Vec<f64>, events: Vec<egui::Event>| {
        let start = Instant::now();
        bench.frame(events);
        into.push(start.elapsed().as_secs_f64() * 1000.0);
    };
    let key = |key, pressed| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for round in 1..=60 {
        let at = bench.place("Model: ");
        bench.frame(vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            let button = egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            time(&mut bench, &mut opening, vec![button]);
        }
        for _ in 0..4 {
            time(&mut bench, &mut opening, Vec::new());
        }
        assert!(bench.has("Model 241"));
        let words = format!("model {round}");
        for letter in words.chars() {
            let letter = egui::Event::Text(letter.to_string());
            time(&mut bench, &mut writing, vec![letter]);
            time(&mut bench, &mut writing, Vec::new());
        }
        assert!(bench.has(&format!("Model {round}")));
        for _ in 0..2 {
            bench.key(Key::Escape);
            if bench.control("Filter models").is_some() && round % 2 == 0 {
                for pressed in [true, false].repeat(10) {
                    let key = key(Key::ArrowDown, pressed);
                    time(&mut bench, &mut moving, vec![key]);
                }
            }
        }
        assert!(bench.control("Filter models").is_none());
        bench.frames(2);
    }
    for (name, mut times) in [
        ("opening", opening),
        ("filtering", writing),
        ("moving", moving),
    ] {
        times.sort_by(f64::total_cmp);
        let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
        let count = times.len();
        println!(
            "{name}, {count} frames: median {:.2} ms, 95% {:.2} ms, 99% {:.2} ms, most {:.2} ms",
            at(0.5),
            at(0.95),
            at(0.99),
            at(1.0)
        );
        assert!(at(0.95) < 1.0, "{name}: 95% {} ms", at(0.95));
    }
}

/// A conversation in which no two texts are the same, so that no layout is
/// found in a cache.
fn varied(count: usize) -> Vec<Item> {
    let mut items = long(count);
    for (index, item) in items.iter_mut().enumerate() {
        if let ItemKind::Answer(answer) = &mut item.kind {
            let text = answer.text.to_string();
            let words = text.split(' ').enumerate();
            let words: Vec<String> = words
                .map(|(at, word)| match at % 4 {
                    3 => format!("{word} {}", index * 31 + at),
                    _ => word.to_owned(),
                })
                .collect();
            answer.text = words.join(" ").into();
        }
    }
    items
}

/// `cargo test --release -p made-app --lib chat_view::tests::costs -- --ignored --nocapture`
///
/// A frame is what the processor does for it: layout, painting into shapes and
/// their triangles, without the graphics card.
#[test]
#[ignore = "measures time; run it in a release build"]
fn scrolling_through_two_thousand_items_stays_within_a_frame() {
    let mut bench = Bench::with(varied(2000));
    bench.size = egui::vec2(1280.0, 800.0);
    bench.triangles = true;
    bench.settle();
    let mut run = |name: &str, moves: bool, step: &mut dyn FnMut(&mut Bench, usize)| {
        let mut still = 0;
        let mut fewest = usize::MAX;
        let mut shown = bench.texts.clone();
        let mut times: Vec<f64> = (0..600)
            .map(|index| {
                step(&mut bench, index);
                let start = Instant::now();
                bench.frame(Vec::new());
                let time = start.elapsed().as_secs_f64() * 1000.0;
                let same = |(a, b): (&Painted, &Painted)| a.text == b.text && a.rect == b.rect;
                if shown.len() == bench.texts.len() && shown.iter().zip(&bench.texts).all(same) {
                    still += 1;
                }
                shown.clone_from(&bench.texts);
                fewest = fewest.min(shown.len());
                time
            })
            .collect();
        assert!(!moves || still < 60, "{name}: {still} frames did not move");
        // No frame is cheap because it is empty.
        assert!(fewest > 8, "{name}: a frame with {fewest} texts");
        times.sort_by(f64::total_cmp);
        let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
        println!(
            "{name}: median {:.2} ms, 95% {:.2} ms, 99% {:.2} ms, most {:.2} ms",
            at(0.5),
            at(0.95),
            at(0.99),
            at(1.0)
        );
        (at(0.95), at(1.0))
    };
    let mut limits = vec![run("at rest", false, &mut |_, _| {})];
    limits.push(run(
        "scrolling up, 120 points a frame",
        true,
        &mut |bench, _| {
            bench.view.thread.scroll(Scroll::By(120.0));
        },
    ));
    limits.push(run("scrolling down again", true, &mut |bench, _| {
        bench.view.thread.scroll(Scroll::By(-120.0));
    }));
    limits.push(run("a page a frame", false, &mut |bench, _| {
        bench.view.thread.scroll(Scroll::Page(-1.0));
    }));
    limits.push(run(
        "an answer of 20 KB in 10 seconds",
        false,
        &mut |bench, index| {
            if index == 0 {
                bench.say(Event::Activity(Activity::Working));
                bench.say(Event::Item(answer("new", "", ItemState::Running)));
                bench.view.thread.scroll(Scroll::End);
            }
            let end = if index % 12 == 11 { "\n\n" } else { " " };
            let text = format!("**word{index}** and what else comes{end}").into();
            bench.say(Event::Append {
                id: "new".into(),
                text,
            });
        },
    ));
    for (most, worst) in limits {
        assert!(most < 8.0 && worst < 16.0, "95% {most} ms, most {worst} ms");
    }
}
