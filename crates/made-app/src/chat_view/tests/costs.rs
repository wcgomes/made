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
        }
        assert!(bench.delay <= TEXT_INTERVAL + Duration::from_millis(20));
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

/// `cargo test --release -p made-app --lib chat_view::tests::costs -- --ignored --nocapture`
#[test]
#[ignore = "measures time; run it in a release build"]
fn scrolling_through_two_thousand_items_stays_within_a_frame() {
    let mut bench = Bench::with(long(2000));
    bench.size = egui::vec2(1280.0, 800.0);
    bench.settle();
    let mut run = |name: &str, step: &mut dyn FnMut(&mut Bench, usize)| {
        let mut times: Vec<f64> = (0..600)
            .map(|index| {
                step(&mut bench, index);
                let start = Instant::now();
                bench.frame(Vec::new());
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
        println!(
            "{name}: median {:.2} ms, 95% {:.2} ms, 99% {:.2} ms, most {:.2} ms",
            at(0.5),
            at(0.95),
            at(0.99),
            at(1.0)
        );
        at(0.95)
    };
    let still = run("at rest", &mut |_, _| {});
    let up = run("scrolling up, 120 points a frame", &mut |bench, _| {
        bench.view.thread.scroll(Scroll::By(120.0));
    });
    let back = run("scrolling down again", &mut |bench, _| {
        bench.view.thread.scroll(Scroll::By(-120.0));
    });
    let pages = run("a page a frame", &mut |bench, _| {
        bench.view.thread.scroll(Scroll::Page(-1.0));
    });
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Item(answer("new", "", ItemState::Running)));
    bench.view.thread.scroll(Scroll::End);
    bench.settle_text();
    let mut run_text = Vec::new();
    for index in 0..600 {
        bench.say(Event::Append {
            id: "new".into(),
            text: format!("word{index} ").into(),
        });
        let start = Instant::now();
        bench.frame(Vec::new());
        run_text.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    run_text.sort_by(f64::total_cmp);
    println!(
        "an answer that grows: median {:.2} ms, 95% {:.2} ms",
        run_text[300], run_text[570]
    );
    for time in [still, up, back, pages, run_text[570]] {
        assert!(time < 8.3, "{time} ms is more than a frame at 120 Hz");
    }
}
