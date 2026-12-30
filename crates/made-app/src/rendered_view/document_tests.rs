//! A document in something that scrolls: it looks like the file view, costs
//! what is new and what is on screen, and lets nothing jump.
//!
//! Work is counted, not timed.

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rangef, Rect, Shape};
use made_explorer::root_switch::RootGeneration;

use super::document::{Document, DocumentOutput, Extent};
use super::{
    HitKind, LinkActivation, MarkupKind, RenderedParams, RenderedView, FRAME_TEXT, TOP_PADDING,
};
use crate::theme;

const WIDTH: f32 = 700.0;
const LEFT: f32 = 24.0;

/// A text as painted: what it says, where, and its colors.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    text: String,
    at: (i32, i32),
    colors: Vec<(usize, Color32)>,
}

fn items(output: &egui::FullOutput, origin: Pos2) -> Vec<Item> {
    fn visit(shape: &Shape, origin: Pos2, found: &mut Vec<Item>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, origin, found)),
            Shape::Text(text) => {
                let job = &text.galley.job;
                let at = (text.pos - origin) * 10.0;
                let sections = job.sections.iter().map(|section| {
                    let range = &section.byte_range;
                    (range.end.0 - range.start.0, section.format.color)
                });
                found.push(Item {
                    text: job.text.clone(),
                    at: (at.x.round() as i32, at.y.round() as i32),
                    colors: sections.collect(),
                });
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, origin, &mut found);
    }
    found
}

/// A window that shows one document and scrolls it.
struct Bench {
    ctx: egui::Context,
    document: Document,
    scroll: f32,
    height: f32,
    width: f32,
    time: f64,
    extent: Extent,
    last: DocumentOutput,
    items: Vec<Item>,
    /// When the document asked for its next frame.
    delay: Duration,
    copied: Option<String>,
}

impl Bench {
    fn empty() -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut bench = Self {
            ctx,
            document: Document::new(),
            scroll: 0.0,
            height: 600.0,
            width: WIDTH,
            time: 0.0,
            extent: Extent {
                height: 0.0,
                shift: 0.0,
            },
            last: DocumentOutput::default(),
            items: Vec::new(),
            delay: Duration::MAX,
            copied: None,
        };
        bench.document.look_as_a_file();
        // The fonts are installed after the first frame.
        bench.frame(Vec::new());
        bench.frame(Vec::new());
        bench
    }

    fn new(text: &str) -> Self {
        let mut bench = Self::empty();
        bench.document.append(text);
        bench.settle();
        bench
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 1.0 / 60.0;
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, self.height));
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(raw, |ui| {
            theme::track_focus_visible(ui.ctx());
            ui.set_clip_rect(screen);
            let visible = Rangef::new(self.scroll, self.scroll + self.height);
            self.extent = self.document.lay_out(ui, self.width, visible);
            self.scroll += self.extent.shift;
            let origin = Pos2::new(LEFT, -self.scroll);
            self.last = self.document.paint(ui, origin, &RenderedParams::default());
        });
        if let Some(reveal) = self.last.reveal {
            if reveal.to_top {
                self.scroll = reveal.range.min;
            } else if reveal.range.min < self.scroll {
                self.scroll = reveal.range.min.max(0.0);
            } else if reveal.range.max > self.scroll + self.height {
                self.scroll = reveal.range.max - self.height;
            }
        }
        output.textures_delta.clear();
        self.items = items(&output, Pos2::new(LEFT, 0.0));
        self.delay = output
            .viewport_output
            .values()
            .map(|viewport| viewport.repaint_delay)
            .min()
            .unwrap_or(Duration::MAX);
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
    }

    /// Frames until everything on screen is there in its colors.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut quiet = 0;
        while quiet < 3 {
            self.frame(Vec::new());
            quiet = if self.document.is_busy() {
                0
            } else {
                quiet + 1
            };
            if quiet == 0 {
                assert!(Instant::now() < deadline, "the document did not settle");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn append(&mut self, text: &str) {
        self.document.append(text);
        self.frame(Vec::new());
    }

    fn has(&self, text: &str) -> bool {
        self.items.iter().any(|item| item.text.contains(text))
    }

    /// Where `text` is on screen.
    fn y(&self, text: &str) -> i32 {
        let item = self.items.iter().find(|item| item.text.contains(text));
        item.unwrap_or_else(|| panic!("{text:?} is not on screen"))
            .at
            .1
    }

    fn press(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn click(&mut self, at: Pos2) {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.press(at, true);
        self.press(at, false);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
    }

    fn hit(&self, kind: HitKind) -> Pos2 {
        let hits = self.document.hits();
        let hit = hits.iter().find(|hit| hit.kind == kind);
        hit.expect("such a hit").rect.center()
    }

    /// Whether the document leaves the window alone.
    fn assert_idle(&mut self) {
        // Hover effects of the frames before may still end.
        for _ in 0..60 {
            self.frame(Vec::new());
        }
        assert_eq!(self.delay, Duration::MAX, "no frame is asked for");
    }
}

fn fixture(name: &str) -> String {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../made-explorer/tests/fixtures/markup/"
    );
    std::fs::read_to_string(format!("{folder}{name}")).expect("a fixture")
}

const FIXTURES: [&str; 6] = [
    "README.md",
    "code.md",
    "gfm.md",
    "nested.md",
    "html-subset.md",
    "malformed.html",
];

/// Every kind of block, with lines of code in it that end up colored.
const SECTION: &str = "## Part\n\nSome *text* with a [link](https://example.org) and `code`.\n\n\
    - one\n- two\n\n```rust\nlet x = 1;\nlet y = \"a\";\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
    > quote\n\n";

/// What the file view paints for `text`.
fn preview(text: &str, height: f32) -> Vec<Item> {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut view = RenderedView::new(MarkupKind::Markdown);
    view.set_debounce(Duration::ZERO);
    view.set_source(text, RootGeneration::INITIAL);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut quiet = 0;
    loop {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(WIDTH + 2.0 * LEFT, height),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            view.ui(ui, &RenderedParams::default());
        });
        output.textures_delta.clear();
        let busy = view.document().is_none() || view.is_parsing() || view.is_highlighting();
        quiet = if busy { 0 } else { quiet + 1 };
        if quiet == 4 {
            return items(&output, Pos2::new(LEFT, TOP_PADDING));
        }
        assert!(Instant::now() < deadline, "the preview did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Colors the code of `text` once without a limit. The rules of a language are
/// compiled at their first use, which a slow computer may not do in time.
fn compile_rules(text: &str) {
    for block in text.split("```").skip(1).step_by(2) {
        let (language, code) = block.split_once('\n').unwrap_or((block, ""));
        if let Some(extension) = super::language_extension(language) {
            let path = format!("code.{extension}");
            let highlighter = crate::editor_view::shared_highlighter();
            drop(highlighter.highlight_with_clock(path.as_ref(), code, || Duration::ZERO));
        }
    }
}

#[test]
fn a_document_looks_as_in_the_file_view() {
    for name in FIXTURES {
        let text = fixture(name);
        compile_rules(&text);
        let expected = preview(&text, 6000.0);
        let mut bench = Bench::empty();
        bench.height = 6000.0;
        // In pieces, with a frame for each.
        let chars: Vec<char> = text.chars().collect();
        for piece in chars.chunks(37) {
            bench.append(&piece.iter().collect::<String>());
        }
        bench.settle();
        assert!(!expected.is_empty());
        for (found, expected) in bench.items.iter().zip(&expected) {
            assert_eq!(found, expected, "{name}");
        }
        assert_eq!(bench.items.len(), expected.len(), "{name}");
    }
}

/// The color of `part` in the text that has it.
fn color_of(items: &[Item], part: &str) -> Color32 {
    let found = items
        .iter()
        .find_map(|item| Some((item, item.text.find(part)?)));
    let (item, at) = found.unwrap_or_else(|| panic!("{part} is painted"));
    let mut end = 0;
    let own = item.colors.iter().find(|(length, _)| {
        end += length;
        at < end
    });
    own.expect("a color").1
}

#[test]
fn headings_and_inline_code_of_an_answer_have_colors_of_their_own() {
    let text = "### Title\n\nwords `code` **strong** [link `within`](https://example.com)\n\n\
                - point\n\n| Head |\n|---|\n| **cell** |\n\n\
                <table><tr><th>Side</th><td>value</td></tr></table>\n";
    let mut bench = Bench::empty();
    bench.document = Document::new();
    bench.append(text);
    bench.settle();
    let color = |part: &str| color_of(&bench.items, part);
    let (heading, code) = (color("Title"), color("code"));
    assert_ne!(heading, theme::TEXT_PRIMARY);
    assert_ne!(code, theme::TEXT_PRIMARY);
    assert_ne!(heading, code);
    for part in ["words", "strong", "point", "cell", "Side", "value"] {
        assert_eq!(color(part), theme::TEXT_PRIMARY, "{part}");
    }
    assert_eq!(color("within"), theme::ACCENT);
    assert_eq!(color("Head"), theme::TEXT_SECONDARY);

    // What the agent thought stays quiet.
    let mut quiet = Bench::empty();
    quiet.document.make_quiet();
    quiet.append(text);
    quiet.settle();
    for part in ["Title", "words", "code"] {
        assert_eq!(color_of(&quiet.items, part), theme::TEXT_TERTIARY, "{part}");
    }
}

#[test]
fn only_what_is_on_screen_is_laid_out_and_painted() {
    let mut bench = Bench::new(&SECTION.repeat(400));
    let all = bench.extent.height;
    assert!(all > 50_000.0, "{all}");
    let stats = bench.document.stats();
    assert!((5..40).contains(&stats.blocks_painted), "{stats:?}");
    bench.scroll = all / 2.0;
    bench.frame(Vec::new());
    let stats = bench.document.stats();
    assert!((5..40).contains(&stats.blocks_painted), "{stats:?}");
    assert!(stats.text_laid_out <= FRAME_TEXT, "{stats:?}");
    // None of it is on screen.
    for scroll in [-5000.0, 1e7] {
        bench.scroll = scroll;
        bench.frame(Vec::new());
        assert_eq!(bench.document.stats().blocks_painted, 0);
        assert_eq!(bench.document.stats().text_laid_out, 0);
        assert_eq!(bench.extent.shift, 0.0);
        assert!(bench.items.is_empty() && bench.extent.height > 50_000.0);
    }
    // And its top is, below something else.
    bench.scroll = -500.0;
    bench.settle();
    assert!(bench.has("Part") && !bench.has("quote"));
}

/// What adding the same text costs after `times` sections.
fn cost_after(times: usize) -> (super::document::DocumentWork, usize) {
    let mut bench = Bench::empty();
    bench.document.append(&SECTION.repeat(times));
    bench.settle();
    bench.scroll = (bench.extent.height - 300.0).max(0.0);
    bench.settle();
    let before = bench.document.work();
    let mut laid = 0;
    let added = format!("{SECTION}```rust\n{}", "let z = 1;\n".repeat(200));
    for piece in added.as_bytes().chunks(40) {
        bench.append(std::str::from_utf8(piece).expect("ASCII"));
        laid += bench.document.stats().text_laid_out;
        while bench.document.is_busy() {
            std::thread::sleep(Duration::from_millis(1));
            bench.frame(Vec::new());
        }
    }
    let after = bench.document.work();
    let work = super::document::DocumentWork {
        parsed: after.parsed - before.parsed,
        highlighted: after.highlighted - before.highlighted,
        rows: after.rows - before.rows,
    };
    (work, laid)
}

#[test]
fn what_new_text_costs_does_not_grow_with_the_document() {
    let (few, laid_few) = cost_after(2);
    let (many, laid_many) = cost_after(1000);
    assert_eq!(few, many);
    assert!(laid_many <= laid_few + 2048, "{laid_many} after {laid_few}");
    // Every line of code is colored once, and each piece of one as it comes.
    let code = "let z = 1;\n".len() * 200;
    assert!(many.highlighted < 3 * code, "{many:?} for {code}");
}

#[test]
fn an_open_code_block_keeps_its_colors_and_goes_on() {
    let start = "```rust\nlet a = 1; /* a\n";
    let mut bench = Bench::new(start);
    let colored = |bench: &Bench, text: &str| {
        let item = bench.items.iter().find(|item| item.text == text);
        item.map(|item| item.colors.clone())
    };
    let first = colored(&bench, "let a = 1; /* a").expect("the line");
    assert!(first.len() > 2, "{first:?}");
    // A line that is not finished, and one after a comment still open.
    bench.append("b */ let");
    assert_eq!(colored(&bench, "let a = 1; /* a").as_ref(), Some(&first));
    bench.settle();
    bench.append(" b = \"x\";");
    // What was there keeps its colors while a worker looks at the line.
    let line = colored(&bench, "b */ let b = \"x\";").expect("the line");
    assert!(line.len() > 1, "{line:?}");
    bench.settle();
    bench.append("\nlet c = 2;\n```\n\nEnd\n");
    bench.settle();
    let text = "```rust\nlet a = 1; /* a\nb */ let b = \"x\";\nlet c = 2;\n```\n\nEnd\n";
    assert_eq!(bench.items, preview(text, 600.0));
    assert_eq!(bench.items, Bench::new(text).items);
}

#[test]
fn colors_never_outlive_the_code_they_are_of() {
    // A fence that turns out to be in a list, a block that turns out to be
    // another one, and characters of several bytes where others were.
    for (before, after) in [
        (
            "```rust\nlet a = 1;\n``",
            "`\n\n```rust\n\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\n",
        ),
        ("```rust\nlet a", "\u{e9}\u{1f600} = 2;\nlet b = 1;"),
        (
            "- ```rust\n  let abc = 1;\n",
            "text\n\n```rust\nfn f() {}\n```\n",
        ),
        (
            "~~~js\nvar a = 1;\n",
            "~~~\n~~~rust\n\u{1f600}\u{1f600}\u{1f600}\n~~~\n",
        ),
        (
            "[^a]: x\n\n[^a]\n\n    ```rust\n    let a;",
            "\n\n```rust\nlet \u{e9};\n",
        ),
    ] {
        let mut bench = Bench::new(before);
        for c in after.chars() {
            bench.append(&c.to_string());
        }
        bench.settle();
        assert_eq!(bench.items, preview(&format!("{before}{after}"), 600.0));
    }
}

#[test]
fn a_document_at_rest_asks_for_no_frame() {
    let mut bench = Bench::new(&fixture("README.md"));
    bench.assert_idle();
    // Nor one that is not finished.
    bench.append("\n\n```rust\nlet x = 1;\nlet y");
    bench.settle();
    bench.assert_idle();
    // Nor one that is not on screen.
    bench.scroll = 1e6;
    bench.assert_idle();
    // Text that was added is taken in the next frame, and only then.
    bench.append(" = 2;");
    assert!(bench.document.work().parsed > 0);
    bench.assert_idle();
    let empty = &mut Bench::empty();
    empty.assert_idle();
    assert_eq!(empty.extent.height, 0.0);
}

#[test]
fn text_selected_with_the_pointer_is_copied_and_stays_while_the_document_grows() {
    let mut bench = Bench::new("First words here\n\nSecond one\n\nThird");
    let at =
        |bench: &Bench, text: &str, x: f32| Pos2::new(LEFT + x, bench.y(text) as f32 / 10.0 + 8.0);
    let (from, to) = (at(&bench, "First", 0.0), at(&bench, "Second", 400.0));
    bench.frame(vec![egui::Event::PointerMoved(from)]);
    bench.press(from, true);
    bench.frame(vec![egui::Event::PointerMoved(from + egui::vec2(9.0, 0.0))]);
    bench.frame(vec![egui::Event::PointerMoved(to)]);
    assert_eq!(bench.last.selecting, Some(0.0));
    let expected = "First words here\n\nSecond one";
    // In the middle of the drag, and after it.
    bench.append(" and more");
    assert_eq!(bench.document.selected_text().as_deref(), Some(expected));
    // Below the screen, the owner is told how far.
    bench.frame(vec![egui::Event::PointerMoved(Pos2::new(200.0, 640.0))]);
    assert_eq!(bench.last.selecting, Some(40.0));
    bench.frame(vec![egui::Event::PointerMoved(to)]);
    bench.press(to, false);
    bench.append(" text\n\n- Fourth");
    bench.frame(vec![egui::Event::Copy]);
    assert_eq!(bench.copied.as_deref(), Some(expected));
    // Selected text that becomes another one is not selected any more.
    bench.document.select_all();
    assert!(bench
        .document
        .selected_text()
        .is_some_and(|text| text.contains("Fourth")));
    bench.append("\n  ===\n");
    bench.append("\n\nFirst [a] x\n\n[a]: /b\n");
    bench.document.clear_selection();
    assert_eq!(bench.document.selected_text(), None);
}

#[test]
fn links_are_reported_and_never_followed() {
    let mut bench =
        Bench::new("A [link](https://example.org/a) and ![pic](https://example.org/p.png)");
    assert!(bench.has("pic"), "an image shows its text");
    let link = bench.hit(HitKind::Link);
    bench.click(link);
    let web = LinkActivation::Web("https://example.org/a".to_owned());
    assert_eq!(bench.last.link.as_ref(), Some(&web));
    assert_eq!(bench.last.raw.as_deref(), Some("https://example.org/a"));
    bench.frame(Vec::new());
    assert_eq!(bench.last.link, None);
    // The text grows between the press and the release.
    let link = bench.hit(HitKind::Link);
    bench.press(link, true);
    bench.append(" more text");
    bench.press(link, false);
    assert_eq!(bench.last.link.as_ref(), Some(&web));
}

#[test]
fn links_inside_a_document_bring_their_target_on_screen() {
    let filler = "Some text\n\n".repeat(200);
    let text =
        format!("# Top\n\n[go](#far) [^1]\n\n{filler}## Far\n\nhere\n\n{filler}[^1]: The note\n");
    let mut bench = Bench::new(&text);
    let link = bench.hit(HitKind::Link);
    bench.click(link);
    assert!(bench.last.reveal.is_some_and(|reveal| reveal.to_top));
    bench.settle();
    assert!((0..400).contains(&bench.y("Far")), "{}", bench.y("Far"));
    bench.scroll = 0.0;
    bench.settle();
    let note = bench.hit(HitKind::Footnote);
    bench.click(note);
    bench.settle();
    assert!(bench.has("The note"));
    let back = bench.hit(HitKind::FootnoteBack);
    bench.click(back);
    bench.settle();
    assert!(bench.has("go"));
    bench.assert_idle();
}

#[test]
fn tab_goes_through_the_links_and_out_at_either_end() {
    let filler = "Some text\n\n".repeat(100);
    let mut bench = Bench::new(&format!("[one](/a)\n\n{filler}[two](/b)\n"));
    let ctx = bench.ctx.clone();
    assert!(bench.document.enter(&ctx, true));
    bench.settle();
    assert!(bench.has("one"));
    bench.key(Key::Tab, Modifiers::NONE);
    bench.settle();
    assert!(bench.has("two"), "what has the focus is on screen");
    bench.key(Key::Enter, Modifiers::NONE);
    assert!(matches!(bench.last.link, Some(LinkActivation::File(_))));
    bench.key(Key::Tab, Modifiers::NONE);
    assert_eq!(bench.last.left, Some(true));
    bench.frame(Vec::new());
    assert!(!ctx.memory(|memory| memory.has_focus(bench.document.focus_id())));
    assert!(bench.document.enter(&ctx, false));
    bench.settle();
    assert!(bench.has("two"));
    bench.key(Key::Escape, Modifiers::NONE);
    assert!(bench.last.escape);
    assert!(!Bench::new("No link").document.enter(&ctx, true));
}

#[test]
fn nothing_on_screen_moves_when_heights_become_known() {
    let mut text = String::new();
    for index in 0..300 {
        // Wide characters wrap otherwise than estimated.
        text.push_str(&format!(
            "P{index}. {}\n\n",
            "WiW,. ill ".repeat(index % 23 * 3)
        ));
    }
    let mut bench = Bench::new(&text);
    bench.scroll = bench.extent.height * 0.6;
    bench.settle();
    // Upwards, into rows whose heights are estimated.
    for _ in 0..150 {
        let shown: Vec<Item> = bench.items.clone();
        bench.scroll -= 90.0;
        bench.frame(Vec::new());
        let mut both = 0;
        for item in &shown {
            if let Some(now) = bench.items.iter().find(|now| now.text == item.text) {
                both += 1;
                let moved = now.at.1 - item.at.1;
                assert!(
                    (moved - 900).abs() <= 10,
                    "{moved} for {:?}",
                    &item.text[..9]
                );
            }
        }
        assert!(both > 0);
    }
    // And with another width, what is at the top stays there.
    let top = bench
        .items
        .iter()
        .find(|item| item.at.1 >= 0)
        .cloned()
        .expect("a row");
    bench.width = 420.0;
    bench.frame(Vec::new());
    bench.settle();
    assert!((bench.y(&top.text[..6]) - top.at.1).abs() < 900);
    // Nor does it move when the end grows.
    let shown = bench.items.clone();
    for _ in 0..20 {
        bench.append("More text at the end.\n\n");
    }
    assert_eq!(bench.items, shown);
}

#[test]
fn a_large_end_is_parsed_on_a_worker() {
    let mut bench = Bench::empty();
    let list = "- item with some text\n".repeat(20_000);
    bench.document.append(&list);
    bench.frame(Vec::new());
    assert_eq!(bench.document.work().rows, 0, "not in the frame");
    assert!(
        bench.extent.height > 50_000.0,
        "about as tall as it will be"
    );
    // Text that comes meanwhile is not lost.
    bench.document.append("- last\n\nEnd\n");
    bench.settle();
    assert!(bench.has("item with some text"));
    bench.scroll = bench.extent.height - bench.height;
    bench.settle();
    assert!(bench.has("last") && bench.has("End"));
    assert_eq!(bench.document.len(), list.len() + 12);
    // A small text that makes a very large table is no small one.
    let mut bench = Bench::empty();
    let table = format!(
        "{}|\n{}|\n{}",
        "|a".repeat(900),
        "|-".repeat(900),
        "|\n".repeat(900)
    );
    assert!(table.len() < 8 * 1024);
    bench.document.append(&table);
    bench.frame(Vec::new());
    assert_eq!(bench.document.work().rows, 0, "not in the frame");
    bench.settle();
    assert!(bench.document.work().rows > 0);
}

#[test]
fn documents_of_a_window_share_the_work_of_a_frame() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let text = format!("{}\n\n", "word ".repeat(2000));
    let mut documents: Vec<Document> = (0..12).map(|_| Document::new()).collect();
    for document in &mut documents {
        document.append(&text);
    }
    let mut frames = 0;
    while documents.iter().any(Document::is_busy) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 900.0))),
            ..Default::default()
        };
        let before: usize = documents
            .iter()
            .map(|document| document.work().parsed)
            .sum();
        let mut output = ctx.run_ui(raw, |ui| {
            for document in &mut documents {
                document.lay_out(ui, WIDTH, Rangef::new(0.0, 200.0));
            }
        });
        output.textures_delta.clear();
        let after: usize = documents
            .iter()
            .map(|document| document.work().parsed)
            .sum();
        assert!(
            after - before <= 64 * 1024,
            "{} in one frame",
            after - before
        );
        frames += 1;
    }
    assert!((2..10).contains(&frames), "{frames} frames");
}

#[test]
fn a_document_shows_nothing_of_its_text_in_debug_output() {
    let mut bench = Bench::new("Secret words");
    bench.document.append(" more secrets");
    let shown = format!("{:?}", bench.document).to_lowercase();
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
#[ignore = "measures time"]
fn time_of_a_frame_that_takes_new_text() {
    let line = "let value = compute(\"text\", 12) + other; // note\n";
    let row = "| cell one | cell two | cell three |\n";
    for (name, start, piece) in [
        (
            "answer",
            SECTION.repeat(1000),
            "Some more words. ".to_owned(),
        ),
        (
            "open code",
            format!("```rust\n{}", line.repeat(4000)),
            line.to_owned(),
        ),
        (
            "open small code",
            format!("```rust\n{}", line.repeat(150)),
            line.to_owned(),
        ),
        (
            "open list",
            "- item with some text\n".repeat(8000),
            "- item\n".to_owned(),
        ),
        (
            "open table",
            format!("{row}|-|-|-|\n{}", row.repeat(4000)),
            row.to_owned(),
        ),
        (
            "open small table",
            format!("{row}|-|-|-|\n{}", row.repeat(60)),
            row.to_owned(),
        ),
        (
            "footnotes",
            format!("a[^1]\n\n[^1]: {}\n\n", "note ".repeat(30_000)),
            "b ".to_owned(),
        ),
    ] {
        let mut bench = Bench::new(&start);
        bench.scroll = bench.extent.height - 500.0;
        bench.settle();
        let (mut worst, mut all) = (Duration::ZERO, Duration::ZERO);
        for _ in 0..200 {
            let began = Instant::now();
            bench.append(&piece);
            let took = began.elapsed();
            worst = worst.max(took);
            all += took;
            std::thread::sleep(Duration::from_millis(5));
        }
        let began = Instant::now();
        for _ in 0..200 {
            bench.frame(Vec::new());
        }
        let idle = began.elapsed() / 200;
        println!(
            "{name}: {} bytes, {:?} mean, {worst:?} worst, {idle:?} without new text",
            start.len(),
            all / 200
        );
    }
}
