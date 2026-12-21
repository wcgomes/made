//! The rendered Markdown and HTML view (Phase F): headless egui painting
//! assertions for typography, alignment, lists, tables, code, details, links,
//! keyboard use and bounded work, plus the file view toggle, header labels and
//! unsaved-edit rules through a real `ExplorerPane`.
//!
//! Responsiveness is asserted as work, not time: how much text a frame lays
//! out and how much it paints, for documents of every dense shape.

mod file_view_harness;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rect, Shape};
use made_app::explorer_view::{PreviewAction, PreviewDocument};
use made_app::rendered_images::ImageFailure;
use made_app::rendered_view::{
    DocMode, HitKind, LinkActivation, MarkupKind, RenderedParams, RenderedView, FRAME_TEXT,
};
use made_app::theme;
use made_app::url_open::UrlCardAction;
use made_explorer::highlight::Highlighter;
use made_explorer::markup::links::PathBase;
use made_explorer::preview::PreviewKind;
use made_explorer::root_switch::RootGeneration;
use made_remote::protocol::RemotePath;

use file_view_harness::{isolated, pointer_button, snapshot, workspace, AppHarness, PaneHarness};

fn fixture(name: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../made-explorer/tests/fixtures/markup")
            .join(name),
    )
    .expect("markup fixture")
}

// ── A bare view in a bare egui context ──────────────────────────────────────

struct Bench {
    ctx: egui::Context,
    view: RenderedView,
    width: f32,
    height: f32,
    time: f64,
    last: Painted,
    link: Option<LinkActivation>,
    escapes: usize,
    interactive: bool,
}

impl Bench {
    fn new(kind: MarkupKind, source: &str, width: f32, height: f32) -> Self {
        let mut bench = Self::unsettled(kind, source, width, height);
        bench.settle();
        bench
    }

    /// A view that was only told its source.
    fn unsettled(kind: MarkupKind, source: &str, width: f32, height: f32) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut view = RenderedView::new(kind);
        view.set_debounce(Duration::ZERO);
        view.set_source(source, RootGeneration::INITIAL);
        Self {
            ctx,
            view,
            width,
            height,
            time: 0.0,
            last: Painted::default(),
            link: None,
            escapes: 0,
            interactive: true,
        }
    }

    /// Frames until the document is shown, each handed to `each`.
    fn wait_for_document(&mut self, mut each: impl FnMut(&Self)) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.view.document().is_none() {
            assert!(Instant::now() < deadline, "the parse did not finish");
            std::thread::sleep(Duration::from_millis(2));
            self.frame(Vec::new());
            each(self);
        }
    }

    /// Drags the primary button from `from` to `to`.
    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.frame(vec![egui::Event::PointerMoved(from)]);
        self.frame(vec![pointer_button(from, true)]);
        for step in 1..=8 {
            let at = from + (to - from) * (step as f32 / 8.0);
            self.frame(vec![egui::Event::PointerMoved(at)]);
        }
        self.frame(vec![pointer_button(to, false)]);
        self.frame(Vec::new());
    }

    /// What Cmd/Ctrl+C puts on the clipboard.
    fn copy(&mut self) -> Option<String> {
        let output = self.frame(vec![egui::Event::Copy]);
        copied(&output)
    }

    fn markdown(source: &str) -> Self {
        Self::new(MarkupKind::Markdown, source, 900.0, 700.0)
    }

    fn html(source: &str) -> Self {
        Self::new(MarkupKind::Html, source, 900.0, 700.0)
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(self.width, self.height),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.view.poll();
        let mut output = self.ctx.run_ui(raw, |ui| {
            // The app decides this at the start of every frame.
            made_app::theme::track_focus_visible(ui.ctx());
            let interactive = self.interactive;
            let produced = self.view.ui(ui, &RenderedParams { interactive });
            if produced.link.is_some() {
                self.link = produced.link;
            }
            if produced.escape {
                self.escapes += 1;
            }
        });
        output.textures_delta.clear();
        self.last = Painted::of(&output);
        output
    }

    /// Frames until the parse is accepted and everything near the top is
    /// measured, plus two more for responses that lag one frame.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.frame(Vec::new());
            if self.view.document().is_some()
                && !self.view.is_parsing()
                && !self.view.is_highlighting()
            {
                break;
            }
            assert!(Instant::now() < deadline, "the parse did not finish");
            std::thread::sleep(Duration::from_millis(2));
        }
        for _ in 0..4 {
            self.frame(Vec::new());
        }
    }

    fn click_at(&mut self, position: Pos2) {
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![pointer_button(position, true)]);
        self.frame(vec![pointer_button(position, false)]);
        self.frame(Vec::new());
    }

    fn key(&mut self, key: Key) {
        for pressed in [true, false] {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    fn focus_view(&mut self) {
        let id = self.view.focus_id();
        // As if Tab moved it there, so focus rings show.
        made_app::theme::note_keyboard_focus(&self.ctx);
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    fn text(&self, needle: &str) -> &TextItem {
        self.last
            .texts
            .iter()
            .find(|item| item.text.contains(needle))
            .unwrap_or_else(|| panic!("no painted text contains {needle:?}"))
    }

    /// The painted text that is exactly `text`.
    fn exact(&self, text: &str) -> &TextItem {
        self.last
            .texts
            .iter()
            .find(|item| item.text == text)
            .unwrap_or_else(|| panic!("no painted text is exactly {text:?}"))
    }

    fn content_rect(&self) -> Rect {
        self.view.content_rect()
    }
}

// ── Reading what a frame painted ────────────────────────────────────────────

#[derive(Debug, Clone)]
struct TextItem {
    text: String,
    /// The galley's bounds on screen.
    rect: Rect,
    /// Per section: text, size, family name, italics, color.
    sections: Vec<SectionItem>,
    /// Every glyph with its baseline and where it starts on screen.
    glyphs: Vec<(char, Pos2)>,
}

#[derive(Debug, Clone)]
struct SectionItem {
    text: String,
    size: f32,
    family: String,
    italics: bool,
    color: Color32,
    strikethrough: bool,
}

#[derive(Debug, Clone)]
struct RectItem {
    rect: Rect,
    fill: Color32,
    stroked: bool,
    stroke: Color32,
}

#[derive(Debug, Clone, Default)]
struct Painted {
    texts: Vec<TextItem>,
    rects: Vec<RectItem>,
    circles: Vec<(Pos2, f32, Color32, bool)>,
    lines: Vec<[Pos2; 2]>,
}

impl Painted {
    fn of(output: &egui::FullOutput) -> Self {
        let mut painted = Self::default();
        for clipped in &output.shapes {
            painted.visit(&clipped.shape);
        }
        painted
    }

    fn visit(&mut self, shape: &Shape) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| self.visit(shape)),
            Shape::Text(text) => {
                let job = &text.galley.job;
                let sections = job
                    .sections
                    .iter()
                    .map(|section| SectionItem {
                        text: job.text[section.byte_range.start.0..section.byte_range.end.0]
                            .to_owned(),
                        size: section.format.font_id.size,
                        family: format!("{:?}", section.format.font_id.family),
                        italics: section.format.italics,
                        color: if section.format.color == Color32::PLACEHOLDER {
                            text.fallback_color
                        } else {
                            section.format.color
                        },
                        strikethrough: section.format.strikethrough != egui::Stroke::NONE,
                    })
                    .collect();
                self.texts.push(TextItem {
                    text: job.text.clone(),
                    rect: text.galley.rect.translate(text.pos.to_vec2()),
                    sections,
                    glyphs: text
                        .galley
                        .rows
                        .iter()
                        .flat_map(|row| {
                            let at = text.pos + row.pos.to_vec2();
                            row.row
                                .glyphs
                                .iter()
                                .map(move |glyph| (glyph.chr, at + glyph.pos.to_vec2()))
                        })
                        .collect(),
                });
            }
            Shape::Rect(rect) => self.rects.push(RectItem {
                rect: rect.rect,
                fill: rect.fill,
                stroked: rect.stroke.width > 0.0 && rect.stroke.color != Color32::TRANSPARENT,
                stroke: rect.stroke.color,
            }),
            Shape::Circle(circle) => self.circles.push((
                circle.center,
                circle.radius,
                circle.fill,
                circle.stroke.width > 0.0,
            )),
            Shape::LineSegment { points, .. } => self.lines.push(*points),
            _ => {}
        }
    }

    fn all_text(&self) -> String {
        self.texts
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn has_text(&self, needle: &str) -> bool {
        self.texts.iter().any(|item| item.text.contains(needle))
    }

    /// Thin horizontal filled rectangles wider than `min_width`: rules.
    fn rules(&self, min_width: f32) -> Vec<Rect> {
        self.rects
            .iter()
            .filter(|item| {
                item.rect.height() <= 2.5
                    && item.rect.width() >= min_width
                    && item.fill != Color32::TRANSPARENT
            })
            .map(|item| item.rect)
            .collect()
    }
}

fn section<'a>(item: &'a TextItem, needle: &str) -> &'a SectionItem {
    item.sections
        .iter()
        .find(|section| section.text.contains(needle))
        .unwrap_or_else(|| panic!("no section contains {needle:?} in {:?}", item.text))
}

// ── Scenario: Markdown typography ───────────────────────────────────────────

const BODY: f32 = 14.0;

#[test]
fn headings_follow_github_relative_sizes_with_rules_under_levels_one_and_two() {
    let bench = Bench::markdown(
        "# One\n\n## Two\n\n### Three\n\n#### Four\n\n##### Five\n\n###### Six\n\nbody text\n",
    );
    let size = |needle: &str| section(bench.text(needle), needle).size;
    let body = size("body text");
    assert!((body - BODY).abs() < 0.01, "body text is {body}");
    for (needle, ratio) in [
        ("One", 2.0),
        ("Two", 1.5),
        ("Three", 1.25),
        ("Four", 1.0),
        ("Five", 0.875),
        ("Six", 0.85),
    ] {
        let got = size(needle) / body;
        assert!((got - ratio).abs() < 0.02, "{needle}: {got} vs {ratio}");
    }
    // A bottom rule under levels 1 and 2 only, each below its heading.
    let rules = bench.last.rules(200.0);
    assert_eq!(rules.len(), 2, "rules: {rules:?}");
    assert!(rules[0].top() >= bench.text("One").rect.bottom() - 1.0);
    assert!(rules[0].top() <= bench.text("Two").rect.top());
    assert!(rules[1].top() >= bench.text("Two").rect.bottom() - 1.0);
    assert!(rules[1].top() <= bench.text("Three").rect.top());
    // Level 6 is muted.
    let six = section(bench.text("Six"), "Six").color;
    let five = section(bench.text("Five"), "Five").color;
    assert_ne!(six, five, "level 6 is muted");
}

#[test]
fn setext_headings_render_as_headings() {
    let bench = Bench::markdown("Title\n=====\n\nSub\n---\n\nbody\n");
    assert!(section(bench.text("Title"), "Title").size > section(bench.text("Sub"), "Sub").size);
    assert!(section(bench.text("Sub"), "Sub").size > section(bench.text("body"), "body").size);
}

#[test]
fn strong_emphasis_and_headings_use_distinct_faces_not_color_alone() {
    let bench = Bench::markdown("plain **strong** *em* ***both*** ~~gone~~ `code`\n\n## Head\n");
    let line = bench.text("plain");
    let plain = section(line, "plain");
    let strong = section(line, "strong");
    let em = section(line, "em");
    let both = section(line, "both");
    assert_eq!(plain.family, "Name(\"document\")");
    assert!(strong.family.contains("document-bold"), "{}", strong.family);
    assert!(!strong.family.contains("italic"), "{}", strong.family);
    assert!(em.family.contains("document-italic"), "{}", em.family);
    assert!(
        both.family.contains("document-bold-italic"),
        "{}",
        both.family
    );
    // Until a real slanted face is bundled, egui slants the emphasized run.
    assert_eq!(
        em.italics,
        made_app::render::document_font_needs_synthetic_slant(false, true)
    );
    assert!(section(line, "gone").strikethrough);
    assert!(section(line, "code").family.contains("Monospace"));
    // The heading is bold and larger than the body.
    let head = section(bench.text("Head"), "Head");
    assert!(head.family.contains("document-bold"), "{}", head.family);
    assert!(head.size > plain.size);
}

#[test]
fn ordered_lists_honor_their_start_and_bullets_vary_by_depth() {
    let bench = Bench::markdown(&fixture("nested.md"));
    let numbers: Vec<&str> = bench
        .last
        .texts
        .iter()
        .map(|item| item.text.as_str())
        .filter(|text| matches!(*text, "3." | "4."))
        .collect();
    assert_eq!(numbers, ["3.", "4."], "numbering starts at 3");
    // Each nesting level is indented further than the one before.
    let left = |needle: &str| bench.text(needle).rect.left();
    assert!(left("third") < left("level one"));
    assert!(left("level one") < left("level two"));
    assert!(left("level two") < left("level three"));

    let bullets = Bench::markdown("- a\n  - b\n    - c\n");
    let disc = bullets
        .last
        .circles
        .iter()
        .filter(|(_, _, fill, stroked)| *fill != Color32::TRANSPARENT && !stroked)
        .count();
    let ring = bullets
        .last
        .circles
        .iter()
        .filter(|(_, _, fill, stroked)| *fill == Color32::TRANSPARENT && *stroked)
        .count();
    let square = bullets
        .last
        .rects
        .iter()
        .filter(|item| {
            item.fill != Color32::TRANSPARENT
                && (item.rect.width() - item.rect.height()).abs() < 0.5
                && item.rect.width() < 8.0
        })
        .count();
    assert_eq!((disc, ring, square), (1, 1, 1), "disc, ring and square");
}

#[test]
fn task_items_show_checked_and_unchecked_boxes_that_cannot_be_toggled() {
    let mut bench = Bench::markdown("- [x] done item\n- [ ] open item\n");
    let boxes: Vec<&RectItem> = bench
        .last
        .rects
        .iter()
        .filter(|item| (item.rect.width() - 12.0).abs() < 0.5 && item.rect.height() < 13.0)
        .collect();
    assert_eq!(boxes.len(), 2, "two task boxes: {boxes:?}");
    let filled = boxes
        .iter()
        .filter(|item| item.fill != Color32::TRANSPARENT)
        .count();
    assert_eq!(filled, 1, "only the checked box is filled");
    let before = bench.last.all_text();
    let target = boxes[1].rect.center();
    bench.click_at(target);
    assert_eq!(bench.last.all_text(), before);
    let checked = bench
        .last
        .rects
        .iter()
        .filter(|item| (item.rect.width() - 12.0).abs() < 0.5 && item.fill != Color32::TRANSPARENT)
        .count();
    assert_eq!(checked, 1, "a click does not toggle a task box");
}

#[test]
fn each_quote_level_shows_its_own_left_bar() {
    let bench = Bench::markdown("> outer\n>\n> > inner\n");
    let mut bars: Vec<f32> = bench
        .last
        .rects
        .iter()
        .filter(|item| item.rect.width() <= 4.0 && item.rect.height() > 8.0)
        .map(|item| item.rect.left())
        .collect();
    bars.sort_by(f32::total_cmp);
    bars.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    assert_eq!(bars.len(), 2, "two bars at different depths: {bars:?}");
    assert!(bench.text("inner").rect.left() > bench.text("outer").rect.left());
}

#[test]
fn gfm_elements_render_with_decoded_references_and_linked_autolinks() {
    let bench = Bench::markdown(&fixture("gfm.md"));
    let painted = bench.last.all_text();
    assert!(painted.contains('\u{a9}'), "&copy; decoded: {painted}");
    assert!(painted.contains('\u{2014}'), "&#8212; decoded");
    let struck = bench
        .last
        .texts
        .iter()
        .flat_map(|item| item.sections.iter())
        .find(|section| section.text.contains("struck"))
        .expect("struck text");
    assert!(struck.strikethrough);
    let hits = bench.view.hits();
    let raws: Vec<&str> = hits.iter().map(|hit| &*hit.raw).collect();
    assert!(
        raws.iter().any(|raw| raw.contains("example.com")),
        "{raws:?}"
    );
    assert!(
        raws.iter()
            .any(|raw| raw.starts_with("https://angle.example")),
        "{raws:?}"
    );
    assert!(
        hits.iter().any(|hit| hit.kind == HitKind::Footnote),
        "footnote references are links"
    );
    // Setext heading, and the footnote definitions after the blocks.
    assert!(bench.last.has_text("Setext Heading"));
}

#[test]
fn footnote_definitions_follow_the_blocks_and_link_back() {
    let mut bench = Bench::markdown("Text[^a] more.\n\n[^a]: The note.\n");
    assert!(bench.last.has_text("The note."));
    let reference = bench
        .view
        .hits()
        .iter()
        .find(|hit| hit.kind == HitKind::Footnote)
        .expect("reference")
        .rect;
    assert!(
        bench.text("The note.").rect.top() > reference.top(),
        "the definition is at the end"
    );
    assert!(
        bench
            .view
            .hits()
            .iter()
            .any(|hit| hit.kind == HitKind::FootnoteBack),
        "the definition links back"
    );
    // Following the reference scrolls nowhere harmful and reports no web link.
    bench.click_at(reference.center());
    assert_eq!(bench.link, None);
}

// ── Scenario: Code blocks are highlighted ───────────────────────────────────

fn file_view_colors(name: &str, code: &str) -> Vec<Color32> {
    let path = RemotePath::new(format!("/srv/{name}")).unwrap();
    let document = PreviewDocument::from_remote(
        &path,
        made_remote::protocol::PreviewKind::Text,
        code.as_bytes(),
        &no_time_limit(),
    );
    let mut colors: Vec<Color32> = document
        .lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .map(|span| Color32::from_rgb(span.color[0], span.color[1], span.color[2]))
        .collect();
    colors.dedup();
    colors
}

fn distinct(colors: impl IntoIterator<Item = Color32>) -> Vec<Color32> {
    let mut colors: Vec<Color32> = colors.into_iter().collect();
    colors.sort_by_key(|color| color.to_array());
    colors.dedup();
    colors
}

#[test]
fn tagged_code_blocks_use_the_file_view_grammars_and_colors() {
    let blocks = [
        ("fn main", "a.rs", "fn main() {}"),
        ("const x", "a.ts", "const x: number = 1;"),
        ("color: red", "a.css", "a { color: red; }"),
        ("echo hi", "a.sh", "echo hi"),
    ];
    let expected: Vec<Vec<Color32>> = blocks
        .iter()
        .map(|(_, name, code)| distinct(file_view_colors(name, code)))
        .collect();
    // A grammar's first parse compiles its patterns, seconds in a debug build
    // on a busy machine, which would spend the document's highlight time:
    // compile them first in the highlighter the document uses.
    for (_, name, code) in blocks {
        let _ =
            made_app::editor_view::shared_highlighter().highlight(std::path::Path::new(name), code);
    }
    let bench = Bench::markdown(&fixture("code.md"));
    for ((needle, _, _), expected) in blocks.into_iter().zip(expected) {
        let item = bench.text(needle);
        let painted = distinct(item.sections.iter().map(|section| section.color));
        assert_eq!(painted, expected, "{needle} uses the file view colors");
        assert!(
            item.sections
                .iter()
                .all(|section| section.family.contains("Monospace")),
            "{needle} is monospace"
        );
    }
    assert!(
        distinct(bench.text("fn main").sections.iter().map(|s| s.color)).len() >= 2,
        "the rust block is colored"
    );
    for plain in ["whatever", "untagged", "indented code"] {
        let colors = distinct(bench.text(plain).sections.iter().map(|s| s.color));
        assert_eq!(colors.len(), 1, "{plain} is plain monospace: {colors:?}");
        assert!(bench.text(plain).sections[0].family.contains("Monospace"));
    }
}

#[test]
fn a_code_line_wider_than_the_pane_scrolls_instead_of_wrapping() {
    let bench = Bench::new(MarkupKind::Markdown, &fixture("code.md"), 320.0, 700.0);
    let wide = bench.text("a very very very");
    assert!(
        wide.rect.width() > 320.0,
        "the line keeps its width: {}",
        wide.rect.width()
    );
    assert_eq!(wide.text.lines().count(), 1, "no wrapping");
    assert!(bench.view.stats().hscroll_regions >= 1);
}

// ── Scenario: tables ────────────────────────────────────────────────────────

#[test]
fn table_columns_align_per_their_markers_and_the_header_is_distinct() {
    let bench = Bench::markdown(&fixture("gfm.md"));
    let left = |needle: &str| bench.exact(needle).rect;
    // Left, center and right columns line up between header and rows.
    assert!((left("Left").left() - left("a").left()).abs() < 1.5);
    assert!((left("Center").center().x - left("b").center().x).abs() < 1.5);
    assert!((left("Right").right() - left("f").right()).abs() < 1.5);
    assert!(left("Right").left() < left("f").left(), "right aligned");
    // Header cells are bold; body cells are not.
    assert!(section(bench.exact("Left"), "Left")
        .family
        .contains("document-bold"));
    assert!(!section(bench.exact("d"), "d")
        .family
        .contains("document-bold"));
    // Rows are separated by rules.
    assert!(!bench.last.rules(30.0).is_empty());
}

#[test]
fn a_table_whose_words_do_not_fit_the_pane_scrolls_horizontally_without_breaking_them() {
    let mut source = String::from("|");
    for column in 0..6 {
        source.push_str(&format!(" column_number_{column}_heading |"));
    }
    source.push_str("\n|");
    for _ in 0..6 {
        source.push_str("---|");
    }
    source.push_str("\n|");
    for column in 0..6 {
        source.push_str(&format!(" a_fairly_long_cell_value_{column} |"));
    }
    source.push('\n');
    let bench = Bench::new(MarkupKind::Markdown, &source, 400.0, 600.0);
    assert!(bench.view.stats().hscroll_regions >= 1);
    let cell = bench.text("a_fairly_long_cell_value_5");
    assert!(cell.rect.height() < 25.0, "one line: {:?}", cell.rect);
    assert!(
        cell.rect.right() > 400.0,
        "the last column is off screen to the right"
    );
}

/// Where a line of `item` ends inside a word.
fn broken_word(item: &TextItem) -> Option<String> {
    item.glyphs
        .windows(2)
        .position(|pair| {
            let wrapped = pair[1].1.y > pair[0].1.y + 8.0 && pair[1].1.x < pair[0].1.x;
            wrapped && !pair[0].0.is_whitespace() && pair[0].0 != '-'
        })
        .map(|at| item.glyphs.iter().map(|(c, _)| *c).take(at + 2).collect())
}

/// How wide the table of `source` and the column are in `pane`, and whether
/// the table scrolls sideways.
fn table_in(source: &str, pane: f32) -> (f32, f32, bool, Bench) {
    let bench = Bench::new(MarkupKind::Markdown, source, pane, 2_000.0);
    let (_, _, all) = grid(&bench);
    let scrolls = bench.view.stats().hscroll_regions > 0;
    (all.width(), bench.content_rect().width(), scrolls, bench)
}

#[test]
fn a_table_wraps_to_the_column_of_a_narrow_pane_while_its_words_fit() {
    let readme = "| System | Download |\n|---|---|\n| Windows 10 (1809 or later) and Windows 11, x64 | `made-<version>-windows-x64-setup.exe` |\n| macOS 12 or later, Apple silicon | `made-<version>-macos-arm64.pkg` (installer) or `made-<version>-macos-arm64.zip` (portable app) |\n| Linux x64 with glibc 2.35 or later (Ubuntu 22.04, Ubuntu 24.04, current Fedora) | `made-<version>-linux-x64.AppImage` |\n";
    let sentences = format!(
        "|{}\n|{}\n|{}\n",
        " a heading |".repeat(4),
        "---|".repeat(4),
        " some rather short words in a cell that go on for a while |".repeat(4)
    );
    for (source, narrowest) in [(readme, 300), (sentences.as_str(), 540)] {
        for pane in (narrowest..960).step_by(11) {
            let (table, column, scrolls, bench) = table_in(source, pane as f32);
            assert!(!scrolls, "in {pane}");
            assert!(
                (table - column).abs() < 0.6,
                "{table} of {column} in {pane}"
            );
            for item in &bench.last.texts {
                assert_eq!(broken_word(item), None, "in {pane}");
            }
        }
    }
    // Below what its columns need at least, it scrolls instead, and no word is
    // broken there either.
    for (source, pane) in [(readme, 280), (sentences.as_str(), 500)] {
        let (table, column, scrolls, bench) = table_in(source, pane as f32);
        assert!(scrolls && table > column, "{table} of {column} in {pane}");
        assert!(table < column + 80.0, "no wider than it has to be: {table}");
        for item in &bench.last.texts {
            assert_eq!(broken_word(item), None, "in {pane}");
        }
    }
}

#[test]
fn no_cell_of_a_column_has_its_words_broken_by_the_others() {
    // The longest word is in a cell that is far from the widest of its column,
    // in each way a word can be written.
    let words = "some rather short words that go on for a good while ".repeat(5);
    for (cell, piece) in [
        ("a_really_long_identifier_name_of_a_thing", false),
        ("`a_really_long_identifier_of_code`", true),
        ("**a_really_long_identifier_in_bold**", false),
        ("a_really_**long**_identifier_`of`_parts", true),
        ("see [a_really_long_identifier_link](u)", false),
    ] {
        let mut source = String::from("| k | v |\n|---|---|\n");
        for at in 0..40 {
            let cell = if at == 30 { cell } else { words.as_str() };
            source += &format!("| {words} | {cell} |\n");
        }
        // In the first, the column is as narrow as it gets.
        for pane in [300.0, 520.0, 640.0, 900.0] {
            let bench = Bench::new(MarkupKind::Markdown, &source, pane, 60_000.0);
            let scrolls = bench.view.stats().hscroll_regions > 0;
            assert_eq!(scrolls, pane < 500.0, "{cell} in {pane}");
            let item = bench.text("a_really");
            assert_eq!(broken_word(item), None, "{cell} in {pane}");
            let chips = bench.last.rects.iter();
            let chips = chips.filter(|item| item.fill == theme::BG_SELECTED).count();
            assert_eq!(chips > 0, piece, "{cell}");
        }
    }
    // That of a header is bold.
    let heading = "a_mmmmmmmmmmmmmmmmmm_word";
    let rows = format!("| {words} | {words} |\n").repeat(4);
    let source = format!("| k | {heading} |\n|---|---|\n{rows}");
    let bench = Bench::new(MarkupKind::Markdown, &source, 300.0, 9_000.0);
    assert_eq!(broken_word(bench.text(heading)), None);
    // Text written without spaces may be broken anywhere, as elsewhere.
    let cjk = "\u{6f22}\u{5b57}".repeat(60);
    let source = format!("| k | v |\n|---|---|\n| {cjk} | {cjk} |\n");
    let (table, column, scrolls, _) = table_in(&source, 400.0);
    assert!(!scrolls && (table - column).abs() < 0.6, "{table} {column}");
}

#[test]
fn a_word_longer_than_a_column_may_get_is_broken_and_scrolls_no_further() {
    let word = "x".repeat(300);
    let source = format!("| k | v |\n|---|---|\n| {word} | {word} |\n");
    let (table, _, scrolls, _) = table_in(&source, 500.0);
    assert!(scrolls && (839.0..845.0).contains(&table), "{table}");
    let (table, column, scrolls, _) = table_in(&source, 1_000.0);
    assert!(!scrolls && (table - column).abs() < 0.6, "{table} {column}");
}

#[test]
fn looking_for_the_longest_word_of_a_column_is_bounded() {
    // A table of the largest text a document may have: opening it and going
    // through it lays out no more than any other document.
    let row = format!("| {} | {} |\n", "word ".repeat(40), "word ".repeat(40));
    let word = "| a_word_that_the_column_is_not_too_narrow_for | x |\n";
    let source = format!("| k | v |\n|---|---|\n{word}{}", row.repeat(5_000));
    assert!(source.len() > 1_900_000 && source.len() < 2 * 1024 * 1024 + 100_000);
    let mut bench = Bench::unsettled(MarkupKind::Markdown, &source, 440.0, 900.0);
    bench.wait_for_document(|bench| {
        assert!(bench.view.stats().text_laid_out <= FRAME_TEXT + 6_000);
    });
    // Words are looked at up to a bound and one row, in the frame that needs
    // the columns, and not again.
    let seen = bench.view.stats().column_text;
    assert!((50 * 1024..=72 * 1024).contains(&seen), "{seen}");
    bench.frame(Vec::new());
    assert_eq!(bench.view.stats().column_text, 0);
    let widths = |bench: &Bench| grid(bench).0;
    bench.settle();
    let first = widths(&bench);
    bench.focus_view();
    bench.key(Key::End);
    for _ in 0..6 {
        bench.frame(Vec::new());
    }
    assert!(bench.view.scroll_offset() > 100_000.0);
    assert_eq!(widths(&bench), first, "the same columns from end to end");
    // Also when they are measured anew there.
    for scale in [2.0, 1.0] {
        bench.ctx.set_pixels_per_point(scale);
        for _ in 0..4 {
            bench.frame(Vec::new());
        }
    }
    assert!(bench.view.scroll_offset() > 100_000.0);
    assert_eq!(widths(&bench), first);
}

#[test]
fn the_parts_of_a_table_split_by_a_big_row_have_the_same_columns() {
    // A row too big to be one splits the table, and only one of the parts has
    // the long words.
    let word = "a_really_long_identifier_of_a_thing";
    let words = "some rather short words ".repeat(12);
    let rows = format!("| {words} | {words} |\n").repeat(5);
    let big = format!("| {} | {words} |\n", "word ".repeat(1_250));
    for (before, after) in [(word, "x"), ("x", word)] {
        for pane in [300.0, 440.0, 900.0] {
            let source = format!(
                "| k | v |\n|---|---|\n| {before} | x |\n{rows}{big}| x | {after} |\n{rows}{big}| {after} | y |\n"
            );
            let mut bench = Bench::unsettled(MarkupKind::Markdown, &source, pane, 24_000.0);
            let mut seen = 0;
            bench.wait_for_document(|bench| seen += bench.view.stats().column_text);
            for _ in 0..30 {
                bench.frame(Vec::new());
                seen += bench.view.stats().column_text;
            }
            let (columns, _, all) = grid(&bench);
            assert_eq!(columns.len(), 3, "{before} in {pane}: {columns:?}");
            // Its words are looked at for all the parts together.
            let text = 2 * rows.len();
            assert!((text / 2..text * 3 / 2).contains(&seen), "{seen} of {text}");
            let down = |item: &&RectItem| item.fill == theme::BORDER && item.rect.width() == 1.0;
            let mut tops: Vec<f32> = bench
                .last
                .rects
                .iter()
                .filter(down)
                .filter(|item| item.rect.left() == columns[1])
                .map(|item| item.rect.top())
                .collect();
            tops.sort_by(f32::total_cmp);
            let parts = 1 + tops
                .windows(2)
                .filter(|pair| pair[1] - pair[0] > 1_000.0)
                .count();
            assert_eq!(parts, 3, "{tops:?} of {all:?}");
            for item in &bench.last.texts {
                assert_eq!(broken_word(item), None, "{before} in {pane}");
            }
        }
    }
}

#[test]
fn a_table_in_a_big_row_is_no_part_of_the_table_the_row_splits() {
    let words = "some rather short words ".repeat(12);
    let big = "word ".repeat(1_300);
    let nested = "<table><tr><td>a_word_of_the_nested_table_that_is_long</td><td>n2</td><td>n3</td></tr></table>";
    let rows = format!("<tr><td>{words}</td><td>{words}</td></tr>").repeat(5);
    let source = format!(
        "<table><tr><td>x</td><td>{words}</td></tr><tr><td>{big}{nested}</td></tr>{rows}<tr><td>a_really_long_identifier</td><td>y</td></tr></table>"
    );
    let bench = Bench::new(MarkupKind::Html, &source, 300.0, 24_000.0);
    assert!(bench.last.has_text("n3"));
    let lefts = |needle: &str| bench.text(needle).rect.left();
    // The word of the last part makes the column as wide in the first one, and
    // that of the nested table does not.
    assert_eq!(lefts("x"), lefts("a_really"));
    assert_eq!(broken_word(bench.text("a_really")), None);
    let (columns, _, _) = grid(&bench);
    let first = bench.text("a_really").rect;
    let edge = columns.iter().copied().filter(|x| *x > first.right());
    let edge = edge.fold(f32::MAX, f32::min);
    assert!(edge - first.right() < 20.0, "{first:?} to {edge}");
}

#[test]
fn words_joined_by_a_space_that_does_not_break_are_one() {
    let joined = "some words that belong together".replace(' ', "\u{a0}");
    let words = "some rather short words that go on ".repeat(6);
    let source = format!("| k | v |\n|---|---|\n| {words} | {words} |\n| x | {joined} |\n");
    for pane in [300.0, 420.0, 900.0] {
        let bench = Bench::new(MarkupKind::Markdown, &source, pane, 4_000.0);
        let item = bench.text("belong");
        assert!(item.text.contains('\u{a0}'), "{:?}", item.text);
        assert!(item.rect.height() < 25.0, "in {pane}: {:?}", item.rect);
    }
}

#[test]
fn the_last_row_of_a_table_that_scrolls_has_a_lane_for_the_bar() {
    let table = |rows: usize| wide_table(rows) + "\nafter it\n";
    let gap = |bench: &Bench| {
        let (_, rows, all) = grid(bench);
        // The rows end where their last border is, the lane is below it.
        assert!((rows.last().unwrap() + 1.0 - all.bottom()).abs() < 0.1);
        bench.text("after it").rect.top() - all.bottom()
    };
    // The same table, in a pane it fits in and in one it does not.
    let wide = Bench::new(MarkupKind::Markdown, &table(3), 1_000.0, 900.0);
    assert_eq!(wide.view.stats().hscroll_regions, 0);
    let mut narrow = Bench::new(MarkupKind::Markdown, &table(3), 400.0, 900.0);
    assert_eq!(narrow.view.stats().hscroll_regions, 1);
    const LANE: f32 = 10.0;
    assert!((gap(&narrow) - gap(&wide) - LANE).abs() < 0.2);
    // The last row is as tall as the ones before it, and its cells are
    // centered in it without the lane.
    let (_, rows, all) = grid(&narrow);
    let heights: Vec<f32> = rows.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!((heights[3] - heights[2]).abs() < 0.2, "{heights:?}");
    let link = link_rect(&narrow, "u2").center().y;
    assert!(
        (link - (rows[3] + 1.0 + rows[4]) / 2.0).abs() < 1.5,
        "{link}"
    );
    // The bar is in the lane and nowhere else.
    let at = Pos2::new(200.0, all.bottom() + LANE / 2.0);
    for _ in 0..30 {
        narrow.frame(vec![egui::Event::PointerMoved(at)]);
    }
    let bars: Vec<Rect> = narrow
        .last
        .rects
        .iter()
        .filter(|item| item.fill != Color32::TRANSPARENT && item.rect.width() > 40.0)
        .map(|item| item.rect)
        .filter(|rect| rect.center().y > all.bottom() && rect.height() < 100.0)
        .collect();
    assert!(!bars.is_empty());
    for bar in bars {
        assert!(bar.top() >= all.bottom() - 0.1, "{bar:?} below {all:?}");
        assert!(bar.bottom() <= all.bottom() + LANE + 0.1, "{bar:?}");
    }
}

#[test]
fn text_that_is_laid_out_again_for_its_chips_counts_as_work_of_the_frame() {
    // Cells whose chip has no place in their line, so that they take two or
    // three layouts each.
    let mut source = format!("|{}\n|{}\n", " h |".repeat(100), "---|".repeat(100));
    for row in 0..60 {
        let cells = (0..100).map(|column| format!(" some w{row}_{column} `x` |"));
        source += &format!("|{}\n", cells.collect::<String>());
    }
    let mut bench = Bench::unsettled(MarkupKind::Markdown, &source, 900.0, 900.0);
    let mut most = 0;
    bench.wait_for_document(|bench| most = most.max(bench.view.stats().text_laid_out));
    for _ in 0..20 {
        bench.frame(Vec::new());
        most = most.max(bench.view.stats().text_laid_out);
    }
    // It is used up, and then no row is laid out but the one that did.
    assert!(most > FRAME_TEXT - 4_000, "{most}");
    assert!(most < FRAME_TEXT + 8_000, "{most}");
}

/// The borders of a table: where its vertical ones are, left to right, where
/// its horizontal ones are, top to bottom, and all they cover.
fn grid(bench: &Bench) -> (Vec<f32>, Vec<f32>, Rect) {
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    let mut all = Rect::NOTHING;
    for item in &bench.last.rects {
        let size = item.rect.size();
        if item.fill != theme::BORDER || size.x.min(size.y) != 1.0 {
            continue;
        }
        all |= item.rect;
        if size.x == 1.0 {
            columns.push(item.rect.left());
        } else {
            rows.push(item.rect.top());
        }
    }
    for edges in [&mut columns, &mut rows] {
        edges.sort_by(f32::total_cmp);
        edges.dedup_by(|a, b| (*a - *b).abs() < 0.1);
    }
    (columns, rows, all)
}

/// The fill of the widest rectangle behind `rect`, when there is one.
fn fill_behind(bench: &Bench, rect: Rect) -> Option<Color32> {
    bench
        .last
        .rects
        .iter()
        .filter(|item| item.rect.contains_rect(rect) && item.rect.height() < 100.0)
        .filter(|item| item.fill != Color32::TRANSPARENT)
        .max_by(|a, b| a.rect.width().total_cmp(&b.rect.width()))
        .map(|item| item.fill)
}

/// Space inside a table cell and width of the border around it.
const CELL_PAD: egui::Vec2 = egui::vec2(13.0, 6.0);
const CELL_BORDER: f32 = 1.0;

#[test]
fn a_table_is_a_full_grid_of_padded_cells() {
    let bench = Bench::markdown(
        "| one | two | three |\n|:--|:--|:--|\n| a | b | c |\n| d | e | f |\n| g | h | i |\n",
    );
    let (columns, rows, all) = grid(&bench);
    assert_eq!(columns.len(), 4, "{columns:?}");
    assert_eq!(rows.len(), 5, "{rows:?}");
    // Every border goes from one end of the table to the other, the outer
    // ones included.
    assert_eq!(all.left(), bench.content_rect().left());
    assert_eq!((columns[0], rows[0]), (all.left(), all.top()));
    assert_eq!(columns[3] + CELL_BORDER, all.right());
    assert!((rows[4] + CELL_BORDER - all.bottom()).abs() < 0.1);
    let covered = |at: f32, vertical: bool| -> f32 {
        let mut spans: Vec<(f32, f32)> = bench
            .last
            .rects
            .iter()
            .filter(|item| item.fill == theme::BORDER)
            .map(|item| item.rect)
            .filter(|rect| {
                if vertical {
                    rect.width() == 1.0 && (rect.left() - at).abs() < 0.1
                } else {
                    rect.height() == 1.0 && (rect.top() - at).abs() < 0.1
                }
            })
            .map(|rect| match vertical {
                true => (rect.top(), rect.bottom()),
                false => (rect.left(), rect.right()),
            })
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(
            spans.windows(2).all(|pair| pair[1].0 <= pair[0].1 + 0.1),
            "no gap: {spans:?}"
        );
        spans.last().unwrap().1 - spans[0].0
    };
    for at in &columns {
        assert!((covered(*at, true) - all.height()).abs() < 0.1, "{at}");
    }
    for at in &rows {
        assert!((covered(*at, false) - all.width()).abs() < 0.1, "{at}");
    }
    // The text of a cell is inside its borders by the padding of a cell.
    for (needle, column, row) in [("one", 0, 0), ("two", 1, 0), ("c", 2, 1), ("g", 0, 3)] {
        let rect = bench.exact(needle).rect;
        let left = columns[column] + CELL_BORDER + CELL_PAD.x;
        assert!((rect.left() - left).abs() < 0.6, "{needle}: {rect:?}");
        let top = rows[row] + CELL_BORDER + CELL_PAD.y;
        assert!((rect.top() - top).abs() < 0.6, "{needle}: {rect:?}");
        let bottom = rows[row + 1] - CELL_PAD.y;
        assert!((rect.bottom() - bottom).abs() < 0.6, "{needle}: {rect:?}");
    }
    // The widest cell of a column leaves the same on its other side.
    let three = bench.exact("three").rect;
    let right = columns[3] - CELL_PAD.x;
    assert!((0.0..=2.5).contains(&(right - three.right())), "{three:?}");
}

#[test]
fn a_header_is_centered_unless_aligned_and_every_second_body_row_is_tinted() {
    let source = "| a wide heading | a wide heading | a wide heading | a wide heading |\n|---|:---|:---:|---:|\n| d1 | l1 | c1 | r1 |\n| d2 | l2 | c2 | r2 |\n| d3 | l3 | c3 | r3 |\n\n| h | a much wider cell | x |\n|---|---|---|\n| a much wider cell | y | z |\n";
    let bench = Bench::markdown(source);
    // The body of a column without alignment stays on the left.
    let heads: Vec<Rect> = bench
        .last
        .texts
        .iter()
        .filter(|item| item.text == "a wide heading")
        .map(|item| item.rect)
        .collect();
    assert!((bench.exact("d1").rect.left() - heads[0].left()).abs() < 2.0);
    assert!((bench.exact("l1").rect.left() - heads[1].left()).abs() < 1.5);
    assert!((bench.exact("c1").rect.center().x - heads[2].center().x).abs() < 1.5);
    assert!((bench.exact("r1").rect.right() - heads[3].right()).abs() < 1.5);
    let head = bench.exact("h").rect;
    let cell = bench
        .last
        .texts
        .iter()
        .filter(|item| item.text == "a much wider cell")
        .map(|item| item.rect)
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap();
    assert!(
        (head.center().x - cell.center().x).abs() < 1.5,
        "{head:?} over {cell:?}"
    );
    // Explicit alignment wins in the header too.
    let aligned = Bench::markdown(
        "| l | c | r |\n|:---|:---:|---:|\n| a much wider cell | and another one | and one more |\n",
    );
    let head = |needle: &str| aligned.exact(needle).rect;
    let cell = |needle: &str| aligned.exact(needle).rect;
    assert!((head("l").left() - cell("a much wider cell").left()).abs() < 1.5);
    assert!((head("c").center().x - cell("and another one").center().x).abs() < 1.5);
    assert!((head("r").right() - cell("and one more").right()).abs() < 1.5);
    // The second body row is the tinted one, not the header.
    for (needle, tint) in [("d1", false), ("d2", true), ("d3", false)] {
        let fill = fill_behind(
            &bench,
            bench.exact(needle).rect.shrink2(egui::vec2(0.0, 2.0)),
        );
        assert_eq!(fill, tint.then_some(theme::BG_ELEVATED), "{needle}");
    }
    assert_eq!(
        fill_behind(&bench, heads[0].shrink2(egui::vec2(0.0, 2.0))),
        None
    );
}

#[test]
fn cells_are_centered_vertically_in_their_row() {
    let words = "word ".repeat(60);
    let bench = Bench::markdown(&format!(
        "| k | v |\n|---|---|\n| short | {words} |\n| `code` | {words} |\n"
    ));
    let (_, rows, _) = grid(&bench);
    for (needle, row) in [("short", 1), ("code", 2)] {
        let rect = bench.exact(needle).rect;
        let middle = (rows[row] + CELL_BORDER + rows[row + 1]) / 2.0;
        assert!((rect.center().y - middle).abs() < 1.0, "{rect:?} {middle}");
        assert!(rows[row + 1] - rows[row] > 3.0 * rect.height(), "{rows:?}");
        // The tallest cell fills the row but for its padding.
        let tall = bench
            .last
            .texts
            .iter()
            .filter(|item| item.text.starts_with("word"))
            .map(|item| item.rect)
            .nth(row - 1)
            .unwrap();
        assert!((tall.top() - rows[row] - CELL_BORDER - CELL_PAD.y).abs() < 0.6);
    }
}

#[test]
fn a_table_is_as_wide_as_its_content_up_to_the_column() {
    let width = |source: &str, pane: f32| {
        let bench = Bench::new(MarkupKind::Markdown, source, pane, 900.0);
        assert_eq!(bench.view.stats().hscroll_regions, 0, "{source}");
        let (_, _, all) = grid(&bench);
        (all.width(), bench.content_rect().width(), bench)
    };
    // It fits: as wide as its text.
    let (table, column, _) = width("| a | b |\n|---|---|\n| c | d |\n", 900.0);
    assert!(table < column / 4.0, "{table}");
    // One line as long as it fits, however wide a single column gets.
    let long = "a description that is a good deal wider than any column used to get at all";
    let source = format!("| k | v |\n|---|---|\n| x | {long} |\n");
    let (table, column, bench) = width(&source, 900.0);
    assert!(table < column, "{table} of {column}");
    let rect = bench.text(long).rect;
    assert!(rect.width() > 430.0 && rect.height() < 25.0, "{rect:?}");
    // Content that has to wrap has the whole column, whatever its width.
    let words = "some words of a cell ".repeat(12);
    let longer = format!("{long}, whatever it says");
    for (cell, other) in [
        ("x", words.as_str()),
        (words.as_str(), words.as_str()),
        (
            "Linux x64 with glibc 2.35 or later (Ubuntu 22.04, Ubuntu 24.04, current Fedora)",
            longer.as_str(),
        ),
    ] {
        for pane in [900.0, 905.5, 940.0, 1400.0] {
            let source = format!("| k | v |\n|---|---|\n| {cell} | {other} |\n");
            let (table, column, bench) = width(&source, pane);
            assert!(
                (table - column).abs() < 0.6,
                "{table} of {column} in {pane}"
            );
            let (columns, _, _) = grid(&bench);
            // The wider content gets the wider column.
            let first = columns[1] - columns[0];
            let second = columns[2] - columns[1];
            assert!(first <= second + 1.5, "{first} {second}");
            assert!(first >= 40.0, "{first}");
        }
    }
    // A short column beside a long one is not broken inside its words.
    let source = format!("| identifier | v |\n|---|---|\n| x | {words} |\n");
    let (_, _, bench) = width(&source, 900.0);
    assert!(bench.exact("identifier").rect.height() < 25.0);
}

#[test]
fn only_the_borders_on_screen_are_painted() {
    let columns = 100;
    let mut source = format!("|{}\n|{}\n", " h |".repeat(columns), "---|".repeat(columns));
    for _ in 0..3 {
        source += &format!("|{}\n", " x |".repeat(columns));
    }
    let bench = Bench::markdown(&source);
    assert_eq!(bench.view.stats().hscroll_regions, 1);
    let borders = |item: &&RectItem| item.fill == theme::BORDER;
    let count = bench.last.rects.iter().filter(borders).count();
    assert!((20..100).contains(&count), "{count} borders");
}

// ── Scenario: README HTML subset ────────────────────────────────────────────

#[test]
fn align_attributes_align_paragraphs_headings_and_divs() {
    let bench = Bench::markdown(
        "<p align=\"center\">Centered text</p>\n\n<div align=\"right\">\n\nRight text\n\n</div>\n\n<h2 align=\"center\">Centered heading</h2>\n\nLeft text\n",
    );
    let content = bench.content_rect();
    let center = bench.text("Centered text").rect;
    assert!((center.center().x - content.center().x).abs() < 2.0);
    let right = bench.text("Right text").rect;
    assert!(
        (right.right() - content.right()).abs() < 2.0,
        "{right:?} in {content:?}"
    );
    let heading = bench.text("Centered heading").rect;
    assert!((heading.center().x - content.center().x).abs() < 2.0);
    let left = bench.text("Left text").rect;
    assert!((left.left() - content.left()).abs() < 2.0);
    // Level 2 keeps its rule when aligned.
    assert!(!bench.last.rules(100.0).is_empty());
}

#[test]
fn images_are_sized_slots_with_alternative_text_and_no_fetching() {
    let bench = Bench::markdown(
        "<p align=\"center\"><img src=\"logo.png\" alt=\"Logo alt\" width=\"128\" height=\"128\"></p>\n\n<img src=\"half.png\" alt=\"Half\" width=\"50%\" height=\"40\">\n\n![Remote alt](https://example.com/a.png)\n",
    );
    let content = bench.content_rect();
    let slot = bench
        .last
        .rects
        .iter()
        .find(|item| {
            (item.rect.width() - 128.0).abs() < 0.5 && (item.rect.height() - 128.0).abs() < 0.5
        })
        .expect("a 128 by 128 slot");
    assert!(
        (slot.rect.center().x - content.center().x).abs() < 2.0,
        "centered"
    );
    assert!(bench.last.has_text("Logo alt"), "alternative text is shown");
    let half = bench
        .last
        .rects
        .iter()
        .find(|item| (item.rect.height() - 40.0).abs() < 0.5)
        .expect("the half width slot");
    assert!(
        (half.rect.width() - content.width() * 0.5).abs() < 1.5,
        "{} of {}",
        half.rect.width(),
        content.width()
    );
    assert!(bench.last.has_text("Remote alt"));
}

#[test]
fn kbd_sub_and_sup_look_like_on_github() {
    let bench = Bench::markdown("Press <kbd>Ctrl</kbd> for H<sub>2</sub>O and x<sup>2</sup>.\n");
    let line = bench.text("Press");
    let kbd = section(line, "Ctrl");
    let body = section(line, "Press");
    assert!(kbd.family.contains("Monospace"), "a key cap is monospace");
    let sub = section(line, "2");
    assert!(sub.size < body.size);
    assert!(sub.size >= 10.0);
    // `sub` is lowered and `sup` raised against the baseline of the text.
    let twos: Vec<f32> = line
        .glyphs
        .iter()
        .filter(|(c, _)| *c == '2')
        .map(|(_, at)| at.y)
        .collect();
    let baseline = line.glyphs[0].1.y;
    assert!(twos[0] > baseline + 1.5, "lowered: {twos:?} vs {baseline}");
    assert!(twos[1] < baseline - 3.0, "raised: {twos:?} vs {baseline}");
    // The key cap sits on that baseline in an outlined box that is wider and
    // taller than its text.
    let key = line
        .glyphs
        .iter()
        .find(|(c, _)| *c == 'C')
        .expect("the key")
        .1;
    assert!((key.y - baseline).abs() <= 1.0, "{key:?} vs {baseline}");
    let cap = bench
        .last
        .rects
        .iter()
        .find(|item| item.stroked && item.rect.contains(key))
        .expect("the key cap");
    assert!(cap.rect.left() < key.x - 2.0 && cap.rect.height() > 13.0);
}

#[test]
fn inline_code_is_a_padded_chip_on_the_baseline_of_its_line() {
    let bench = Bench::markdown("Run `cargo test` now.\n\n- `only code`\n\n# Head `code`\n");
    for (needle, code) in [("Run", 'c'), ("Head", 'c')] {
        let line = bench.text(needle);
        let at = line
            .glyphs
            .iter()
            .filter(|(c, _)| *c == code)
            .map(|(_, at)| *at)
            .next()
            .expect("the code");
        let baseline = line.glyphs[0].1.y;
        assert!((at.y - baseline).abs() <= 1.0, "{at:?} vs {baseline}");
        let chip = bench
            .last
            .rects
            .iter()
            .find(|item| item.fill == theme::BG_SELECTED && item.rect.contains(at))
            .expect("a chip");
        assert!(chip.rect.left() < at.x - 2.0, "padded: {chip:?}");
        assert!(chip.rect.height() < line.rect.height(), "{chip:?}");
    }
    // A line of only code is as tall as one of text.
    let only = bench.text("only code").rect.height();
    let text = bench.text("Run").rect.height();
    assert!((only - text).abs() < 0.6, "{only} vs {text}");
}

/// The space inside a chip, and how exactly it is kept: positions are rounded
/// to pixels.
const CHIP_SPACE: f32 = 4.5;
const CHIP_SLACK: f32 = 0.6;

/// Checks every chip on text of `item`, between `left` and `right`, and returns
/// how many there are. A glyph of inline code is a little over 7 wide.
fn check_chips(bench: &Bench, item: &TextItem, left: f32, right: f32, case: &str) -> usize {
    let mut chips = 0;
    for chip in bench
        .last
        .rects
        .iter()
        .filter(|chip| chip.fill == theme::BG_SELECTED)
    {
        let inside: Vec<Pos2> = item
            .glyphs
            .iter()
            .filter(|(c, at)| !c.is_whitespace() && chip.rect.contains(*at))
            .map(|(_, at)| *at)
            .collect();
        let Some(first) = inside.iter().map(|at| at.x).reduce(f32::min) else {
            continue;
        };
        let last = inside.iter().map(|at| at.x).reduce(f32::max).unwrap();
        chips += 1;
        let rect = chip.rect;
        assert!(
            (first - rect.left() - CHIP_SPACE).abs() < CHIP_SLACK + 1.0
                && first - rect.left() > CHIP_SPACE - CHIP_SLACK,
            "{case}: text at {first} in {rect:?}"
        );
        assert!(
            rect.right() - last > 5.0 + CHIP_SPACE,
            "{case}: text ends after {last} in {rect:?}"
        );
        assert!(
            rect.right() - last < 8.0 + CHIP_SPACE + 1.0,
            "{case}: no space where a line is broken, after {last} in {rect:?}"
        );
        assert!(rect.left() >= left - 0.01, "{case}: {rect:?} from {left}");
        assert!(rect.right() <= right + 0.01, "{case}: {rect:?} to {right}");
    }
    chips
}

#[test]
fn a_chip_at_either_end_of_a_line_stays_in_the_column_with_its_space() {
    // Words without spaces, so that a chip starts and ends lines at many
    // widths, and one long enough to be broken itself.
    let words: String = (0..14)
        .map(|at| format!("`code_{}` and ", "x".repeat(at % 5 + 1)))
        .collect();
    let long = "`a rather long piece of inline code with spaces that has to wrap somewhere`";
    let content = format!("`first` {words}{long} `{}` end `tail`", "y".repeat(90));
    let cases = [
        ("paragraph", format!("{content}\n"), 0.0),
        ("item", format!("- {content}\n"), 22.0),
        ("quote", format!("> {content}\n"), 16.0),
        ("bold", format!("**{content}**\n"), 0.0),
    ];
    for (name, source, indent) in &cases {
        let (mut starts, mut ends) = (0, 0);
        for pane in (180..700).step_by(13) {
            let bench = Bench::new(MarkupKind::Markdown, source, pane as f32, 3_000.0);
            let column = bench.content_rect();
            let (left, right) = (column.left() + indent, column.right());
            let case = format!("{name} in {pane}");
            let item = bench.text("first");
            assert!(check_chips(&bench, item, left, right, &case) > 14, "{case}");
            for chip in bench.last.rects.iter() {
                if chip.fill == theme::BG_SELECTED {
                    starts += usize::from((chip.rect.left() - left).abs() < CHIP_SLACK);
                    ends += usize::from(right - chip.rect.right() < 8.0);
                }
            }
        }
        assert!(starts > 40 && ends > 5, "{name}: {starts} and {ends}");
    }
}

#[test]
fn a_chip_in_a_table_cell_stays_in_the_cell_whatever_its_alignment() {
    for (marker, align) in [(":--", "left"), (":-:", "center"), ("--:", "right")] {
        let cell = "`made-<version>-macos-arm64.pkg` / `made-<version>-macos-arm64.zip` (installer), or the `.zip` portable app and `one_more_of_them_here` `last`";
        let source =
            format!("| k | v |\n|{marker}|{marker}|\n| `{align}` | {cell} |\n| b | {cell} |\n");
        for pane in (600..960).step_by(17) {
            let bench = Bench::new(MarkupKind::Markdown, &source, pane as f32, 1_000.0);
            let (columns, _, _) = grid(&bench);
            let case = format!("{align} in {pane}");
            let item = bench.text("installer");
            let left = columns[1] + CELL_BORDER + CELL_PAD.x;
            let right = columns[2] - CELL_PAD.x;
            assert!(check_chips(&bench, item, left, right, &case) >= 5, "{case}");
            let item = bench.exact(align);
            let left = columns[0] + CELL_BORDER + CELL_PAD.x;
            let right = columns[1] - CELL_PAD.x;
            assert_eq!(check_chips(&bench, item, left, right, &case), 1, "{case}");
        }
        // Where nothing has to wrap, the space of the chips is part of the
        // width of the column: none of them is moved to another line.
        let source = format!("| k |\n|{marker}|\n| `only` |\n| `a` b `c` |\n");
        let bench = Bench::markdown(&source);
        assert!(bench.exact("only").rect.height() < 25.0);
        assert!(bench.exact("a b c").rect.height() < 25.0);
        let (columns, _, _) = grid(&bench);
        let left = columns[0] + CELL_BORDER + CELL_PAD.x;
        let right = columns[1] - CELL_PAD.x;
        assert_eq!(
            check_chips(&bench, bench.exact("a b c"), left, right, align),
            2
        );
    }
}

#[test]
fn links_selection_and_copy_follow_the_text_of_a_chip_that_starts_a_line() {
    let source = "Some text before it that is long [`linked_code`](target) after and `more_code_here` to end.\n";
    let mut started = 0;
    for pane in (200..520).step_by(9) {
        let mut bench = Bench::new(MarkupKind::Markdown, source, pane as f32, 600.0);
        let item = bench.text("linked_code").clone();
        let at = item.text.find("linked").unwrap();
        let glyphs: Vec<Pos2> = item.glyphs.iter().map(|(_, at)| *at).collect();
        assert_eq!(glyphs.len(), item.text.chars().count());
        let (first, last) = (glyphs[at], glyphs[at + "linked_code".len() - 1]);
        started += usize::from(first.y > glyphs[at - 2].y + 1.0);
        // The area of the link is that of its glyphs.
        let hit = link_rect(&bench, "target");
        if first.y == last.y {
            assert!((hit.left() - first.x).abs() < 0.6, "{hit:?} at {first:?}");
            assert!(hit.right() > last.x + 5.0 && hit.right() < last.x + 12.0);
        }
        bench.click_at(Pos2::new(first.x + 1.0, first.y - 3.0));
        assert!(bench.link.is_some(), "{pane}: the first glyph opens it");
        // Selecting from glyph to glyph copies what is between them.
        let to = glyphs[item.text.find("more_code").unwrap() + 4];
        bench.drag(
            Pos2::new(first.x + 0.5, first.y - 3.0),
            Pos2::new(to.x + 0.5, to.y - 3.0),
        );
        assert_eq!(bench.copy().as_deref(), Some("linked_code after and more"));
    }
    assert!(started > 3, "it started a line {started} times");
}

#[test]
fn details_start_collapsed_unless_open_and_toggle_by_pointer_enter_and_space() {
    let source = "<details>\n<summary>More</summary>\n\nhidden text\n\n</details>\n\n<details open>\n<summary>Open</summary>\n\nshown text\n\n</details>\n";
    let mut bench = Bench::markdown(source);
    assert!(!bench.last.has_text("hidden text"), "starts collapsed");
    assert!(bench.last.has_text("shown text"), "open starts expanded");
    let summary = |bench: &Bench, label: &str| {
        bench
            .view
            .hits()
            .iter()
            .filter(|hit| hit.kind == HitKind::Summary)
            .find(|hit| &*hit.raw == label)
            .unwrap_or_else(|| panic!("summary {label}"))
            .rect
    };
    // Pointer.
    let more = summary(&bench, "More");
    bench.click_at(more.center());
    assert!(bench.last.has_text("hidden text"), "pointer expands");
    let more = summary(&bench, "More");
    bench.click_at(more.center());
    assert!(!bench.last.has_text("hidden text"), "pointer collapses");
    // Keyboard: Tab to the first summary, Enter, then Space.
    let mut bench = Bench::markdown(source);
    bench.focus_view();
    bench.key(Key::Tab);
    bench.key(Key::Enter);
    assert!(bench.last.has_text("hidden text"), "Enter expands");
    bench.key(Key::Space);
    assert!(!bench.last.has_text("hidden text"), "Space collapses");
}

// ── Scenario: HTML file and malformed HTML ──────────────────────────────────

#[test]
fn an_html_file_renders_its_safe_subset_only() {
    let bench = Bench::html(&fixture("page.html"));
    let painted = bench.last.all_text();
    assert!(painted.contains("Heading One"));
    assert!(painted.contains("a link"));
    for hidden in ["Page Title", "document.write", "color: red", "evil"] {
        assert!(
            !painted.contains(hidden),
            "{hidden} must not show: {painted}"
        );
    }
    assert!(
        bench
            .view
            .hits()
            .iter()
            .any(|hit| &*hit.raw == "docs/guide.md#install"),
        "links keep their targets"
    );
}

#[test]
fn malformed_html_degrades_and_deep_nesting_flattens_without_stalling() {
    // The fixture ends in an unterminated comment, so the nesting comes first.
    let mut source = "<div>".repeat(200);
    source.push_str("deepest text");
    source.push_str(&fixture("malformed.html"));
    let bench = Bench::html(&source);
    assert!(!bench.last.texts.is_empty(), "the view is not blank");
    assert!(
        bench.last.has_text("deepest text"),
        "flattened text is shown"
    );
}

// ── Scenario: links ─────────────────────────────────────────────────────────

fn link_rect(bench: &Bench, raw: &str) -> Rect {
    bench
        .view
        .hits()
        .iter()
        .find(|hit| &*hit.raw == raw)
        .unwrap_or_else(|| panic!("no link to {raw}"))
        .rect
}

#[test]
fn links_are_underlined_in_the_link_color_and_show_their_sanitized_target() {
    let bench = Bench::markdown("See [the docs](https://example.com/docs) now.\n");
    let line = bench.text("See");
    let link = section(line, "the docs");
    assert_eq!(link.color, theme::ACCENT);
    let rect = bench.view.hits()[0].rect;
    assert!(
        bench
            .last
            .lines
            .iter()
            .any(|[from, to]| (from.x - rect.left()).abs() < 1.0
                && (to.x - rect.right()).abs() < 1.0
                && from.y > rect.center().y
                && from.y < rect.bottom()),
        "links never rely on color alone: {:?}",
        bench.last.lines
    );
    assert_ne!(section(line, "See").color, link.color);
    let hit = &bench.view.hits()[0];
    assert_eq!(&*hit.raw, "https://example.com/docs");
    assert_eq!(&*hit.tooltip, "https://example.com/docs");

    let hostile = Bench::markdown("[x](https://e.example/\u{202e}evil)\n");
    assert!(!hostile.view.hits()[0].tooltip.contains('\u{202e}'));
}

#[test]
fn a_web_link_activates_by_pointer_and_by_tab_then_enter_without_navigating() {
    let mut bench = Bench::markdown("Go [there](https://example.com/docs) now.\n");
    let rect = link_rect(&bench, "https://example.com/docs");
    bench.click_at(rect.center());
    assert_eq!(
        bench.link,
        Some(LinkActivation::Web("https://example.com/docs".to_owned()))
    );
    let mut bench = Bench::markdown("Go [there](https://example.com/docs) now.\n");
    bench.focus_view();
    bench.key(Key::Tab);
    assert_eq!(bench.link, None, "Tab only focuses");
    bench.key(Key::Enter);
    assert_eq!(
        bench.link,
        Some(LinkActivation::Web("https://example.com/docs".to_owned()))
    );
}

#[test]
fn relative_links_report_a_file_target_and_other_schemes_a_notice() {
    let mut bench = Bench::markdown(
        "[a](../README.md) [b](api.md#errors) [c](images/) [d](file:///etc/passwd) [e](mailto:a@example.com) [f](javascript:alert(1)) [g](/abs.md)\n",
    );
    let click = |bench: &mut Bench, raw: &str| {
        bench.link = None;
        let rect = link_rect(bench, raw);
        bench.click_at(rect.center());
        bench.link.clone()
    };
    match click(&mut bench, "../README.md") {
        Some(LinkActivation::File(target)) => {
            assert_eq!(target.base, PathBase::Document);
            assert_eq!(target.up, 1);
            assert_eq!(target.path, "README.md");
        }
        other => panic!("{other:?}"),
    }
    match click(&mut bench, "api.md#errors") {
        Some(LinkActivation::File(target)) => {
            assert_eq!(target.path, "api.md");
            assert_eq!(target.fragment.as_deref(), Some("errors"));
        }
        other => panic!("{other:?}"),
    }
    match click(&mut bench, "images/") {
        Some(LinkActivation::File(target)) => assert!(target.directory_hint),
        other => panic!("{other:?}"),
    }
    match click(&mut bench, "/abs.md") {
        Some(LinkActivation::File(target)) => assert_eq!(target.base, PathBase::Root),
        other => panic!("{other:?}"),
    }
    for raw in [
        "file:///etc/passwd",
        "mailto:a@example.com",
        "javascript:alert(1)",
    ] {
        match click(&mut bench, raw) {
            Some(LinkActivation::Notice(message)) => {
                assert!(!message.is_empty(), "{raw} explains itself");
                assert!(
                    !message.contains("alert(1)"),
                    "the notice is sanitized text"
                );
            }
            other => panic!("{raw}: {other:?}"),
        }
    }
}

#[test]
fn a_fragment_link_scrolls_to_the_slugged_heading_and_does_nothing_when_none_matches() {
    let mut source = String::from("[go](#install-steps) [nowhere](#missing)\n\n");
    for index in 0..60 {
        source.push_str(&format!("Filler paragraph number {index}.\n\n"));
    }
    source.push_str("## Install Steps\n\nThe steps.\n\n<a id=\"manual\"></a>\n\nEnd.\n\n");
    for index in 0..60 {
        source.push_str(&format!("More filler {index}.\n\n"));
    }
    let mut bench = Bench::markdown(&source);
    assert!(!bench.last.has_text("The steps."), "below the fold");
    assert_eq!(bench.view.scroll_offset(), 0.0);
    // No match: nothing moves and nothing is reported.
    let nowhere = link_rect(&bench, "#missing");
    bench.click_at(nowhere.center());
    assert_eq!(bench.view.scroll_offset(), 0.0);
    assert_eq!(bench.link, None);
    // A match scrolls the heading into view.
    let go = link_rect(&bench, "#install-steps");
    bench.click_at(go.center());
    for _ in 0..4 {
        bench.frame(Vec::new());
    }
    assert!(bench.view.scroll_offset() > 100.0);
    let heading = bench.text("Install Steps").rect;
    assert!(
        heading.top() >= -1.0 && heading.top() < 200.0,
        "the heading is at the top: {heading:?}"
    );
    assert_eq!(
        bench.link, None,
        "a fragment link reports nothing to the pane"
    );
    // The same scroll is available to the pane for a `file.md#fragment` open.
    assert!(bench.view.scroll_to_anchor("manual"));
    assert!(!bench.view.scroll_to_anchor("nope"));
}

// ── Scenario: keyboard use, scrolling and sizes ─────────────────────────────

#[test]
fn tab_reaches_every_link_and_summary_with_a_focus_ring_and_escape_leaves() {
    let mut bench = Bench::markdown(
        "[one](https://one.example/) and [two](https://two.example/)\n\n<details>\n<summary>Sum</summary>\n\ninner\n\n</details>\n",
    );
    bench.focus_view();
    let ring_count = |bench: &Bench| {
        bench
            .last
            .rects
            .iter()
            .filter(|item| item.stroked && item.fill == Color32::TRANSPARENT)
            .filter(|item| item.rect.size().x > 8.0 && item.rect.size().x < 2000.0)
            .filter(|item| {
                bench
                    .view
                    .focused_rects()
                    .iter()
                    .any(|focused| focused.expand(4.0).contains_rect(item.rect))
            })
            .count()
    };
    let mut seen = Vec::new();
    for _ in 0..3 {
        bench.key(Key::Tab);
        let focused = bench.view.focused_rects();
        assert!(!focused.is_empty(), "something is focused");
        assert!(ring_count(&bench) >= 1, "a focus ring is painted");
        seen.push(focused[0]);
    }
    assert!(seen[0].left() < seen[1].left(), "one, then two");
    assert!(seen[2].top() > seen[1].bottom(), "then the summary");
    bench.key(Key::Escape);
    assert!(bench.escapes >= 1, "Escape is reported to the file view");
}

#[test]
fn scrolling_keys_move_the_view() {
    let mut source = String::new();
    for index in 0..120 {
        source.push_str(&format!("Paragraph {index}.\n\n"));
    }
    let mut bench = Bench::markdown(&source);
    bench.focus_view();
    assert_eq!(bench.view.scroll_offset(), 0.0);
    bench.key(Key::PageDown);
    let page = bench.view.scroll_offset();
    assert!(page > 300.0, "Page Down scrolls a page: {page}");
    bench.key(Key::ArrowDown);
    assert!(bench.view.scroll_offset() > page, "Down scrolls a line");
    bench.key(Key::End);
    let end = bench.view.scroll_offset();
    assert!(end > page);
    assert!(
        bench.last.has_text("Paragraph 119"),
        "End shows the last block"
    );
    bench.key(Key::Home);
    assert_eq!(bench.view.scroll_offset(), 0.0);
}

#[test]
fn no_text_in_a_rendered_document_is_below_ten_pixels() {
    let bench = Bench::new(
        MarkupKind::Markdown,
        &format!(
            "{}\n\nH<sub>2</sub>O x<sup>2</sup> <kbd>k</kbd> note[^1]\n\n[^1]: note\n",
            fixture("README.md")
        ),
        1280.0,
        800.0,
    );
    assert!(!bench.last.texts.is_empty());
    for item in &bench.last.texts {
        for section in &item.sections {
            assert!(
                section.size >= 10.0,
                "{:?} is {} px",
                section.text,
                section.size
            );
        }
    }
}

// ── Scenario: repository README renders like GitHub ─────────────────────────

#[test]
fn the_repository_readme_has_github_block_structure_at_1280_by_800() {
    let mut bench = Bench::new(MarkupKind::Markdown, &fixture("README.md"), 1280.0, 800.0);
    let content = bench.content_rect();
    // The icon: a 128 by 128 slot centered over the content column.
    let icon = bench
        .last
        .rects
        .iter()
        .find(|item| {
            (item.rect.width() - 128.0).abs() < 0.5 && (item.rect.height() - 128.0).abs() < 0.5
        })
        .expect("the 128 by 128 icon slot");
    assert!((icon.rect.center().x - content.center().x).abs() < 2.0);
    // `MADE`: a centered level 1 heading with its rule.
    let made = bench.text("MADE").rect;
    assert!(made.top() > icon.rect.bottom(), "below the icon");
    assert!((made.center().x - content.center().x).abs() < 2.0);
    let made_size = section(bench.text("MADE"), "MADE").size;
    assert!((made_size / BODY - 2.0).abs() < 0.02);
    assert!(bench
        .last
        .rules(200.0)
        .iter()
        .any(|rule| rule.top() >= made.bottom() - 1.0 && rule.top() < made.bottom() + 20.0));
    // The bold subtitle is centered and bold.
    let subtitle = bench.text("Minimal Agentic Development Environment");
    assert!(section(subtitle, "Minimal")
        .family
        .contains("document-bold"));
    assert!((subtitle.rect.center().x - content.center().x).abs() < 2.0);
    assert!(subtitle.rect.top() > made.bottom());
    // `## Why Made` follows at level 2 size with a rule, left aligned.
    let why = bench.text("Why Made");
    assert!((section(why, "Why Made").size / BODY - 1.5).abs() < 0.02);
    assert!((why.rect.left() - content.left()).abs() < 2.0);
    assert!(why.rect.top() > subtitle.rect.bottom());
    // The bulleted lists keep their bold lead-ins and inline code.
    let lead = bench.text("Terminal first, agents optional.");
    assert!(section(lead, "Terminal first")
        .family
        .contains("document-bold"));
    // Install table, further down.
    assert!(bench.view.scroll_to_anchor("install"));
    for _ in 0..6 {
        bench.frame(Vec::new());
    }
    assert!(bench.last.has_text("System"));
    assert!(bench.last.has_text("Download"));
    let header = bench.text("System").rect;
    let cell = bench.text("Linux x64").rect;
    assert!(cell.top() > header.bottom(), "rows follow the header");
    // Block order matches the document model: headings appear in order.
    let document = bench.view.document().expect("parsed").clone();
    let order: Vec<usize> = ["why-made", "features", "install", "quick-start"]
        .iter()
        .map(|name| document.anchor_block(name).expect(name))
        .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
}

#[test]
fn code_blocks_of_the_readme_are_monospace() {
    let mut bench = Bench::new(MarkupKind::Markdown, &fixture("README.md"), 1280.0, 800.0);
    assert!(bench.view.scroll_to_anchor("build-and-run"));
    for _ in 0..6 {
        bench.frame(Vec::new());
    }
    let mono: Vec<&TextItem> = bench
        .last
        .texts
        .iter()
        .filter(|item| {
            item.sections
                .iter()
                .all(|section| section.family.contains("Monospace"))
        })
        .collect();
    assert!(!mono.is_empty(), "a code block is painted");
}

// ── Scenario: large documents stay responsive ───────────────────────────────

fn stress_document() -> String {
    let mut text = String::new();
    let mut index = 0;
    while text.len() < 1_900_000 {
        text.push_str(&format!(
            "## Section {index}\n\nParagraph with **strong**, *emphasis* and `code` number {index}.\n\n- item one\n- item two\n  - nested\n\n| a | b |\n|---|---|\n| {index} | x |\n\n```rust\nfn f{index}() {{}}\n```\n\n"
        ));
        index += 1;
    }
    text
}

/// `unit` repeated until it fills `bytes`.
fn fill(bytes: usize, unit: impl Fn(usize) -> String) -> String {
    let mut text = String::new();
    let mut index = 0;
    while text.len() < bytes {
        text.push_str(&unit(index));
        index += 1;
    }
    text
}

/// Documents of one dense shape each, about `bytes` long.
fn dense_shapes(bytes: usize) -> Vec<(&'static str, MarkupKind, String)> {
    use MarkupKind::{Html, Markdown};
    let footnotes = || {
        let mut text = fill(bytes, |i| format!("w[^{}] ", i % 40));
        text.push_str("\n\n");
        text.push_str(&fill(1, |_| {
            (0..40).map(|i| format!("[^{i}]: note[^{i}]\n\n")).collect()
        }));
        text
    };
    vec![
        (
            "one paragraph",
            Markdown,
            fill(bytes, |i| format!("word{i} lorem ipsum ")),
        ),
        ("one word", Markdown, "a".repeat(bytes)),
        (
            "one paragraph of links",
            Markdown,
            fill(bytes, |i| format!("[l{i}](u{i}) ")),
        ),
        (
            "one character links",
            Markdown,
            fill(bytes, |_| "[a](b) ".into()),
        ),
        (
            "autolinks",
            Markdown,
            fill(bytes, |i| format!("https://e.example/{i} ")),
        ),
        ("footnote references", Markdown, footnotes()),
        (
            "one list",
            Markdown,
            fill(bytes, |i| format!("- item {i}\n")),
        ),
        ("one item of code fences", Markdown, {
            let fences = fill(bytes, |i| format!("  ```rust\n  fn f{i}() {{}}\n  ```\n\n"));
            format!("- item\n\n{fences}")
        }),
        (
            "one quote",
            Markdown,
            fill(bytes, |i| format!("> para {i}\n>\n")),
        ),
        ("one table", Markdown, {
            let rows = fill(bytes, |i| format!("| cell {i} | **b** `c` | [l](u{i}) |\n"));
            format!("| a | b | c |\n|---|---|---|\n{rows}")
        }),
        ("a table of many columns", Markdown, {
            let columns = bytes / 16;
            format!(
                "|{}\n|{}\n|{}\n",
                " aa |".repeat(columns),
                "---|".repeat(columns),
                " bb |".repeat(columns)
            )
        }),
        ("one table cell", Html, {
            let cell = fill(bytes, |i| format!("<p>paragraph {i}</p>"));
            format!("<table><tr><td>{cell}</td></tr></table>")
        }),
        ("one code block", Markdown, {
            let code = fill(bytes, |i| format!("let value_{i} = {i};\n"));
            format!("```rust\n{code}```\n")
        }),
        (
            "one code line",
            Markdown,
            format!("```\n{}\n```\n", "x=1;".repeat(bytes / 4)),
        ),
        (
            "empty code lines",
            Markdown,
            format!("```\n{}x\n```\n", "\n".repeat(bytes)),
        ),
        ("tiny paragraphs", Markdown, "a\n\n".repeat(bytes / 3)),
        ("hard breaks", Markdown, "a  \n".repeat(bytes / 4)),
        (
            "one heading",
            Markdown,
            format!("# {}\n", "word ".repeat(bytes / 5)),
        ),
        ("emphasis", Markdown, "*a* **b** `c` ".repeat(bytes / 14)),
        (
            "images",
            Markdown,
            fill(bytes, |i| format!("![alt {i}](i{i}.png) ")),
        ),
        ("one open section", Markdown, {
            let inner = fill(bytes, |i| format!("[l{i}](u) para\n\n"));
            format!("<details open><summary>s</summary>\n\n{inner}</details>\n")
        }),
        ("closed sections", Markdown, {
            fill(bytes, |i| {
                format!("<details><summary>s{i}</summary>x</details>\n\n")
            })
        }),
        ("one summary of links", Html, {
            let links = fill(bytes, |i| format!("<a href=u{i}>l</a> "));
            format!("<details><summary>{links}</summary>x</details>")
        }),
        ("invisible text", Markdown, "\u{200b}".repeat(bytes / 3)),
        ("mixed", Markdown, stress_document()[..bytes].to_owned()),
    ]
}

/// The most one frame may do, whatever the document.
#[track_caller]
fn assert_frame_is_bounded(bench: &Bench, shape: &str) {
    let stats = bench.view.stats();
    // A row that alone is over the share of a frame is the only one of it.
    assert!(
        stats.text_laid_out <= FRAME_TEXT || stats.blocks_measured_last_frame == 1,
        "{shape}: {stats:?}"
    );
    assert!(stats.text_laid_out < 2 * FRAME_TEXT, "{shape}: {stats:?}");
    assert!(stats.blocks_painted <= 120, "{shape}: {stats:?}");
    let hits = bench.view.hits().len();
    assert!(hits <= 5000, "{shape}: {hits} clickable areas");
    let glyphs: usize = bench.last.texts.iter().map(|item| item.glyphs.len()).sum();
    assert!(glyphs <= 60_000, "{shape}: {glyphs} glyphs");
}

#[test]
fn no_frame_of_a_dense_document_does_more_than_its_share() {
    for (shape, kind, source) in dense_shapes(160_000) {
        let mut bench = Bench::unsettled(kind, &source, 900.0, 700.0);
        assert!(bench.view.document().is_none(), "{shape}: parsed elsewhere");
        bench.wait_for_document(|bench| assert_frame_is_bounded(bench, shape));
        for _ in 0..12 {
            bench.frame(Vec::new());
            assert_frame_is_bounded(&bench, shape);
        }
        // At rest nothing is laid out again.
        assert_eq!(bench.view.stats().text_laid_out, 0, "{shape} at rest");
        // And no frame asks for another one.
        bench.settle();
        let resting = (0..80).any(|_| {
            std::thread::sleep(Duration::from_millis(1));
            let output = bench.frame(Vec::new());
            let viewport = &output.viewport_output[&egui::ViewportId::ROOT];
            viewport.repaint_delay > Duration::from_millis(100)
        });
        assert!(resting, "{shape} asks for frames without end");
        assert!(bench.view.stats().blocks_painted > 0, "{shape} is shown");
        bench.focus_view();
        for key in [
            Key::PageDown,
            Key::PageDown,
            Key::End,
            Key::PageUp,
            Key::Home,
            Key::Tab,
        ] {
            bench.key(key);
            assert_frame_is_bounded(&bench, shape);
            for _ in 0..6 {
                bench.frame(Vec::new());
                assert_frame_is_bounded(&bench, shape);
            }
        }
        // A new width starts over, at no more than that.
        bench.width = 620.0;
        for _ in 0..6 {
            bench.frame(Vec::new());
            assert_frame_is_bounded(&bench, shape);
        }
    }
}

#[test]
fn the_work_of_a_frame_does_not_grow_with_the_document() {
    let settled = |bytes: usize, unit: fn(usize) -> String, prefix: &str| {
        let source = format!("{prefix}{}", fill(bytes, unit));
        let bench = Bench::markdown(&source);
        (bench.view.hits().len(), bench.view.stats().blocks_painted)
    };
    let links: fn(usize) -> String = |i| format!("[l{}](u{}) ", i % 10, i % 10);
    let fences: fn(usize) -> String = |_| "  ```rust\n  fn f() {}\n  ```\n\n".to_owned();
    let rows: fn(usize) -> String = |i| format!("| c{} | [l](u) |\n", i % 10);
    for (unit, prefix) in [
        (links, ""),
        (fences, "- item\n\n"),
        (rows, "| a | b |\n|---|---|\n"),
    ] {
        assert_eq!(
            settled(60_000, unit, prefix),
            settled(240_000, unit, prefix),
            "{prefix:?}"
        );
    }
}

#[test]
fn a_two_megabyte_document_is_parsed_elsewhere_and_shown_in_bounded_frames() {
    let source = stress_document();
    assert!(source.len() > 1_800_000 && source.len() < 2 * 1024 * 1024);
    let mut bench = Bench::unsettled(MarkupKind::Markdown, &source, 900.0, 700.0);
    let mut frames_while_parsing = 0;
    bench.wait_for_document(|_| frames_while_parsing += 1);
    assert!(frames_while_parsing >= 1, "frames ran while it parsed");
    for _ in 0..30 {
        bench.frame(Vec::new());
        assert_frame_is_bounded(&bench, "stress");
    }
    assert!(bench.view.document().is_some());
}

#[test]
fn code_is_highlighted_away_from_the_frame_that_shows_it() {
    let mut bench = Bench::unsettled(
        MarkupKind::Markdown,
        "```rust\nfn main() { let x = \"s\"; }\n```\n",
        900.0,
        700.0,
    );
    bench.wait_for_document(|_| {});
    let colors = |bench: &Bench| {
        distinct(
            bench
                .text("fn main")
                .sections
                .iter()
                .map(|section| section.color),
        )
        .len()
    };
    assert_eq!(colors(&bench), 1, "the first frame shows it plain");
    assert!(bench.view.is_highlighting(), "its colors are on their way");
    bench.settle();
    assert!(colors(&bench) >= 2, "then it is colored");
}

#[test]
fn scrolling_up_into_rows_never_laid_out_does_not_move_what_is_shown() {
    // The estimates of these rows are far off: wide glyphs and narrow ones.
    let source = fill(60_000, |i| {
        let word = if i % 2 == 0 { "iiiiiiii " } else { "@@@@@@@@ " };
        format!("{}{i}\n\n", word.repeat(40 + (i * 7) % 90))
    });
    let mut bench = Bench::markdown(&source);
    bench.focus_view();
    bench.key(Key::End);
    for _ in 0..4 {
        bench.frame(Vec::new());
    }
    for _ in 0..12 {
        let before: Vec<(String, f32)> = bench
            .last
            .texts
            .iter()
            .map(|item| (item.text.clone(), item.rect.top()))
            .collect();
        bench.key(Key::ArrowUp);
        let mut common = 0;
        for (text, top) in before {
            let after = bench.last.texts.iter().find(|item| item.text == text);
            if let Some(after) = after {
                common += 1;
                let moved = after.rect.top() - top;
                assert!((moved - 40.0).abs() <= 1.5, "moved by {moved}");
            }
        }
        assert!(common > 0);
    }
}

#[test]
fn a_stale_parse_is_never_applied() {
    let mut view = RenderedView::new(MarkupKind::Markdown);
    view.set_debounce(Duration::ZERO);
    view.set_source("# First\n", RootGeneration::INITIAL);
    view.set_source("# Second\n", RootGeneration::INITIAL);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        view.poll();
        if let Some(document) = view.document() {
            if document.key == view.current_key() {
                break;
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let document = view.document().unwrap();
    assert!(document.is_current(view.current_key()));
    assert_eq!(
        document.anchor_block("second"),
        Some(0),
        "the newest revision is shown"
    );
    assert_eq!(document.anchor_block("first"), None);
    // A new root generation invalidates what was parsed under the old one.
    view.set_source("# Second\n", RootGeneration::INITIAL.next());
    assert!(!view
        .document()
        .is_some_and(|d| d.is_current(view.current_key())));
}

// ── Targets: painted, counted and reached the same ──────────────────────────

const TARGETS: &str = r#"[one](u1) text [two **bold** `code`](u2) [ ](blank) [](empty) [![alt](i.png)](u3)

[a link with a note[^a] inside](u4) and <a href="u5">html <b>link</b></a>

- [item](u6)
  - [nested](u7)

> [quoted](u8)

| [head](u9) | b |
|---|---|
| [cell](u10) | x[^b] |

<details open><summary>Open <a href="u11">in summary</a></summary>

[inside](u12)

<details><summary>Closed inner</summary>

[hidden](u13)

</details>

</details>

<details><summary>Closed</summary>

[hidden too](u14)

</details>

[^a]: Note with [link](u15).
[^b]: See[^a].
"#;

#[test]
fn the_painter_and_tab_agree_on_every_target_of_a_document() {
    let filler = fill(20_000, |i| format!("Filler {i}.\n\n"));
    let source = TARGETS.replace("\n\n>", &format!("\n\n{filler}>"));
    let mut bench = Bench::markdown(&source);
    let expected: Vec<(HitKind, String)> = bench
        .view
        .focusables()
        .into_iter()
        .map(|(kind, raw)| (kind, raw.to_string()))
        .collect();
    let raws: Vec<&str> = expected.iter().map(|(_, raw)| raw.as_str()).collect();
    for raw in ["u1", "u3", "u4", "#fn-1", "u9", "u10", "u11", "u12", "u15"] {
        assert!(raws.contains(&raw), "{raw} is reached: {raws:?}");
    }
    for raw in ["empty", "u13", "u14"] {
        assert!(!raws.contains(&raw), "{raw} is not shown: {raws:?}");
    }
    // Every painted target, over the whole document, in order. A target can
    // be painted in several pieces, and on screen in several frames.
    let mut painted: Vec<(HitKind, String)> = Vec::new();
    bench.focus_view();
    loop {
        for hit in bench.view.hits() {
            let target = (hit.kind, hit.raw.to_string());
            if !painted.contains(&target) {
                painted.push(target);
            }
        }
        let before = bench.view.scroll_offset();
        bench.key(Key::PageDown);
        bench.frame(Vec::new());
        if bench.view.scroll_offset() == before {
            break;
        }
    }
    let mut unique = Vec::new();
    for target in &expected {
        if !unique.contains(target) {
            unique.push(target.clone());
        }
    }
    assert_eq!(painted, unique);
    // Tab visits exactly these, each with a ring on something painted.
    bench.key(Key::Home);
    for target in &expected {
        bench.key(Key::Tab);
        for _ in 0..6 {
            bench.frame(Vec::new());
        }
        let focused = bench.view.focused_rects();
        assert!(!focused.is_empty(), "{target:?} is on screen");
        let hit = bench
            .view
            .hits()
            .iter()
            .find(|hit| hit.rect == focused[0] && hit.kind == target.0)
            .unwrap_or_else(|| panic!("{target:?}"));
        assert_eq!(&*hit.raw, target.1);
    }
}

#[test]
fn tab_brings_a_link_of_a_wide_table_on_screen_sideways() {
    for columns in [8, 60] {
        let cells = |text: &str| {
            let cells: String = (0..columns).map(|i| format!(" {text} {i} |")).collect();
            format!("|{cells}\n")
        };
        let source = format!(
            "{}|{}\n{}|{} [last](far) |\n",
            cells("column heading"),
            "---|".repeat(columns),
            cells("a rather long value"),
            " x |".repeat(columns - 1),
        );
        let mut bench = Bench::new(MarkupKind::Markdown, &source, 500.0, 500.0);
        bench.focus_view();
        bench.key(Key::Tab);
        for _ in 0..8 {
            bench.frame(Vec::new());
        }
        let rect = bench.view.focused_rects()[0];
        let content = bench.content_rect();
        assert!(
            rect.left() >= content.left() && rect.right() <= content.right(),
            "{columns} columns: {rect:?} in {content:?}"
        );
    }
}

#[test]
fn a_link_in_a_summary_opens_and_the_rest_of_it_toggles() {
    let mut bench = Bench::html(
        "<details><summary><h2>Title <a href=\"https://example.com/\">link</a></h2></summary>hidden text</details>",
    );
    let title = section(bench.text("Title"), "Title");
    assert!((title.size / BODY - 1.5).abs() < 0.02, "a level 2 heading");
    assert!(title.family.contains("document-bold"));
    let at = link_rect(&bench, "https://example.com/").center();
    bench.click_at(at);
    assert_eq!(
        bench.link,
        Some(LinkActivation::Web("https://example.com/".to_owned()))
    );
    assert!(
        !bench.last.has_text("hidden text"),
        "a link does not toggle"
    );
    let at = bench.text("Title").rect.left_center() + egui::vec2(4.0, 0.0);
    bench.click_at(at);
    assert!(bench.last.has_text("hidden text"));
    // By keyboard: the summary, then its link.
    bench.focus_view();
    bench.link = None;
    let mut bench = Bench::html(
        "<details><summary>Sum <a href=\"https://example.com/\">link</a></summary>hidden text</details>",
    );
    bench.focus_view();
    bench.key(Key::Tab);
    bench.key(Key::Enter);
    assert!(bench.last.has_text("hidden text"));
    bench.key(Key::Tab);
    bench.key(Key::Enter);
    assert!(bench.link.is_some());
}

const NESTED_DETAILS: &str = "<details><summary>Outer one</summary>\n\n<details><summary>Inner</summary>\n\nsecret A\n\n</details>\n\n</details>\n\n<details><summary>Second</summary>\n\nsecret B\n\n</details>\n";

fn click_summary(bench: &mut Bench, label: &str) {
    let at = bench
        .view
        .hits()
        .iter()
        .find(|hit| hit.kind == HitKind::Summary && &*hit.raw == label)
        .unwrap_or_else(|| panic!("summary {label}"))
        .rect
        .center();
    bench.click_at(at);
}

#[test]
fn a_nested_section_keeps_its_own_state_whatever_is_open_around_it() {
    // In one block, the number of an inner section must not depend on what is
    // open before it.
    let quoted = format!("<blockquote>\n\n{NESTED_DETAILS}\n\n</blockquote>\n");
    for source in [NESTED_DETAILS, quoted.as_str()] {
        let mut bench = Bench::markdown(source);
        click_summary(&mut bench, "Second");
        assert!(bench.last.has_text("secret B"));
        click_summary(&mut bench, "Outer one");
        assert!(bench.last.has_text("Inner"));
        assert!(!bench.last.has_text("secret A"), "the inner one is closed");
        assert!(bench.last.has_text("secret B"), "the second stays open");
        click_summary(&mut bench, "Inner");
        assert!(bench.last.has_text("secret A"));
        click_summary(&mut bench, "Outer one");
        assert!(!bench.last.has_text("secret A"));
        assert!(bench.last.has_text("secret B"));
        click_summary(&mut bench, "Outer one");
        assert!(bench.last.has_text("secret A"), "the inner one stayed open");
    }
    // In one list, whose items are painted one after the other.
    let list = "- <details><summary>A</summary>text A</details>\n- <details><summary>B</summary>text B</details>\n";
    let mut bench = Bench::markdown(list);
    click_summary(&mut bench, "B");
    assert!(bench.last.has_text("text B") && !bench.last.has_text("text A"));
    click_summary(&mut bench, "A");
    assert!(bench.last.has_text("text B") && bench.last.has_text("text A"));
}

#[test]
fn an_edit_elsewhere_keeps_the_sections_the_user_opened() {
    let mut bench = Bench::markdown(NESTED_DETAILS);
    click_summary(&mut bench, "Second");
    assert!(bench.last.has_text("secret B"));
    // Blocks and another section above it.
    let edited = format!(
        "New paragraph.\n\n<details><summary>New</summary>\n\nsecret N\n\n</details>\n\n{NESTED_DETAILS}"
    );
    bench.view.set_source(&edited, RootGeneration::INITIAL);
    bench.settle();
    assert!(bench.last.has_text("secret B"), "still open");
    assert!(!bench.last.has_text("secret N"), "the new one is closed");
    assert!(!bench.last.has_text("Inner"), "the first one is closed");
}

#[test]
fn a_fragment_into_a_closed_section_opens_it() {
    let mut bench = Bench::markdown(
        "[go](#deep)\n\n<details><summary>S</summary>\n\n## Deep\n\nshown now\n\n</details>\n",
    );
    let at = link_rect(&bench, "#deep").center();
    bench.click_at(at);
    bench.frame(Vec::new());
    assert!(bench.last.has_text("shown now"));
}

#[test]
fn a_fragment_reaches_an_id_inside_a_large_block() {
    let items = |id: usize| -> String {
        (0..200)
            .map(|i| {
                if i == id {
                    format!("- <a id=\"here\"></a>wanted {i}\n")
                } else {
                    format!("- item {i}\n")
                }
            })
            .collect()
    };
    let rows: String = (0..200)
        .map(|i| {
            let id = if i == 150 { " id=\"here\"" } else { "" };
            format!("<tr><td><p{id}>row {i}</p></td></tr>")
        })
        .collect();
    let paragraphs: String = (0..200)
        .map(|i| {
            let id = if i == 150 { "here" } else { "other" };
            format!(
                "<p>para <span>x</span> <b id=\"{id}{}\">y</b> {i}</p>",
                if i == 150 { "" } else { "x" }
            )
        })
        .collect();
    for (kind, body, needle) in [
        (
            MarkupKind::Markdown,
            format!("[go](#here)\n\n{}", items(150)),
            "wanted 150",
        ),
        (
            MarkupKind::Markdown,
            format!("[go](#here)\n\n{}", items(150).replace("- ", "> - ")),
            "wanted 150",
        ),
        (
            MarkupKind::Html,
            format!("<a href=\"#here\">go</a><table>{rows}</table>"),
            "row 150",
        ),
        (
            MarkupKind::Html,
            format!("<a href=\"#here\">go</a><blockquote>{paragraphs}</blockquote>"),
            " 150",
        ),
    ] {
        let mut bench = Bench::new(kind, &body, 900.0, 700.0);
        let at = link_rect(&bench, "#here").center();
        bench.click_at(at);
        for _ in 0..4 {
            bench.frame(Vec::new());
        }
        let top = bench.text(needle).rect.top();
        assert!((-2.0..60.0).contains(&top), "{needle} is at {top}");
    }
}

#[test]
fn a_reparse_keeps_the_row_at_the_top_where_it_is() {
    let paragraph = |i: usize| format!("Paragraph number {i}, {}.\n\n", "word ".repeat(i % 40));
    let body: Vec<String> = (0..300).map(paragraph).collect();
    let before = body.concat();
    let edits = [
        // Above, below, above and below, and the row itself.
        format!("New first.\n\nNew second.\n\n{before}"),
        format!("{before}New last.\n"),
        format!("New first.\n\n{before}New last.\n"),
        {
            let mut edited = body.clone();
            edited[160] = "Something else.\n\n".to_owned();
            format!("New first.\n\n{}", edited.concat())
        },
    ];
    for edited in edits {
        let mut bench = Bench::markdown(&before);
        bench.focus_view();
        while !bench.last.has_text("number 150,") {
            bench.key(Key::PageDown);
        }
        bench.key(Key::ArrowDown);
        let shown: Vec<(String, f32)> = bench
            .last
            .texts
            .iter()
            .map(|item| (item.text.clone(), item.rect.top()))
            .collect();
        bench.view.set_source(&edited, RootGeneration::INITIAL);
        bench.settle();
        for (text, top) in &shown {
            let now = bench.text(text).rect.top();
            assert!((now - top).abs() <= 1.0, "{text}: {top} became {now}");
        }
    }
    // At the top, the top stays the top.
    let mut bench = Bench::markdown(&before);
    bench
        .view
        .set_source(&format!("Brand new.\n\n{before}"), RootGeneration::INITIAL);
    bench.settle();
    assert!(bench.last.has_text("Brand new."));
    assert_eq!(bench.view.scroll_offset(), 0.0);
}

/// A table wider than a pane of 500, of `rows` rows, each with a link.
fn wide_table(rows: usize) -> String {
    let mut source = String::from("| one | two | three | four | five |\n|---|---|---|---|---|\n");
    for row in 0..rows {
        source.push_str(&format!(
            "| [link {row}](u{row}) | a rather long value | a rather long value | a rather long value | z{row} |\n"
        ));
    }
    source
}

#[test]
fn the_sideways_scroll_bar_never_covers_text_or_links() {
    for rows in [3, 60] {
        let mut bench = Bench::new(MarkupKind::Markdown, &wide_table(rows), 500.0, 300.0);
        assert_eq!(bench.view.stats().hscroll_regions, 1);
        bench.focus_view();
        for end in [false, true] {
            if end {
                bench.key(Key::End);
                for _ in 0..4 {
                    bench.frame(Vec::new());
                }
            }
            // The lowest link on screen, pressed at its lower edge with the
            // pointer resting there, so that a bar would have shown.
            let hit = bench
                .view
                .hits()
                .iter()
                .filter(|hit| hit.rect.bottom() <= 298.0)
                .max_by(|a, b| a.rect.bottom().total_cmp(&b.rect.bottom()))
                .expect("a link")
                .clone();
            let at = Pos2::new(hit.rect.center().x, hit.rect.bottom() - 1.0);
            for _ in 0..20 {
                bench.frame(vec![egui::Event::PointerMoved(at)]);
            }
            bench.link = None;
            bench.click_at(at);
            assert!(bench.link.is_some(), "{rows} rows, end {end}: {at:?}");
            bench.drag(at, at + egui::vec2(60.0, 0.0));
            assert!(
                bench.view.selected_text().is_some(),
                "{rows} rows, end {end}"
            );
        }
    }
}

#[test]
fn the_parts_of_a_table_split_by_a_big_row_scroll_on_their_own() {
    let big = "word ".repeat(1250);
    let source = wide_table(2)
        + &format!("| {big} | x | x | x | x |\n")
        + &wide_table(2)
            .lines()
            .skip(2)
            .map(|l| format!("{l}\n"))
            .collect::<String>();
    let mut bench = Bench::new(MarkupKind::Markdown, &source, 500.0, 3600.0);
    assert_eq!(bench.view.stats().hscroll_regions, 2);
    let left = |bench: &Bench, index: usize| {
        let mut found: Vec<Rect> = bench
            .view
            .hits()
            .iter()
            .filter(|hit| &*hit.raw == "u0")
            .map(|hit| hit.rect)
            .collect();
        found.sort_by(|a, b| a.top().total_cmp(&b.top()));
        found[index]
    };
    let (first, second) = (left(&bench, 0), left(&bench, 1));
    for _ in 0..4 {
        bench.frame(vec![
            egui::Event::PointerMoved(second.center()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(-60.0, 0.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            },
        ]);
    }
    for _ in 0..10 {
        bench.frame(Vec::new());
    }
    assert!(left(&bench, 1).left() < second.left() - 20.0, "it scrolled");
    assert_eq!(left(&bench, 0).left(), first.left(), "the other did not");
}

#[test]
fn a_long_code_line_of_mixed_widths_has_no_gaps_or_overlaps() {
    // A character no monospace face of the test has takes another width than
    // the columns it is estimated at.
    for unit in [
        "ab\u{6f22}\u{5b57}c ",
        "\u{5d0}\u{5d1}x",
        "e\u{301}z",
        "\u{1f600} ",
    ] {
        let source = format!("```\n{}\n```\n", unit.repeat(400));
        let mut bench = Bench::new(MarkupKind::Markdown, &source, 900.0, 300.0);
        for scrolled in [0.0_f32, 900.0, 2400.0] {
            bench.frame(vec![
                egui::Event::PointerMoved(Pos2::new(400.0, 30.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(-scrolled, 0.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                },
            ]);
            for _ in 0..30 {
                bench.frame(Vec::new());
            }
            let mut pieces: Vec<Rect> = bench
                .last
                .texts
                .iter()
                .filter(|item| item.text.contains(unit.trim()))
                .map(|item| item.rect)
                .collect();
            pieces.sort_by(|a, b| a.left().total_cmp(&b.left()));
            assert!(!pieces.is_empty(), "{unit:?} at {scrolled}");
            for pair in pieces.windows(2) {
                assert!(
                    (pair[1].left() - pair[0].right()).abs() <= 1.5,
                    "{unit:?} at {scrolled}: {pair:?}"
                );
            }
        }
    }
}

#[test]
fn many_changes_in_a_row_show_the_newest_text() {
    let mut bench = Bench::markdown("First.\n");
    for index in 0..200 {
        bench
            .view
            .set_source(&format!("Version {index}.\n"), RootGeneration::INITIAL);
        bench.frame(Vec::new());
    }
    bench.settle();
    assert!(bench.last.has_text("Version 199."));
}

#[test]
fn a_footnote_links_back_to_each_of_its_references() {
    let filler = fill(8_000, |i| format!("Filler {i}.\n\n"));
    let source = format!("First[^n].\n\n{filler}Second[^n].\n\n{filler}\n[^n]: The note.\n");
    let mut bench = Bench::markdown(&source);
    let backs = |bench: &Bench| -> Vec<Rect> {
        bench
            .view
            .hits()
            .iter()
            .filter(|hit| hit.kind == HitKind::FootnoteBack)
            .map(|hit| hit.rect)
            .collect()
    };
    for (index, needle) in [(0, "First"), (1, "Second")] {
        bench.focus_view();
        bench.key(Key::End);
        for _ in 0..4 {
            bench.frame(Vec::new());
        }
        let found = backs(&bench);
        assert_eq!(found.len(), 2, "one link back per reference");
        bench.click_at(found[index].center());
        for _ in 0..4 {
            bench.frame(Vec::new());
        }
        assert!(bench.last.has_text(needle), "back to {needle}");
    }
    // The mark is in the bundled fonts.
    let font = made_app::render::document_font(BODY, false, false);
    assert!(bench
        .ctx
        .fonts_mut(|fonts| fonts.has_glyph(&font, '\u{2191}')));
}

#[test]
fn an_ordered_list_with_an_absurd_start_is_shown() {
    let bench = Bench::html("<ol start=\"18446744073709551615\"><li>a<li>b</ol>");
    assert!(bench.last.has_text("a") && bench.last.has_text("2."));
    let bench = Bench::markdown("999999999. a\n1. b\n");
    assert!(bench.last.has_text("1000000000."));
}

#[test]
fn the_focused_view_shows_it_unless_it_was_focused_by_a_press() {
    let mut bench = Bench::markdown("Just text.\n");
    let ringed = |bench: &Bench| {
        bench
            .last
            .rects
            .iter()
            .any(|item| item.stroke == theme::FOCUS && item.rect.width() > 800.0)
    };
    assert!(!ringed(&bench));
    bench.focus_view();
    assert!(ringed(&bench), "focused by keyboard");
    bench.click_at(Pos2::new(400.0, 400.0));
    assert!(!ringed(&bench), "focused by a press");
}

#[test]
fn enter_activates_the_focused_link_and_not_the_one_under_the_pointer() {
    let mut bench = Bench::markdown("[one](https://one.example/) [two](https://two.example/)\n");
    bench.focus_view();
    bench.key(Key::Tab);
    let two = link_rect(&bench, "https://two.example/").center();
    bench.frame(vec![egui::Event::PointerMoved(two)]);
    bench.key(Key::Enter);
    assert_eq!(
        bench.link,
        Some(LinkActivation::Web("https://one.example/".to_owned()))
    );
}

#[test]
fn a_held_enter_or_space_activates_once() {
    let mut bench = Bench::markdown("<details><summary>S</summary>\n\nhidden text\n\n</details>\n");
    bench.focus_view();
    bench.key(Key::Tab);
    let press = |repeat: bool| egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat,
        modifiers: Modifiers::NONE,
    };
    bench.frame(vec![press(false)]);
    for _ in 0..5 {
        bench.frame(vec![press(true)]);
    }
    bench.frame(Vec::new());
    assert!(bench.last.has_text("hidden text"), "toggled once");
}

// ── Selecting and copying text ──────────────────────────────────────────────

/// Just left of, or right of, the first glyph of `needle`.
fn at_text(bench: &Bench, needle: &str, end: bool) -> Pos2 {
    let item = bench.text(needle);
    let start = item.text.find(needle).unwrap();
    let first = item.text[..start].chars().count();
    let last = first + needle.chars().count() - 1;
    if end {
        item.glyphs[last].1 + egui::vec2(9.0, -3.0)
    } else {
        item.glyphs[first].1 + egui::vec2(0.5, -3.0)
    }
}

#[test]
fn dragging_over_text_selects_it_and_copy_takes_it() {
    let mut bench = Bench::markdown("Alpha beta gamma delta.\n");
    let from = at_text(&bench, "beta", false);
    let to = at_text(&bench, "delta", false);
    bench.drag(from, to);
    assert_eq!(bench.view.selected_text().as_deref(), Some("beta gamma "));
    let [r, g, b] = theme::TERMINAL_SELECTION_BACKGROUND;
    let selected = Color32::from_rgb(r, g, b);
    assert!(
        bench.last.rects.iter().any(|item| item.fill == selected),
        "the selection shows"
    );
    assert_eq!(bench.copy().as_deref(), Some("beta gamma "));
    // Backwards is the same; a press elsewhere clears it and copies nothing.
    bench.drag(to, from);
    assert_eq!(bench.copy().as_deref(), Some("beta gamma "));
    bench.click_at(Pos2::new(400.0, 500.0));
    assert_eq!(bench.view.selected_text(), None);
    assert_eq!(bench.copy(), None);
}

/// The cell of the grid at `column` and `row`, inside its borders.
fn cell_rect(bench: &Bench, column: usize, row: usize) -> Rect {
    let (columns, rows, _) = grid(bench);
    Rect::from_min_max(
        Pos2::new(columns[column] + 1.0, rows[row] + 1.0),
        Pos2::new(columns[column + 1], rows[row + 1]),
    )
}

#[test]
fn a_press_anywhere_in_a_cell_is_in_the_text_of_that_cell() {
    let long = "words of a long cell ".repeat(30);
    let long = long.trim_end();
    let source =
        format!("| k | v |\n|---|---|\n| short | {long} |\n| [other](u) | {long} |\n\nAfter it.\n");
    for pane in [700.0, 900.0] {
        let mut bench = Bench::new(MarkupKind::Markdown, &source, pane, 1_200.0);
        let cell = cell_rect(&bench, 0, 1);
        let text = bench.exact("short").rect;
        assert!(cell.height() > 2.0 * text.height() + 20.0, "{cell:?}");
        let end = cell_rect(&bench, 1, 2).right_bottom() - egui::vec2(2.0, 2.0);
        let all = format!("short\t{long}\nother\t{long}");
        // Above its text, from the top of the cell down, the press is before
        // it, wherever across.
        for x in [cell.left() + 2.0, text.left() + 6.0, cell.right() - 2.0] {
            for y in [cell.top() + 1.0, text.top() - 12.0] {
                bench.drag(Pos2::new(x, y), end);
                assert_eq!(bench.copy().as_deref(), Some(all.as_str()), "{x} {y}");
            }
        }
        // Below it, it is after it.
        for y in [text.bottom() + 12.0, cell.bottom() - 1.0] {
            let at = Pos2::new(text.center().x, y);
            bench.drag(at, end);
            let rest = format!("\t{long}\nother\t{long}");
            assert_eq!(bench.copy().as_deref(), Some(rest.as_str()), "{y}");
            let start = bench.exact("k").rect.left_center();
            bench.drag(start, at);
            assert_eq!(bench.copy().as_deref(), Some("k\tv\nshort"), "{y}");
        }
        // A link is clicked where it is, not in the blank of its cell.
        let blank = cell_rect(&bench, 0, 2);
        let link = link_rect(&bench, "u");
        assert!(link.height() < 25.0, "{link:?}");
        for y in [blank.top() + 3.0, blank.bottom() - 3.0] {
            bench.link = None;
            bench.click_at(Pos2::new(link.center().x, y));
            assert!(bench.link.is_none());
        }
        bench.click_at(link.center());
        assert!(bench.link.is_some());
    }
}

#[test]
fn a_drag_across_uneven_cells_takes_all_of_them() {
    let long = "<p>one line</p>".repeat(8);
    let lines = ["one line"; 8].join("\n");
    let source = format!(
        "<table><tr><td>a1</td><td>{long}</td><td>c1</td></tr><tr><td>{long}</td><td></td><td>c2</td></tr><tr><td>a3</td><td><img src=x></td><td>{long}</td></tr></table>"
    );
    let mut bench = Bench::new(MarkupKind::Html, &source, 900.0, 1_600.0);
    let first = cell_rect(&bench, 0, 0);
    let last = cell_rect(&bench, 2, 2);
    let copied = format!("a1\t{lines}\tc1\n{lines}\t\tc2\na3\t\t{lines}");
    // Also from a corner of the table and from a little outside of it.
    for out in [-2.0, 1.0, 8.0] {
        let out = egui::vec2(out, out);
        bench.drag(first.min + out, last.max - out);
        assert_eq!(bench.copy().as_deref(), Some(copied.as_str()), "{out:?}");
    }
    // Between two of its texts, a press is in that cell as well.
    let cell = cell_rect(&bench, 1, 0);
    let mut tops: Vec<Rect> = bench
        .last
        .texts
        .iter()
        .filter(|item| cell.contains(item.rect.center()))
        .map(|item| item.rect)
        .collect();
    tops.sort_by(|a, b| a.top().total_cmp(&b.top()));
    assert_eq!(tops.len(), 8);
    let between = (tops[2].bottom() + tops[3].top()) / 2.0;
    assert!(tops[3].top() - tops[2].bottom() > 2.0);
    bench.drag(
        Pos2::new(tops[2].left() + 1.0, tops[2].center().y),
        Pos2::new(tops[2].right(), between),
    );
    let taken = bench.copy().expect("a selection");
    assert!("one line\none line".starts_with(&taken), "{taken:?}");
}

#[test]
fn a_press_in_a_cell_of_a_nested_table_is_in_that_cell() {
    let long = "<p>one line</p>".repeat(6);
    let lines = ["one line"; 6].join("\n");
    let source = format!(
        "<table><tr><td>o1</td><td><table><tr><td>n1</td><td>{long}</td></tr></table></td><td>{long}{long}</td></tr></table>"
    );
    let mut bench = Bench::new(MarkupKind::Html, &source, 900.0, 1_200.0);
    let text = bench.exact("n1").rect;
    // Above its text in the nested cell, and above the nested table in the
    // cell that holds it.
    let end = bench.exact("n1").rect.right_center() + egui::vec2(300.0, 0.0);
    let outer = cell_rect_around(&bench, text);
    for y in [text.top() - 20.0, outer.top() + 4.0] {
        bench.drag(
            Pos2::new(text.left() + 4.0, y),
            Pos2::new(end.x.min(outer.right() - 4.0), outer.bottom() - 4.0),
        );
        let expected = format!("n1\t{lines}");
        assert_eq!(bench.copy().as_deref(), Some(expected.as_str()), "{y}");
    }
}

#[test]
fn a_drag_to_the_side_of_a_scrolled_table_ends_in_what_is_on_screen() {
    let cells = |text: &str| -> String { (0..8).map(|i| format!(" {text}{i} |")).collect() };
    let source = format!(
        "|{}\n|{}\n|{}\n",
        cells("a_long_heading_"),
        "---|".repeat(8),
        cells("cell_")
    );
    let mut bench = Bench::new(MarkupKind::Markdown, &source, 500.0, 300.0);
    let row = bench.text("cell_0").rect.center().y;
    for _ in 0..6 {
        bench.frame(vec![
            egui::Event::PointerMoved(Pos2::new(250.0, row)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(-60.0, 0.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            },
        ]);
    }
    for _ in 0..10 {
        bench.frame(Vec::new());
    }
    let hidden = bench.last.texts.iter().find(|item| item.text == "cell_0");
    assert!(hidden.is_none_or(|item| item.rect.right() < 24.0));
    let shown = |needle: &str| bench.last.texts.iter().any(|item| item.text == needle);
    assert!(shown("cell_3"));
    let from = bench.exact("cell_3").rect.right_center();
    assert!(from.x < 476.0, "{from:?}");
    bench.drag(from, Pos2::new(-900.0, row));
    let taken = bench.copy().expect("a selection");
    assert!(
        taken.ends_with("cell_3") && !taken.contains("cell_0") && !taken.contains("cell_1"),
        "{taken:?}"
    );
}

/// The outermost cell around `text`: the borders farthest from it above and
/// below, and nearest on either side that are as tall as the table.
fn cell_rect_around(bench: &Bench, text: Rect) -> Rect {
    let (_, _, all) = grid(bench);
    let edges: Vec<f32> = bench
        .last
        .rects
        .iter()
        .filter(|item| item.fill == theme::BORDER && item.rect.width() == 1.0)
        .filter(|item| (item.rect.height() - all.height()).abs() < 2.0)
        .map(|item| item.rect.left())
        .collect();
    let left = edges.iter().copied().filter(|x| *x < text.left());
    let right = edges.iter().copied().filter(|x| *x > text.right());
    Rect::from_min_max(
        Pos2::new(left.fold(f32::MIN, f32::max) + 1.0, all.top() + 1.0),
        Pos2::new(right.fold(f32::MAX, f32::min), all.bottom() - 1.0),
    )
}

#[test]
fn a_press_in_a_cell_whose_text_is_off_screen_is_in_that_cell() {
    let long = "words of a long cell ".repeat(150);
    let source = format!("| k | v |\n|---|---|\n| short | {long} |\n\nAfter it.\n");
    let mut bench = Bench::new(MarkupKind::Markdown, &source, 500.0, 400.0);
    let (columns, rows, _) = grid(&bench);
    assert!(bench.exact("short").rect.top() > 420.0, "off screen");
    let blank = Pos2::new((columns[0] + columns[1]) / 2.0, rows[1] + 60.0);
    let into = Pos2::new(columns[1] + 60.0, rows[1] + 60.0);
    bench.drag(blank, into);
    let taken = bench.copy().expect("a selection");
    assert!(taken.starts_with("short\twords of"), "{taken:?}");
    // Past it, the press is after it.
    bench.frame(vec![egui::Event::PointerMoved(into)]);
    bench.focus_view();
    for _ in 0..3 {
        bench.key(Key::PageDown);
    }
    for _ in 0..30 {
        bench.frame(Vec::new());
    }
    let near = bench.last.texts.iter().find(|item| item.text == "short");
    assert!(near.is_none_or(|item| item.rect.bottom() < 0.0), "{near:?}");
    let blank = Pos2::new(blank.x, 150.0);
    bench.drag(blank, Pos2::new(into.x, 250.0));
    let taken = bench.copy().expect("a selection");
    assert!(taken.starts_with("\twords of"), "{taken:?}");
}

#[test]
fn a_selection_crosses_blocks_lists_code_and_tables() {
    let mut bench = Bench::markdown(
        "# Title\n\nFirst **bold** paragraph.\n\n- one\n- two\n\n```\nlet a;\nlet b;\n```\n\n| h1 | h2 |\n|---|---|\n| c1 | c2 |\n\nLast line.\n",
    );
    let from = at_text(&bench, "Title", false);
    let to = at_text(&bench, "line.", true);
    bench.drag(from, to);
    assert_eq!(
        bench.copy().as_deref(),
        Some("Title\n\nFirst bold paragraph.\n\none\ntwo\n\nlet a;\nlet b;\n\nh1\th2\nc1\tc2\n\nLast line.")
    );
    // Within a table, and within code.
    let from = at_text(&bench, "h2", false);
    let to = at_text(&bench, "c1", true);
    bench.drag(from, to);
    assert_eq!(bench.copy().as_deref(), Some("h2\nc1"));
    let from = at_text(&bench, "let a;", false);
    let to = at_text(&bench, "let b;", true);
    bench.drag(from, to);
    assert_eq!(bench.copy().as_deref(), Some("let a;\nlet b;"));
}

#[test]
fn copying_keeps_blank_code_lines_empty_cells_and_empty_items() {
    let mut bench = Bench::markdown(
        "Before.\n\n```\nfirst\n\n\nfourth\n\n```\n\n| a |  | c |\n|---|---|---|\n|  | x |  |\n|  |  |  |\n| d |  | f |\n\n- one\n-\n- three\n\nAfter.\n",
    );
    let from = at_text(&bench, "Before", false);
    let to = at_text(&bench, "After.", true);
    bench.drag(from, to);
    assert_eq!(
        bench.copy().as_deref(),
        Some(
            "Before.\n\nfirst\n\n\nfourth\n\n\na\t\tc\n\tx\t\n\t\t\nd\t\tf\n\none\n\nthree\n\nAfter."
        )
    );
    // Within the code, from one line to another.
    let from = at_text(&bench, "first", false);
    let to = at_text(&bench, "fourth", true);
    bench.drag(from, to);
    assert_eq!(bench.copy().as_deref(), Some("first\n\n\nfourth"));
    // From a blank line, and to an empty cell.
    let blank = at_text(&bench, "first", false) + egui::vec2(0.0, 18.0);
    let to = at_text(&bench, "fourth", true);
    bench.drag(blank, to);
    assert_eq!(bench.copy().as_deref(), Some("\n\nfourth"));
    let from = bench.exact("a").rect.center();
    let below = Pos2::new(from.x, bench.exact("x").rect.center().y);
    bench.drag(bench.exact("a").rect.left_center(), below);
    assert_eq!(bench.copy().as_deref(), Some("a\t\tc\n"));
}

/// A view whose document and code families fall back to a bundled face with
/// Hebrew and Arabic glyphs.
fn right_to_left_bench(source: &str) -> Bench {
    let mut bench = Bench::unsettled(MarkupKind::Markdown, source, 900.0, 700.0);
    let mut fonts = egui::FontDefinitions::default();
    let face = |name: &str| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/document-fonts")
            .join(name);
        std::sync::Arc::new(egui::FontData::from_owned(fs::read(path).unwrap()))
    };
    for (family, name) in [
        ("document", "Inter-Regular.ttf"),
        ("document-bold", "Inter-Bold.ttf"),
        ("document-italic", "Inter-Italic.ttf"),
        ("document-bold-italic", "Inter-BoldItalic.ttf"),
    ] {
        fonts.font_data.insert(name.to_owned(), face(name));
        fonts.families.insert(
            egui::FontFamily::Name(family.into()),
            vec![name.to_owned(), "rtl".to_owned()],
        );
    }
    fonts
        .font_data
        .insert("rtl".to_owned(), face("DejaVuSans.ttf"));
    for family in [egui::FontFamily::Monospace, egui::FontFamily::Proportional] {
        fonts.families.get_mut(&family).unwrap().push("rtl".into());
    }
    bench.ctx.set_fonts(fonts);
    bench.settle();
    bench
}

#[test]
fn right_to_left_text_has_its_links_chips_and_selection_where_it_is_drawn() {
    let hebrew = |c: &char| ('\u{5d0}'..='\u{5ea}').contains(c);
    let source = "abc [\u{5e9}\u{5dc}\u{5d5}\u{5dd}](u1) def `\u{5e7}\u{5d5}\u{5d3}` ghi [next](u2) end\n\n[\u{5e2}\u{5d5}\u{5dc}\u{5dd} \u{5d8}\u{5d5}\u{5d1} latin](u3)\n";
    let mut bench = right_to_left_bench(source);
    let line = bench.text("abc").clone();
    // The word is drawn from right to left: its first letter is its rightmost.
    let drawn: Vec<(char, f32)> = line
        .glyphs
        .iter()
        .filter(|(c, _)| hebrew(c))
        .map(|(c, at)| (*c, at.x))
        .collect();
    let x_of = |letter: char| {
        drawn
            .iter()
            .filter(|(c, _)| *c == letter)
            .map(|(_, x)| *x)
            .fold(f32::INFINITY, f32::min)
    };
    let (first, last) = (x_of('\u{5e9}'), x_of('\u{5dd}'));
    assert!(last < first, "drawn right to left: {drawn:?}");
    let after = |needle: &str| {
        let letters: Vec<char> = needle.chars().collect();
        line.glyphs
            .windows(letters.len())
            .find(|window| window.iter().map(|(c, _)| *c).eq(letters.iter().copied()))
            .map(|window| window[0].1.x)
            .unwrap_or_else(|| panic!("{needle} in {:?}", line.glyphs))
    };
    // The link covers all of the word and nothing after it.
    let one = link_rect(&bench, "u1");
    assert!(one.left() <= last + 0.5, "{one:?} from {last}");
    assert!(one.right() > first + 3.0, "{one:?} past {first}");
    assert!(one.right() < after("def"), "{one:?} before def");
    assert!(
        bench.last.lines.iter().any(|[from, to]| {
            (from.x - one.left()).abs() < 1.0 && (to.x - one.right()).abs() < 1.0
        }),
        "its underline is under it"
    );
    // The link after it is where its own text is.
    let two = link_rect(&bench, "u2");
    assert!((two.left() - after("next")).abs() < 1.0, "{two:?}");
    assert!(two.right() < after("end"), "{two:?}");
    // The chip of the code covers its letters.
    let code = x_of('\u{5d3}');
    let chip = bench
        .last
        .rects
        .iter()
        .find(|item| {
            item.fill == theme::BG_SELECTED
                && item.rect.left() <= code
                && item.rect.right() >= x_of('\u{5e7}')
        })
        .expect("the chip")
        .rect;
    assert!(chip.right() < after("ghi"), "{chip:?}");
    // A link of several words and both directions is one area.
    let three = link_rect(&bench, "u3");
    let second = bench.text("latin").clone();
    let left = second
        .glyphs
        .iter()
        .map(|(_, at)| at.x)
        .fold(f32::INFINITY, f32::min);
    let right = second.glyphs.iter().map(|(_, at)| at.x).fold(0.0, f32::max);
    assert!(
        three.left() <= left + 0.5 && three.right() > right,
        "{three:?}"
    );
    // The focus ring is around what the hits are.
    bench.focus_view();
    bench.key(Key::Tab);
    assert_eq!(bench.view.focused_rects(), vec![one]);
    // Selecting by what is drawn copies what is written there.
    let y = line.glyphs[0].1.y - 4.0;
    bench.drag(
        Pos2::new(line.glyphs[0].1.x + 0.5, y),
        Pos2::new(after("ghi"), y),
    );
    assert_eq!(
        bench.copy().as_deref(),
        Some("abc \u{5e9}\u{5dc}\u{5d5}\u{5dd} def \u{5e7}\u{5d5}\u{5d3} ")
    );
    let [r, g, b] = theme::TERMINAL_SELECTION_BACKGROUND;
    let selected: Vec<Rect> = bench
        .last
        .rects
        .iter()
        .filter(|item| item.fill == Color32::from_rgb(r, g, b))
        .map(|item| item.rect)
        .collect();
    assert!(
        selected
            .iter()
            .any(|rect| rect.left() <= last && rect.right() >= first),
        "{selected:?}"
    );
    // From the first letter to inside the word: its right part.
    let third = x_of('\u{5d5}');
    bench.drag(Pos2::new(first + 8.0, y), Pos2::new(third + 1.0, y));
    let part = bench.copy().expect("a part of the word");
    assert!(
        part.starts_with('\u{5e9}') && part.contains('\u{5dc}') && !part.contains('\u{5dd}'),
        "{part:?}"
    );
}

#[test]
fn emoji_before_right_to_left_text_does_not_stop_the_view() {
    for source in [
        "\u{2764}\u{fe0f} \u{5e9}\u{5dc}\u{5d5}\u{5dd}  \nsecond `x`\n",
        "\u{1f469}\u{200d}\u{1f469}\u{200d}\u{1f467}284 \u{5e9}\u{5dc}\u{5d5}\u{5dd}287 <br><kbd>\u{645}\u{631}\u{62d}\u{628}\u{627}308</kbd>\n",
        "`\u{1f469}\u{200d}\u{1f467} \u{5e9}\u{5dc}`<br>[\u{2764}\u{fe0f}\u{5d0}](u)<br>\n\n```\n\u{2764}\u{fe0f} \u{5e9}\u{5dc}\u{5d5}\u{5dd}\n```\n",
    ] {
        for mut bench in [Bench::markdown(source), right_to_left_bench(source)] {
            let rect = bench.last.texts[0].rect;
            bench.drag(
                rect.left_top() + egui::vec2(-4.0, 6.0),
                rect.right_bottom() + egui::vec2(300.0, 60.0),
            );
            let copied = bench.copy().expect("a selection");
            assert!(copied.contains("\u{5e9}\u{5dc}"), "{copied:?}");
        }
    }
}

#[test]
fn a_line_of_right_to_left_words_is_selected_from_edge_to_edge() {
    let phrase = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd} \u{5d8}\u{5d5}\u{5d1}";
    let mut bench = right_to_left_bench(&format!("{phrase}\n"));
    let rect = bench.last.texts[0].rect;
    let (left, right) = (
        rect.left_center() - egui::vec2(4.0, 0.0),
        rect.right_center() + egui::vec2(4.0, 0.0),
    );
    bench.drag(left, right);
    assert_eq!(bench.copy().as_deref(), Some(phrase));
    bench.drag(right, left);
    assert_eq!(bench.copy().as_deref(), Some(phrase));
}

#[test]
fn copying_a_cut_cell_and_a_nested_table_adds_no_line_breaks() {
    let words = "word ".repeat(1000);
    let words = words.trim_end();
    let source = format!(
        "<p>Before.</p><table><tr><td>a</td><td>{words}</td><td>c</td></tr></table><p>After.</p>"
    );
    let mut bench = Bench::new(MarkupKind::Html, &source, 900.0, 4000.0);
    let from = at_text(&bench, "Before", false);
    let to = at_text(&bench, "After.", true);
    bench.drag(from, to);
    assert_eq!(
        bench.copy(),
        Some(format!("Before.\n\na\t{words}\tc\n\nAfter."))
    );
    for (cell, expected) in [
        (
            "<table><tr><td>n1</td><td>n2</td></tr><tr><td>n3</td><td>n4</td></tr></table>",
            "n1\tn2\nn3\tn4",
        ),
        (
            "text<table><tr><td>n1</td><td>n2</td></tr></table>",
            "text\nn1\tn2",
        ),
        ("<img src=x><table><tr><td>n1</td></tr></table>", "n1"),
        ("<table><tr><td></td><td>n2</td></tr></table>", "\tn2"),
        (
            "\n  <table>\n  <tr>\n <td>\n n1 </td>\n </tr>\n </table>\n ",
            "n1",
        ),
        (
            "<details open><summary>s</summary><table><tr><td>n1</td></tr></table></details>",
            "s\nn1",
        ),
        (
            "<details><summary>s</summary><table><tr><td>n1</td></tr></table></details>",
            "s",
        ),
        (
            "<table><tr><td><table><tr><td>n1</td><td>n2</td></tr></table></td></tr></table>",
            "n1\tn2",
        ),
    ] {
        let source = format!(
            "<p>Before.</p><table><tr><td>{cell}</td><td>z</td></tr><tr><td>b</td><td>{cell}</td></tr></table><p>After.</p>"
        );
        let mut bench = Bench::html(&source);
        let from = at_text(&bench, "Before", false);
        let to = at_text(&bench, "After.", true);
        bench.drag(from, to);
        assert_eq!(
            bench.copy(),
            Some(format!("Before.\n\n{expected}\tz\nb\t{expected}\n\nAfter.")),
            "{cell}"
        );
    }
}

#[test]
fn a_wide_code_block_scrolls_to_its_end_and_no_further() {
    for unit in [
        "ab\u{6f22}\u{5b57}c ",
        "\u{6f22}\u{5b57}",
        "\u{1f600} ",
        "plain ",
    ] {
        let source = format!("```\nshort\n{}\n```\n", unit.repeat(200));
        let mut bench = Bench::new(MarkupKind::Markdown, &source, 600.0, 300.0);
        for _ in 0..40 {
            bench.frame(vec![
                egui::Event::PointerMoved(Pos2::new(300.0, 40.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(-100_000.0, 0.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                },
            ]);
        }
        for _ in 0..20 {
            bench.frame(Vec::new());
        }
        let end = bench
            .last
            .texts
            .iter()
            .filter(|item| item.text.contains(unit.trim()))
            .map(|item| item.rect.right())
            .fold(0.0, f32::max);
        // The end of the line, and the padding of the block, at its right edge.
        let edge = bench.content_rect().right();
        assert!(
            (edge - 14.0..=edge + 2.0).contains(&end),
            "{unit:?} ends at {end}, the block at {edge}"
        );
    }
}

#[test]
fn a_code_line_of_invisible_characters_is_bounded_work() {
    let source = format!("```\n{}\n```\n", "\u{200b}".repeat(100_000));
    let mut bench = Bench::new(MarkupKind::Markdown, &source, 900.0, 300.0);
    for _ in 0..60 {
        bench.frame(Vec::new());
        assert!(bench.view.stats().text_laid_out <= FRAME_TEXT);
        assert!(bench.last.texts.len() <= 80, "{}", bench.last.texts.len());
    }
}

#[test]
fn a_selection_reaches_text_that_is_scrolled_away_and_skips_what_is_hidden() {
    let source = format!(
        "Start here.\n\n<details><summary>S</summary>\n\nhidden text\n\n</details>\n\n{}Very end.\n",
        fill(6_000, |i| format!("Line {i}.\n\n"))
    );
    let mut bench = Bench::markdown(&source);
    let from = at_text(&bench, "Start", false);
    bench.frame(vec![egui::Event::PointerMoved(from)]);
    bench.frame(vec![pointer_button(from, true)]);
    // Below the view, the drag scrolls on.
    for step in 0..600 {
        let at = Pos2::new(300.0, 820.0 + (step % 2) as f32);
        bench.frame(vec![egui::Event::PointerMoved(at)]);
    }
    let at = at_text(&bench, "end.", true);
    bench.frame(vec![egui::Event::PointerMoved(at)]);
    bench.frame(vec![pointer_button(at, false)]);
    let text = bench.copy().expect("a selection");
    assert!(
        text.starts_with("Start here.\n\nS\n\nLine 0.\n\nLine 1."),
        "{text}"
    );
    assert!(text.ends_with("Very end."), "{text}");
    assert!(!text.contains("hidden text"));
    assert_eq!(
        text.matches("Line ").count(),
        source.matches("Line ").count()
    );
}

#[test]
fn selecting_does_not_activate_links_and_links_still_work() {
    let mut bench = Bench::markdown("Before [the link](https://example.com/) after.\n");
    let from = at_text(&bench, "the link", false);
    let to = at_text(&bench, "after", true);
    bench.drag(from, to);
    assert_eq!(bench.link, None, "a drag from a link selects");
    assert!(bench.view.selected_text().unwrap().starts_with("the link"));
    let at = link_rect(&bench, "https://example.com/").center();
    bench.click_at(at);
    assert!(bench.link.is_some());
    assert_eq!(bench.view.selected_text(), None);
    bench.frame(Vec::new());
    let mut bench = Bench::markdown("Before [the link](https://example.com/) after.\n");
    bench.drag(Pos2::new(60.0, 25.0), Pos2::new(200.0, 25.0));
    bench.key(Key::Tab);
    assert!(!bench.view.focused_rects().is_empty(), "Tab reaches it");
}

#[test]
fn a_paragraph_cut_into_rows_is_copied_whole() {
    let words = fill(20_000, |i| format!("w{i} "));
    let mut bench = Bench::new(MarkupKind::Markdown, words.trim_end(), 900.0, 5000.0);
    for _ in 0..8 {
        bench.frame(Vec::new());
    }
    let from = at_text(&bench, "w0 ", false);
    let last = bench
        .last
        .texts
        .iter()
        .max_by(|a, b| a.rect.bottom().total_cmp(&b.rect.bottom()))
        .unwrap()
        .rect
        .right_bottom();
    bench.drag(from, last + egui::vec2(10.0, 10.0));
    assert_eq!(bench.copy().as_deref(), Some(words.trim_end()));
}

// ── The file view: toggle, labels, unsaved edits and mode reset ─────────────

struct Pane {
    harness: PaneHarness,
    root: PathBuf,
    _temp: tempfile::TempDir,
}

fn pane(files: &[(&str, &[u8])]) -> Pane {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "work", files);
    let harness = PaneHarness::new(&root, 1280.0, 800.0);
    Pane {
        harness,
        root,
        _temp: temp,
    }
}

fn header_label(pane: &mut Pane) -> String {
    pane.harness.settle();
    let output = pane.harness.render();
    let text = file_view_harness::output_text(&output);
    for label in ["EDITOR", "PREVIEW", "DIFF"] {
        if text.lines().any(|line| line == label) {
            return label.to_owned();
        }
    }
    panic!("no header label in {text:?}")
}

fn settle_rendered(pane: &mut Pane) {
    pane.harness.pump_until(|harness| {
        harness.pane.rendered_view().is_some_and(|view| {
            view.document()
                .is_some_and(|d| d.is_current(view.current_key()))
        })
    });
    pane.harness.settle();
}

fn painted_text(pane: &mut Pane) -> String {
    let output = pane.harness.render();
    file_view_harness::output_text(&output)
}

#[test]
fn markdown_opens_rendered_with_a_toggle_and_the_source_edits_follow() {
    let mut pane = pane(&[("notes.md", b"# Notes\n\nSome text.\n")]);
    pane.harness.open(&pane.root.join("notes.md"));
    settle_rendered(&mut pane);
    assert_eq!(pane.harness.pane.doc_mode(), Some(DocMode::Rendered));
    assert_eq!(header_label(&mut pane), "PREVIEW");
    let text = painted_text(&mut pane);
    assert!(
        text.contains("Rendered") && text.contains("Source"),
        "{text}"
    );
    assert!(text.contains("Notes"));

    // Switch to Source, add a heading without saving, and switch back.
    pane.harness.pane.set_doc_mode(DocMode::Source);
    pane.harness.settle();
    assert_eq!(header_label(&mut pane), "EDITOR");
    pane.harness.focus_editor();
    pane.harness.type_text("## Added heading\n");
    pane.harness.settle();
    assert!(pane.harness.pane.has_unsaved_edits());
    assert!(
        pane.harness
            .ctx
            .read_response(pane.harness.action_id(PreviewAction::Save))
            .is_some(),
        "Save is available in Source"
    );
    pane.harness.pane.set_doc_mode(DocMode::Rendered);
    settle_rendered(&mut pane);
    assert_eq!(header_label(&mut pane), "PREVIEW", "Rendered is a preview");
    let rendered = painted_text(&mut pane);
    assert!(rendered.contains("Added heading"), "{rendered}");
    assert!(
        pane.harness
            .ctx
            .read_response(pane.harness.action_id(PreviewAction::Save))
            .is_some(),
        "Save is available in Rendered"
    );
    assert!(pane.harness.pane.has_unsaved_edits());
    assert_eq!(
        fs::read_to_string(pane.root.join("notes.md")).unwrap(),
        "# Notes\n\nSome text.\n",
        "the file is unchanged until saved"
    );
    // Cmd/Ctrl+S saves from the rendered mode too.
    pane.harness.pane.focus_preview();
    pane.harness.settle();
    pane.harness.save_shortcut();
    pane.harness.wait_saved();
    assert!(fs::read_to_string(pane.root.join("notes.md"))
        .unwrap()
        .contains("Added heading"));
    assert!(!pane.harness.pane.has_unsaved_edits());
}

#[test]
fn unsaved_markdown_edits_are_protected_while_rendered() {
    let mut pane = pane(&[("a.md", b"# A\n"), ("b.md", b"# B\n")]);
    pane.harness.open(&pane.root.join("a.md"));
    settle_rendered(&mut pane);
    pane.harness.pane.set_doc_mode(DocMode::Source);
    pane.harness.settle();
    pane.harness.focus_editor();
    pane.harness.type_text("more ");
    pane.harness.settle();
    pane.harness.pane.set_doc_mode(DocMode::Rendered);
    settle_rendered(&mut pane);
    // Closing the file view asks first.
    pane.harness.click_action(PreviewAction::Close);
    pane.harness.settle();
    assert!(pane.harness.pane.prompt_view().is_some(), "close asks");
    pane.harness
        .pane
        .answer_prompt(made_app::unsaved::Choice::Cancel);
    pane.harness.settle();
    assert!(pane.harness.pane.prompt_view().is_none());
    // Selecting another file asks first.
    pane.harness.pane.open_preview(pane.root.join("b.md"));
    pane.harness.settle();
    assert!(pane.harness.pane.prompt_view().is_some(), "select asks");
    assert!(
        pane.harness.pane.has_unsaved_edits(),
        "nothing was discarded"
    );
}

#[test]
fn the_mode_resets_to_rendered_for_each_opened_file() {
    let mut pane = pane(&[("a.md", b"# A\n"), ("b.md", b"# B\n")]);
    pane.harness.open(&pane.root.join("a.md"));
    pane.harness.pane.set_doc_mode(DocMode::Source);
    pane.harness.settle();
    assert_eq!(pane.harness.pane.doc_mode(), Some(DocMode::Source));
    pane.harness.open(&pane.root.join("b.md"));
    assert_eq!(pane.harness.pane.doc_mode(), Some(DocMode::Rendered));
}

#[test]
fn a_conflicted_markdown_file_opens_in_source_and_can_switch_to_rendered() {
    let mut pane = pane(&[(
        "README.md",
        b"<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> topic\n",
    )]);
    pane.harness
        .pane
        .open_conflicted_preview(pane.root.join("README.md"));
    pane.harness.pump_until(|harness| {
        harness.pane.preview_document().is_some() && !harness.pane.preview_loading()
    });
    pane.harness.settle();
    assert_eq!(pane.harness.pane.doc_mode(), Some(DocMode::Source));
    assert_eq!(header_label(&mut pane), "EDITOR");
    assert!(painted_text(&mut pane).contains("<<<<<<< HEAD"));
    pane.harness.pane.set_doc_mode(DocMode::Rendered);
    settle_rendered(&mut pane);
    assert_eq!(header_label(&mut pane), "PREVIEW");
}

#[test]
fn only_markdown_and_html_files_get_the_rendered_toggle() {
    let mut pane = pane(&[
        ("code.rs", b"fn main() {}\n"),
        ("page.html", b"<h1>Title</h1>\n"),
    ]);
    pane.harness.open(&pane.root.join("code.rs"));
    assert_eq!(pane.harness.pane.doc_mode(), None);
    assert_eq!(header_label(&mut pane), "EDITOR");
    pane.harness.open(&pane.root.join("page.html"));
    settle_rendered(&mut pane);
    assert_eq!(pane.harness.pane.doc_mode(), Some(DocMode::Rendered));
    assert!(painted_text(&mut pane).contains("Title"));
    assert_eq!(header_label(&mut pane), "PREVIEW");
    // Source shows the HTML text.
    pane.harness.pane.set_doc_mode(DocMode::Source);
    pane.harness.settle();
    assert!(painted_text(&mut pane).contains("<h1>"));
}

#[test]
fn oversized_and_binary_markdown_keep_their_safe_states() {
    let big = vec![b'a'; 3 * 1024 * 1024];
    let mut pane = pane(&[("big.md", &big), ("bin.md", &[0, 159, 146, 150, 0, 1])]);
    pane.harness.open(&pane.root.join("big.md"));
    pane.harness.settle();
    assert_eq!(
        pane.harness.pane.doc_mode(),
        None,
        "no toggle for a message"
    );
    assert_eq!(header_label(&mut pane), "PREVIEW");
    pane.harness.open(&pane.root.join("bin.md"));
    pane.harness.settle();
    assert_eq!(pane.harness.pane.doc_mode(), None);
}

#[test]
fn relative_links_open_files_and_reveal_folders_under_the_root_guard() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "work",
        &[
            (
                "docs/guide.md",
                b"[up](../README.md) [api](api.md#errors) [images](images/) [out](../../outside.md) [gone](missing.md)\n",
            ),
            ("README.md", b"# Readme\n"),
            ("docs/api.md", b"# API\n\n## Errors\n\ntext\n"),
            ("docs/images/pic.txt", b"x"),
        ],
    );
    let before = snapshot(&root);
    let mut harness = PaneHarness::new(&root, 1280.0, 800.0);
    harness.open(&root.join("docs/guide.md"));
    harness.pump_until(|harness| {
        harness
            .pane
            .rendered_view()
            .is_some_and(|view| !view.hits().is_empty())
    });
    let rect = |harness: &PaneHarness, raw: &str| {
        harness
            .pane
            .rendered_view()
            .unwrap()
            .hits()
            .iter()
            .find(|hit| &*hit.raw == raw)
            .unwrap_or_else(|| panic!("link {raw}"))
            .rect
    };
    let click = |harness: &mut PaneHarness, raw: &str| {
        let at = rect(harness, raw).center();
        harness.frame(vec![egui::Event::PointerMoved(at)]);
        harness.frame(vec![pointer_button(at, true)]);
        harness.frame(vec![pointer_button(at, false)]);
        harness.pump_until(|harness| !harness.pane.link_pending());
        harness.settle();
    };
    // Outside the root, missing: a notice and nothing opens.
    click(&mut harness, "../../outside.md");
    assert_eq!(
        harness
            .pane
            .preview_path()
            .and_then(|p| p.file_name())
            .unwrap(),
        "guide.md"
    );
    assert!(
        harness.pane.take_link_notice().is_some(),
        "outside the root"
    );
    click(&mut harness, "missing.md");
    assert!(harness.pane.take_link_notice().is_some(), "missing");
    // A folder is selected and revealed, not opened.
    click(&mut harness, "images/");
    assert_eq!(
        harness.pane.selected_path().unwrap(),
        root.join("docs/images")
    );
    assert_eq!(
        harness
            .pane
            .preview_path()
            .and_then(|p| p.file_name())
            .unwrap(),
        "guide.md"
    );
    // A file opens in the file view.
    click(&mut harness, "../README.md");
    harness.pump_until(|harness| {
        harness
            .pane
            .preview_path()
            .and_then(|p| p.file_name())
            .is_some_and(|name| name == "README.md")
    });
    assert!(harness.pane.take_link_notice().is_none());
    assert_eq!(
        snapshot(&root),
        before,
        "reading and following links writes nothing"
    );
}

#[test]
fn a_relative_link_from_a_document_with_unsaved_edits_asks_first() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "work",
        &[("a.md", b"[b](b.md)\n"), ("b.md", b"# B\n")],
    );
    let mut harness = PaneHarness::new(&root, 1280.0, 800.0);
    harness.open(&root.join("a.md"));
    harness.pane.set_doc_mode(DocMode::Source);
    harness.settle();
    harness.focus_editor();
    harness.type_text("edit ");
    harness.settle();
    harness.pane.set_doc_mode(DocMode::Rendered);
    harness.pump_until(|harness| {
        harness
            .pane
            .rendered_view()
            .is_some_and(|view| view.hits().iter().any(|hit| &*hit.raw == "b.md"))
    });
    let at = harness
        .pane
        .rendered_view()
        .unwrap()
        .hits()
        .iter()
        .find(|hit| &*hit.raw == "b.md")
        .unwrap()
        .rect
        .center();
    harness.frame(vec![egui::Event::PointerMoved(at)]);
    harness.frame(vec![pointer_button(at, true)]);
    harness.frame(vec![pointer_button(at, false)]);
    harness.pump_until(|harness| !harness.pane.link_pending());
    harness.settle();
    assert!(
        harness.pane.prompt_view().is_some(),
        "Save, Don't Save, Cancel"
    );
    harness
        .pane
        .answer_prompt(made_app::unsaved::Choice::Cancel);
    harness.settle();
    assert!(harness.pane.has_unsaved_edits(), "Cancel keeps the edits");
    assert_eq!(
        harness
            .pane
            .preview_path()
            .and_then(|p| p.file_name())
            .unwrap(),
        "a.md"
    );
}

#[test]
fn web_links_reach_the_pane_only_as_a_pending_request() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "work",
        &[("a.md", b"[docs](https://example.com/docs)\n")],
    );
    let mut harness = PaneHarness::new(&root, 1280.0, 800.0);
    harness.open(&root.join("a.md"));
    harness.pump_until(|harness| {
        harness
            .pane
            .rendered_view()
            .is_some_and(|view| !view.hits().is_empty())
    });
    let at = harness.pane.rendered_view().unwrap().hits()[0]
        .rect
        .center();
    harness.frame(vec![egui::Event::PointerMoved(at)]);
    harness.frame(vec![pointer_button(at, true)]);
    harness.frame(vec![pointer_button(at, false)]);
    assert_eq!(
        harness.pane.take_web_link_request().as_deref(),
        Some("https://example.com/docs")
    );
    assert_eq!(harness.pane.take_web_link_request(), None);
}

#[test]
fn escape_in_the_rendered_view_moves_focus_to_the_file_view_card() {
    let mut pane = pane(&[("a.md", b"# Title\n\n[x](https://example.com/)\n")]);
    pane.harness.open(&pane.root.join("a.md"));
    settle_rendered(&mut pane);
    let view_id = pane.harness.pane.rendered_view().unwrap().focus_id();
    pane.harness
        .ctx
        .memory_mut(|memory| memory.request_focus(view_id));
    pane.harness.settle();
    assert!(pane.harness.ctx.memory(|memory| memory.has_focus(view_id)));
    pane.harness.key(Key::Escape, Modifiers::NONE);
    pane.harness.settle();
    let card = pane.harness.pane.preview_focus_id();
    assert!(pane.harness.ctx.memory(|memory| memory.has_focus(card)));
    assert_eq!(pane.harness.closes, 0, "the view stays open");
}

#[test]
fn the_unused_preview_kind_import_documents_text_only_rendering() {
    // Rendering applies to text previews only; the other kinds are messages.
    assert!(PreviewKind::Text.is_text());
    assert!(!PreviewKind::Binary.is_text());
}

// ── The document-origin link card, in the whole app ─────────────────────────

fn copied(output: &egui::FullOutput) -> Option<String> {
    output
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
}

#[test]
fn a_document_link_card_is_centered_over_the_file_view_and_keyboard_operable() {
    if isolated("a_document_link_card_is_centered_over_the_file_view_and_keyboard_operable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "ws",
        &[(
            "README.md",
            b"# Docs\n\nSee [the docs](https://example.com/docs).\n",
        )],
    );
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.open_row(id, 0);
    app.pump_until(|app| {
        app.explorer(id)
            .rendered_view()
            .is_some_and(|view| !view.hits().is_empty())
    });
    // The rendered view is not an editor: typing into it changes nothing, and
    // the terminal behind the file view keeps running.
    let view = app.explorer(id).rendered_view().unwrap().focus_id();
    app.focus(view);
    app.type_text("zzz");
    assert_eq!(
        app.explorer(id).editor_text(),
        Some("# Docs\n\nSee [the docs](https://example.com/docs).\n")
    );
    let output_before = app.workbench(id).terminal().unwrap().output_bytes();
    app.shell(id, "echo behind-the-rendered-view");
    app.pump_until(|app| app.workbench(id).terminal().unwrap().output_bytes() > output_before);
    let activate = |app: &mut AppHarness| {
        let at = app.explorer(id).rendered_view().unwrap().hits()[0]
            .rect
            .center();
        app.render_events(vec![egui::Event::PointerMoved(at)]);
        app.render_events(vec![pointer_button(at, true)]);
        app.render_events(vec![pointer_button(at, false)]);
        app.settle()
    };
    assert!(app.workbench(id).document_url_card().is_none());
    let shown = activate(&mut app);
    // No browser opened: the card waits, centered over the file view.
    let card = app
        .workbench(id)
        .document_url_card()
        .expect("a card")
        .clone();
    assert_eq!(card.url.host(), "example.com");
    assert!(card.origin == made_app::url_open::UrlOrigin::Local);
    let text = file_view_harness::output_text(&shown);
    assert!(text.contains("Open link in browser?") && text.contains("example.com"));
    let title = Painted::of(&shown)
        .texts
        .iter()
        .find(|item| item.text.contains("Open link in browser?"))
        .expect("title")
        .rect;
    // The dialog, the smallest bordered box around its title, is centered on
    // the file view card, which is not centered in the window.
    let dialog = Painted::of(&shown)
        .rects
        .iter()
        .filter(|item| item.stroked && item.fill == theme::BG_CARD)
        .map(|item| item.rect)
        .filter(|rect| rect.contains_rect(title))
        .min_by(|a, b| a.area().total_cmp(&b.area()))
        .expect("the dialog");
    let file_view = app.response(app.explorer(id).preview_focus_id()).rect;
    assert!(
        dialog.center().distance(file_view.center()) <= 1.5,
        "{dialog:?} is centered over {file_view:?}"
    );
    assert!((file_view.center().x - 640.0).abs() > 20.0, "{file_view:?}");
    assert!(dialog.width() < file_view.width());
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Dismiss),
        "Dismiss is focused first"
    );
    // Tab and Shift+Tab move between the actions.
    app.key(Key::Tab, Modifiers::NONE);
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Copy)
    );
    app.key(Key::Tab, Modifiers::NONE);
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Open)
    );
    // Enter on Open does nothing before the card is armed.
    app.key(Key::Enter, Modifiers::NONE);
    assert!(app.workbench(id).document_url_card().is_some());
    app.key(Key::Tab, Modifiers::SHIFT);
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Copy)
    );
    // Copy waits for the same delay, then Enter copies and removes the card.
    std::thread::sleep(Duration::from_millis(500));
    app.settle();
    let mut copied_text = None;
    for pressed in [true, false] {
        let output = app.render_events(vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        copied_text = copied_text.or(copied(&output));
    }
    assert_eq!(copied_text.as_deref(), Some("https://example.com/docs"));
    assert!(app.workbench(id).document_url_card().is_none());
    // Escape dismisses a second request and nothing is opened; the file view
    // card gets the keyboard back.
    activate(&mut app);
    assert!(app.workbench(id).document_url_card().is_some());
    app.key(Key::Escape, Modifiers::NONE);
    app.settle();
    assert!(app.workbench(id).document_url_card().is_none());
    let card_focus = app.explorer(id).preview_focus_id();
    assert!(app.ctx.memory(|memory| memory.has_focus(card_focus)));
    // Closing the file view removes a pending card without acting on it.
    activate(&mut app);
    assert!(app.workbench(id).document_url_card().is_some());
    app.workbench_mut(id).close_preview();
    assert!(app.workbench(id).document_url_card().is_none());
}

/// An app whose file view shows `source`, rendered, as `README.md`, beside an
/// `other.txt`.
fn app_with_readme(temp: &Path, source: &str) -> (AppHarness, made_app::app::WorkspaceId) {
    let root = workspace(
        temp,
        "ws",
        &[
            ("README.md", source.as_bytes()),
            ("folder/inside.txt", b"x\n"),
            ("other.txt", b"other\n"),
        ],
    );
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.pump_until(|app| {
        app.ctx
            .read_response(app.explorer(id).row_widget_id(2))
            .is_some()
    });
    app.open_row(id, 2);
    app.pump_until(|app| {
        app.explorer(id)
            .rendered_view()
            .is_some_and(|view| !view.hits().is_empty())
    });
    (app, id)
}

fn click_link(app: &mut AppHarness, id: made_app::app::WorkspaceId, raw: &str) {
    let at = app
        .explorer(id)
        .rendered_view()
        .unwrap()
        .hits()
        .iter()
        .find(|hit| &*hit.raw == raw)
        .unwrap_or_else(|| panic!("link {raw}"))
        .rect
        .center();
    app.render_events(vec![egui::Event::PointerMoved(at)]);
    app.render_events(vec![pointer_button(at, true)]);
    app.render_events(vec![pointer_button(at, false)]);
    app.settle();
}

fn card_keys(app: &AppHarness, id: made_app::app::WorkspaceId) -> egui::Id {
    let pane = format!("{}#document", app.workbench(id).pane_id());
    made_app::ui::url_card_action_id(&pane, "keys")
}

const WEB_README: &str = "# Docs\n\nSee [the docs](https://example.com/docs).\n";

#[test]
fn a_document_link_card_takes_focus_once_and_yields_to_whatever_takes_it() {
    if isolated("a_document_link_card_takes_focus_once_and_yields_to_whatever_takes_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), WEB_README);
    click_link(&mut app, id, "https://example.com/docs");
    let keys = card_keys(&app, id);
    assert!(
        app.ctx.memory(|memory| memory.has_focus(keys)),
        "it appears"
    );
    // Something else takes focus: the card neither takes it back nor acts.
    let tree = app.explorer(id).tree_focus_id();
    app.focus(tree);
    assert!(app.ctx.memory(|memory| memory.has_focus(tree)), "kept");
    app.key(Key::Escape, Modifiers::NONE);
    assert!(
        app.workbench(id).document_url_card().is_some(),
        "Escape in the tree is not for the card"
    );
    // A press on it gives it the keyboard again.
    let at = app
        .response(app.explorer(id).preview_focus_id())
        .rect
        .left_bottom()
        + egui::vec2(30.0, -30.0);
    app.render_events(vec![egui::Event::PointerMoved(at)]);
    app.render_events(vec![pointer_button(at, true)]);
    app.render_events(vec![pointer_button(at, false)]);
    app.settle();
    assert!(app.ctx.memory(|memory| memory.has_focus(keys)));
    app.key(Key::Escape, Modifiers::NONE);
    assert!(app.workbench(id).document_url_card().is_none());
}

#[test]
fn tab_from_anywhere_in_the_pane_reaches_the_link_card_and_escape_leaves_it() {
    if isolated("tab_from_anywhere_in_the_pane_reaches_the_link_card_and_escape_leaves_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), WEB_README);
    let keys = card_keys(&app, id);
    let view = app.explorer(id).rendered_view().unwrap().focus_id();
    let tree = app.explorer(id).tree_focus_id();
    let card = app.explorer(id).preview_focus_id();
    for from in [view, tree, card] {
        for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
            click_link(&mut app, id, "https://example.com/docs");
            app.focus(from);
            assert!(!app.ctx.memory(|memory| memory.has_focus(keys)), "left");
            app.key(Key::Tab, modifiers);
            app.settle();
            assert!(
                app.ctx.memory(|memory| memory.has_focus(keys)),
                "one Tab reaches the card"
            );
            assert_eq!(
                app.workbench(id).document_card_focus(),
                Some(UrlCardAction::Dismiss)
            );
            app.key(Key::Escape, Modifiers::NONE);
            app.settle();
            assert!(app.workbench(id).document_url_card().is_none());
        }
    }
    // Focus on what the card covers is no trap: Escape dismisses the card.
    for from in [view, card] {
        click_link(&mut app, id, "https://example.com/docs");
        app.focus(from);
        app.key(Key::Escape, Modifiers::NONE);
        app.settle();
        assert!(app.workbench(id).document_url_card().is_none());
        assert!(app.ctx.memory(|memory| memory.has_focus(card)));
    }
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview,
        "the file view stays"
    );
}

/// Opens the source of the README, edits it and goes back to its rendering.
fn edit_readme(app: &mut AppHarness, id: made_app::app::WorkspaceId) {
    let explorer = |app: &mut AppHarness, mode| {
        app.workbench_mut(id)
            .explorer_mut()
            .expect("explorer")
            .set_doc_mode(mode);
        app.settle();
    };
    explorer(app, DocMode::Source);
    let editor = app.explorer(id).editor_id();
    app.focus(editor);
    app.type_text("x");
    app.settle();
    explorer(app, DocMode::Rendered);
    app.pump_until(|app| {
        app.explorer(id).rendered_view().is_some_and(|view| {
            !view.hits().is_empty()
                && view
                    .document()
                    .is_some_and(|d| d.is_current(view.current_key()))
        })
    });
    assert!(app.explorer(id).has_unsaved_edits());
}

#[test]
fn a_document_link_card_yields_to_the_unsaved_prompt_and_the_quit_prompt() {
    if isolated("a_document_link_card_yields_to_the_unsaved_prompt_and_the_quit_prompt") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), WEB_README);
    edit_readme(&mut app, id);
    click_link(&mut app, id, "https://example.com/docs");
    assert!(app.workbench(id).document_url_card().is_some());
    // The unsaved prompt, asked by opening another file from the tree.
    let row = app.explorer(id).row_widget_id(1);
    app.click(row);
    let shown = file_view_harness::output_text(&app.settle());
    assert!(shown.contains("Save changes to README.md?"), "{shown}");
    assert!(
        !shown.contains("Open link in browser?"),
        "one dialog: {shown}"
    );
    let pane = app.workbench(id).pane_id().to_owned();
    let save = made_app::ui::file_prompt_action_id(&pane, "save");
    assert!(
        app.ctx.memory(|memory| memory.has_focus(save)),
        "it has focus"
    );
    app.key(Key::Escape, Modifiers::NONE);
    app.settle();
    assert!(
        app.explorer(id).prompt_view().is_none(),
        "Escape cancels it"
    );
    // The card is back, focused, and armed anew.
    let keys = card_keys(&app, id);
    assert!(app.workbench(id).document_url_card().is_some());
    assert!(app.ctx.memory(|memory| memory.has_focus(keys)));
    // The quit prompt is over everything and keeps its focus and keys.
    app.time += 1.0 / 60.0;
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0))),
        time: Some(app.time),
        ..Default::default()
    };
    raw.viewports.insert(
        egui::ViewportId::ROOT,
        egui::ViewportInfo {
            events: vec![egui::ViewportEvent::Close],
            ..Default::default()
        },
    );
    let mut output = app.ctx.run_ui(raw, |ui| {
        app.model.logic(ui.ctx());
        app.model.ui(ui);
    });
    output.textures_delta.clear();
    app.settle();
    assert!(app.model.quit_prompt_open());
    let save_all = made_app::ui::quit_prompt_action_id("save-all");
    assert!(app.ctx.memory(|memory| memory.has_focus(save_all)));
    app.key(Key::Tab, Modifiers::NONE);
    app.settle();
    assert!(!app.ctx.memory(|memory| memory.has_focus(keys)));
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Dismiss),
        "Tab moves in the prompt, not in the card"
    );
    app.key(Key::Escape, Modifiers::NONE);
    app.settle();
    assert!(!app.model.quit_prompt_open(), "Escape cancels the prompt");
    assert!(app.workbench(id).document_url_card().is_some());
    assert!(
        app.ctx.memory(|memory| memory.has_focus(keys)),
        "the card has the keyboard again"
    );
}

#[test]
fn a_document_link_card_goes_with_its_document() {
    if isolated("a_document_link_card_goes_with_its_document") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), WEB_README);
    click_link(&mut app, id, "https://example.com/docs");
    assert!(app.workbench(id).document_url_card().is_some());
    let row = app.explorer(id).row_widget_id(1);
    app.click(row);
    app.pump_until(|app| {
        app.explorer(id)
            .preview_path()
            .is_some_and(|path| path.ends_with("other.txt"))
    });
    app.settle();
    assert!(app.workbench(id).document_url_card().is_none());
    // A reload of the same document keeps it.
    app.open_row(id, 2);
    app.pump_until(|app| {
        app.explorer(id)
            .rendered_view()
            .is_some_and(|view| !view.hits().is_empty())
    });
    click_link(&mut app, id, "https://example.com/docs");
    let path = app.explorer(id).preview_path().unwrap().to_path_buf();
    app.workbench_mut(id)
        .explorer_mut()
        .unwrap()
        .open_preview(path);
    app.settle();
    assert!(app.workbench(id).document_url_card().is_some());
}

#[test]
fn a_held_enter_does_not_reach_the_document_link_card() {
    if isolated("a_held_enter_does_not_reach_the_document_link_card") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), WEB_README);
    let view = app.explorer(id).rendered_view().unwrap().focus_id();
    app.focus(view);
    app.key(Key::Tab, Modifiers::NONE);
    let enter = |repeat: bool| egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat,
        modifiers: Modifiers::NONE,
    };
    app.render_events(vec![enter(false)]);
    for _ in 0..8 {
        app.render_events(vec![enter(true)]);
    }
    assert!(
        app.workbench(id).document_url_card().is_some(),
        "the key that opened it does not dismiss it"
    );
    app.render_events(vec![egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    app.render_events(vec![enter(false)]);
    assert!(
        app.workbench(id).document_url_card().is_none(),
        "pressed anew, it is Dismiss"
    );
}

#[test]
fn a_refused_web_link_says_why() {
    if isolated("a_refused_web_link_says_why") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(
        temp.path(),
        "[a](https://example.com/\u{fc}ber) [b](https://u:p@example.com/) [c](https://ex\u{e4}mple.com/)\n",
    );
    for (raw, needle) in [
        ("https://example.com/\u{fc}ber", "ASCII"),
        ("https://ex\u{e4}mple.com/", "ASCII"),
        ("https://u:p@example.com/", "user name"),
    ] {
        click_link(&mut app, id, raw);
        assert!(app.workbench(id).document_url_card().is_none());
        let notice = app.workbench(id).notice().expect("a notice").to_owned();
        assert!(notice.contains(needle), "{raw}: {notice}");
        assert!(!notice.contains("example.com"), "no URL in it: {notice}");
    }
}

#[test]
fn a_folder_link_shows_a_hidden_explorer() {
    if isolated("a_folder_link_shows_a_hidden_explorer") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), "[folder](folder/)\n");
    app.workbench_mut(id).set_explorer_visible(false);
    app.settle();
    app.settle();
    click_link(&mut app, id, "folder/");
    app.pump_until(|app| !app.explorer(id).link_pending());
    app.settle();
    assert!(app.workbench(id).explorer_visible(), "the explorer shows");
    assert!(app
        .explorer(id)
        .selected_path()
        .is_some_and(|path| path.ends_with("folder")));
    // Nothing of it reached the terminal, and the file view stays.
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview
    );
}

#[test]
fn a_cancelled_open_leaves_nothing_behind() {
    let temp = tempfile::tempdir().unwrap();
    let mut filler = String::from("# Top\n\n");
    for index in 0..80 {
        filler.push_str(&format!("Line {index}.\n\n"));
    }
    filler.push_str("## Deep\n\nend\n\n");
    for index in 0..80 {
        filler.push_str(&format!("After {index}.\n\n"));
    }
    let root = workspace(
        temp.path(),
        "work",
        &[("a.md", b"[b](b.md#deep)\n"), ("b.md", filler.as_bytes())],
    );
    let mut harness = PaneHarness::new(&root, 1280.0, 800.0);
    let dirty = |harness: &mut PaneHarness| {
        harness.open(&root.join("a.md"));
        harness.pane.set_doc_mode(DocMode::Source);
        harness.settle();
        harness.focus_editor();
        harness.type_text("edit ");
        harness.settle();
        harness.pane.set_doc_mode(DocMode::Rendered);
        harness.pump_until(|harness| {
            harness
                .pane
                .rendered_view()
                .is_some_and(|view| view.hits().iter().any(|hit| &*hit.raw == "b.md#deep"))
        });
    };
    dirty(&mut harness);
    // Cancelled: the conflicted open, then the link with a fragment.
    harness.pane.open_conflicted_preview(root.join("b.md"));
    harness.settle();
    harness
        .pane
        .answer_prompt(made_app::unsaved::Choice::Cancel);
    let at = harness
        .pane
        .rendered_view()
        .unwrap()
        .hits()
        .iter()
        .find(|hit| &*hit.raw == "b.md#deep")
        .unwrap()
        .rect
        .center();
    harness.frame(vec![egui::Event::PointerMoved(at)]);
    harness.frame(vec![pointer_button(at, true)]);
    harness.frame(vec![pointer_button(at, false)]);
    harness.pump_until(|harness| harness.pane.prompt_view().is_some());
    harness
        .pane
        .answer_prompt(made_app::unsaved::Choice::Cancel);
    harness.settle();
    // The file opened later shows rendered, from its top.
    harness.pane.open_preview(root.join("b.md"));
    harness.settle();
    harness
        .pane
        .answer_prompt(made_app::unsaved::Choice::DontSave);
    harness.pump_until(|harness| {
        harness
            .pane
            .preview_path()
            .is_some_and(|path| path.ends_with("b.md"))
            && harness.pane.rendered_view().is_some_and(|view| {
                view.document()
                    .is_some_and(|d| d.is_current(view.current_key()))
            })
    });
    for _ in 0..4 {
        harness.render();
    }
    assert_eq!(harness.pane.doc_mode(), Some(DocMode::Rendered));
    assert_eq!(harness.pane.rendered_view().unwrap().scroll_offset(), 0.0);
    // Not cancelled, the fragment is followed.
    harness.open(&root.join("a.md"));
    harness.pump_until(|harness| {
        harness
            .pane
            .rendered_view()
            .is_some_and(|view| !view.hits().is_empty())
    });
    let at = harness.pane.rendered_view().unwrap().hits()[0]
        .rect
        .center();
    harness.frame(vec![egui::Event::PointerMoved(at)]);
    harness.frame(vec![pointer_button(at, true)]);
    harness.frame(vec![pointer_button(at, false)]);
    harness.pump_until(|harness| {
        harness
            .pane
            .rendered_view()
            .is_some_and(|view| view.scroll_offset() > 100.0)
    });
}

#[test]
fn a_relative_link_is_looked_up_away_from_the_frame() {
    let mut pane = pane(&[("a.md", b"[gone](missing.md)\n")]);
    pane.harness.open(&pane.root.join("a.md"));
    settle_rendered(&mut pane);
    let at = pane.harness.pane.rendered_view().unwrap().hits()[0]
        .rect
        .center();
    let frame = |pane: &mut Pane, events| pane.harness.frame(events);
    frame(&mut pane, vec![egui::Event::PointerMoved(at)]);
    frame(&mut pane, vec![pointer_button(at, true)]);
    frame(&mut pane, vec![pointer_button(at, false)]);
    // The frame that activated it only asked.
    assert!(pane.harness.pane.link_pending());
    assert_eq!(pane.harness.pane.take_link_notice(), None);
    pane.harness
        .pump_until(|harness| !harness.pane.link_pending());
    assert!(pane.harness.pane.take_link_notice().is_some());
    // An answer for a document that is gone is dropped.
    frame(&mut pane, vec![pointer_button(at, true)]);
    frame(&mut pane, vec![pointer_button(at, false)]);
    assert!(pane.harness.pane.link_pending());
    pane.harness.pane.clear_preview();
    pane.harness
        .pump_until(|harness| !harness.pane.link_pending());
    assert_eq!(pane.harness.pane.take_link_notice(), None);
}

/// A reload of the file, as a program that writes it causes, is no reason to
/// take the document away under a click.
#[test]
fn a_click_that_a_reload_of_the_file_falls_into_is_not_lost() {
    let text = b"[gone](missing.md)\n";
    let mut pane = pane(&[("a.md", text)]);
    let file = pane.root.join("a.md");
    pane.harness.open(&file);
    settle_rendered(&mut pane);
    // The change is seen when the system tells, however many frames that takes.
    pane.harness
        .ctx
        .options_mut(|options| options.input_options.max_click_duration = 3600.0);
    let hit = |pane: &Pane| pane.harness.pane.rendered_view().unwrap().hits()[0].rect;
    let before = hit(&pane);
    let at = before.center();
    // Where the reload begins: before the press, between press and release,
    // and while the link is looked up.
    for step in 0..3 {
        let reload = |pane: &mut Pane| {
            while_read_again(
                pane,
                || fs::write(&file, text).unwrap(),
                |pane, _, painted| {
                    // Every frame shows the document, in place, and not its
                    // source.
                    assert!(painted.has_text("gone") && !painted.has_text("[gone]"));
                    assert_eq!(hit(pane), before, "nothing moved");
                },
            );
        };
        pane.harness.frame(vec![egui::Event::PointerMoved(at)]);
        if step == 0 {
            reload(&mut pane);
        }
        pane.harness.frame(vec![pointer_button(at, true)]);
        if step == 1 {
            reload(&mut pane);
        }
        pane.harness.frame(vec![pointer_button(at, false)]);
        assert!(pane.harness.pane.link_pending(), "step {step}: it was lost");
        if step == 2 {
            reload(&mut pane);
        }
        pane.harness
            .pump_until(|harness| !harness.pane.link_pending());
        assert!(
            pane.harness.pane.take_link_notice().is_some(),
            "step {step}"
        );
        pane.harness
            .pump_until(|harness| !harness.pane.preview_loading());
        pane.harness.settle();
    }
}

/// Presses on what `before` shows at `raw`, replaces it with `after`, releases
/// there, and returns the link that opened and whether the summaries changed.
#[track_caller]
fn press_across(kind: MarkupKind, before: &str, after: &str, raw: &str) -> (Option<String>, bool) {
    // Where the document is replaced: in the frame of the release, in one
    // before it, or in that of the press, which is of what was shown.
    let mut outcomes = Vec::new();
    for at in 0..3 {
        let mut bench = Bench::new(kind, before, 900.0, 700.0);
        let open = |bench: &Bench| bench.last.has_text("inside");
        let was_open = open(&bench);
        let hits = bench.view.hits();
        let hit = hits.iter().find(|hit| &*hit.raw == raw);
        let pos = hit.unwrap_or_else(|| panic!("{raw}")).rect.center();
        bench.frame(vec![egui::Event::PointerMoved(pos)]);
        let replace = |bench: &mut Bench| {
            bench.view.set_source(after, RootGeneration::INITIAL);
            let deadline = Instant::now() + Duration::from_secs(20);
            // Parsed, and not taken by a frame yet.
            while bench.view.is_parsing() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
                bench.view.poll();
            }
        };
        if at == 2 {
            replace(&mut bench);
        }
        bench.frame(vec![pointer_button(pos, true)]);
        if at < 2 {
            replace(&mut bench);
        }
        if at == 1 {
            bench.frame(Vec::new());
        }
        bench.frame(vec![pointer_button(pos, false)]);
        bench.frame(Vec::new());
        bench.frame(Vec::new());
        let link = bench.link.take().map(|link| format!("{link:?}"));
        outcomes.push((link, open(&bench) != was_open));
    }
    assert!(
        outcomes.windows(2).all(|pair| pair[0] == pair[1]),
        "{outcomes:?}"
    );
    outcomes.remove(0)
}

#[test]
fn a_press_acts_only_on_what_it_was_on() {
    use MarkupKind::{Html, Markdown};
    let table = |link: &str| format!("| a | b |\n|---|---|\n| {link} | x |\n");
    let nothing = (None, false);
    // Another text and target, another target, and others above it.
    for (before, after) in [
        ("[alpha](one.md)\n", "[bravo](two.md)\n".to_owned()),
        ("[alpha](one.md)\n", "[alpha](two.md)\n".to_owned()),
        (
            "[alpha](one.md)\n",
            "[inserted](evil.md)\n\n[alpha](one.md)\n".to_owned(),
        ),
        (
            "[alpha](one.md)\n",
            "[alpha](https://evil.example/)\n".to_owned(),
        ),
        ("[alpha](one.md)\n", "words\n".to_owned()),
        (
            "[alpha](one.md)\n",
            "<details><summary>one.md</summary>inside</details>\n".to_owned(),
        ),
    ] {
        assert_eq!(
            press_across(Markdown, before, &after, "one.md"),
            nothing,
            "{after}"
        );
    }
    let before = table("[alpha](one.md)");
    for after in [
        table("[alpha](two.md)"),
        table("[inserted](evil.md)") + "| [alpha](one.md) | x |\n",
    ] {
        assert_eq!(
            press_across(Markdown, &before, &after, "one.md"),
            nothing,
            "{after}"
        );
    }
    // The same stays the same, also after a change elsewhere.
    for after in [
        "[alpha](one.md)\n",
        "[alpha](one.md)\n\nMore below.\n",
        "[alphas](one.md)\n",
    ] {
        let (link, _) = press_across(Markdown, "[alpha](one.md)\n", after, "one.md");
        assert!(link.is_some_and(|link| link.contains("one.md")), "{after}");
    }
    let (link, _) = press_across(
        Markdown,
        &before,
        &(before.clone() + "| y | z |\n"),
        "one.md",
    );
    assert!(link.is_some());
    // A summary.
    let summary = |text: &str| format!("<details><summary>{text}</summary>inside</details>");
    for (after, toggled) in [
        (summary("More"), true),
        (summary("More") + "<p>below</p>", true),
        (summary("Less"), false),
        (summary("Other") + &summary("More"), false),
        ("<p><a href=\"More\">More</a></p>".to_owned(), false),
    ] {
        let outcome = press_across(Html, &summary("More"), &after, "More");
        assert_eq!(outcome, (None, toggled), "{after}");
    }
    // A press on no link, and one on a link when the view takes none.
    let mut bench = Bench::markdown("words\n\n[alpha](one.md)\n");
    let to = link_rect(&bench, "one.md").center();
    let from = bench.text("words").rect.center();
    bench.frame(vec![egui::Event::PointerMoved(from)]);
    bench.frame(vec![pointer_button(from, true)]);
    bench.frame(vec![pointer_button(to, false)]);
    bench.frame(Vec::new());
    assert!(bench.link.is_none());
    bench.click_at(to);
    assert!(bench.link.take().is_some(), "and then a whole click works");
    // A press while something over the view owns it.
    bench.frame(vec![egui::Event::PointerMoved(to)]);
    bench.interactive = false;
    bench.frame(vec![pointer_button(to, true)]);
    bench.interactive = true;
    bench.frame(vec![pointer_button(to, false)]);
    bench.frame(Vec::new());
    assert!(bench.link.is_none());
    // After a replacement, what is shown now is what is pressed.
    bench
        .view
        .set_source("[bravo](two.md)\n", RootGeneration::INITIAL);
    bench.settle();
    bench.click_at(link_rect(&bench, "two.md").center());
    let link = format!("{:?}", bench.link.take());
    assert!(link.contains("two.md"), "{link}");
}

/// Frames up to one in which the file is being read again because of `write`,
/// each handed to `each` with whether it is. The file can be read within a
/// frame: it is written again until it was not.
fn while_read_again(
    pane: &mut Pane,
    write: impl Fn(),
    mut each: impl FnMut(&mut Pane, bool, &Painted),
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut written: Option<Instant> = None;
    loop {
        assert!(Instant::now() < deadline, "the change was not seen");
        if written.is_none_or(|at| at.elapsed() > Duration::from_millis(400)) {
            write();
            written = Some(Instant::now());
        }
        let painted = Painted::of(&pane.harness.render());
        let loading = pane.harness.pane.preview_loading();
        each(pane, loading, &painted);
        if loading {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// [`while_read_again`], and on until that is over.
fn through_a_reload(
    pane: &mut Pane,
    write: impl Fn(),
    mut each: impl FnMut(&mut Pane, bool, &Painted),
) {
    while_read_again(pane, write, &mut each);
    let deadline = Instant::now() + Duration::from_secs(20);
    while pane.harness.pane.preview_loading() {
        assert!(Instant::now() < deadline, "it is not read");
        let painted = Painted::of(&pane.harness.render());
        let loading = pane.harness.pane.preview_loading();
        each(pane, loading, &painted);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Every text a frame painted and where, in an order of its own.
fn painted_places(painted: &Painted) -> Vec<(String, Rect)> {
    let mut texts: Vec<(String, Rect)> = painted
        .texts
        .iter()
        .map(|item| (item.text.clone(), item.rect))
        .collect();
    texts.sort_by(|a, b| {
        let place = |rect: &Rect| (rect.top(), rect.left());
        place(&a.1)
            .partial_cmp(&place(&b.1))
            .unwrap()
            .then_with(|| a.0.cmp(&b.0))
    });
    texts
}

#[test]
fn nothing_flickers_while_a_shown_document_is_read_again() {
    let text = b"# Title\n\nSome text and a [link](b.md).\n";
    let mut pane = pane(&[("a.md", text)]);
    let file = pane.root.join("a.md");
    pane.harness.open(&file);
    settle_rendered(&mut pane);
    let before = painted_places(&Painted::of(&pane.harness.render()));
    for label in ["Rendered", "Source", "Title"] {
        assert!(before.iter().any(|(text, _)| text == label), "{label}");
    }
    let mut read = 0;
    for _ in 0..3 {
        let write = || fs::write(&file, text).unwrap();
        through_a_reload(&mut pane, write, |_, loading, painted| {
            read += usize::from(loading);
            assert_eq!(painted_places(painted), before);
        });
    }
    assert!(read >= 3, "it was read again");
    // The row with the toggle stays in the source too.
    pane.harness.pane.set_doc_mode(DocMode::Source);
    pane.harness.settle();
    let row = |painted: &Painted| -> Vec<(String, Rect)> {
        let of_row = |text: &str| matches!(text, "Rendered" | "Source") || text.contains("lines");
        let places = painted_places(painted).into_iter();
        places.filter(|(text, _)| of_row(text)).collect()
    };
    let shown = row(&Painted::of(&pane.harness.render()));
    assert!(shown.len() >= 3, "{shown:?}");
    let write = || fs::write(&file, text).unwrap();
    through_a_reload(&mut pane, write, |_, _, painted| {
        assert_eq!(row(painted), shown);
    });
}

#[test]
fn a_document_that_can_no_longer_be_shown_is_gone_with_the_read_that_says_so() {
    let text = b"# Title\n\nOld words.\n";
    let mut pane = pane(&[("a.md", text)]);
    let file = pane.root.join("a.md");
    pane.harness.open(&file);
    settle_rendered(&mut pane);
    let large = vec![b'a'; 3 * 1024 * 1024];
    let mut cases: Vec<(&str, Option<&[u8]>)> = vec![
        ("binary", Some(b"# Title\0\xff\x00 binary")),
        ("not text", Some(b"# Title \xff\xfe\xfd Old words.")),
        ("oversized", Some(&large)),
        ("missing", None),
    ];
    if cfg!(unix) {
        cases.push(("unreadable", Some(text)));
    }
    for (case, content) in cases {
        match content {
            Some(content) => fs::write(&file, content).unwrap(),
            None => fs::remove_file(&file).unwrap(),
        }
        #[cfg(unix)]
        if case == "unreadable" {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "{case}: it is still shown");
            let painted = Painted::of(&pane.harness.render());
            let pane = &pane.harness.pane;
            let kind = pane.preview_document().map(|document| document.kind);
            let shown = painted.has_text("Old words.");
            if !matches!(kind, Some(PreviewKind::Text)) {
                // The frame that knows is the first without it.
                assert!(!shown, "{case}: {kind:?}");
                assert!(pane.doc_mode().is_none(), "{case}");
                for label in ["Rendered", "Source", "Title"] {
                    assert!(!painted.texts.iter().any(|item| item.text == label));
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // And it comes back with the file.
        #[cfg(unix)]
        if case == "unreadable" {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fs::write(&file, text).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !Painted::of(&pane.harness.render()).has_text("Old words.") {
            assert!(Instant::now() < deadline, "{case}: it is not shown again");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn the_selection_and_the_place_survive_a_reload_that_changes_nothing_above() {
    let body: String = (0..120)
        .map(|at| format!("Paragraph {at} of it.\n\n"))
        .collect();
    let mut pane = pane(&[("a.md", body.as_bytes())]);
    let file = pane.root.join("a.md");
    pane.harness.open(&file);
    settle_rendered(&mut pane);
    let place = |pane: &Pane| pane.harness.pane.rendered_view().unwrap().scroll_offset();
    let selected = |pane: &Pane| pane.harness.pane.rendered_view().unwrap().selected_text();
    let wheel = |pane: &mut Pane, at: Pos2| {
        pane.harness.frame(vec![
            egui::Event::PointerMoved(at),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -900.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            },
        ]);
        for _ in 0..40 {
            pane.harness.render();
        }
    };
    let center = pane.harness.pane.rendered_view().unwrap().content_rect();
    wheel(&mut pane, center.center());
    assert!(place(&pane) > 200.0, "{}", place(&pane));
    // Where on the screen each of its paragraphs is.
    let on_screen = |pane: &mut Pane| {
        let places = painted_places(&Painted::of(&pane.harness.render())).into_iter();
        let paragraphs = places.filter(|(text, _)| text.starts_with("Paragraph"));
        paragraphs.collect::<Vec<_>>()
    };
    let where_it_is = on_screen(&mut pane);
    assert!(where_it_is.len() > 5);
    // Within a pixel: rows above the viewport may have an estimated height.
    let stays = |now: Vec<(String, Rect)>| {
        assert_eq!(now.len(), where_it_is.len());
        for ((text, rect), (was, at)) in now.iter().zip(&where_it_is) {
            assert_eq!(text, was);
            assert!(
                (rect.min - at.min).length() < 1.0,
                "{text}: {rect:?} {at:?}"
            );
        }
    };
    // Two paragraphs in the middle of what is shown.
    let painted = Painted::of(&pane.harness.render());
    let mut shown: Vec<&TextItem> = painted
        .texts
        .iter()
        .filter(|item| item.text.starts_with("Paragraph") && item.rect.top() > 200.0)
        .collect();
    shown.sort_by(|a, b| a.rect.top().total_cmp(&b.rect.top()));
    let (from, to) = (shown[2].rect.left_center(), shown[3].rect.right_center());
    let (from, to) = (from + egui::vec2(1.0, 0.0), to + egui::vec2(4.0, 0.0));
    pane.harness.frame(vec![egui::Event::PointerMoved(from)]);
    pane.harness.frame(vec![pointer_button(from, true)]);
    for step in 1..=6 {
        let at = from + (to - from) * (step as f32 / 6.0);
        pane.harness.frame(vec![egui::Event::PointerMoved(at)]);
    }
    pane.harness.frame(vec![pointer_button(to, false)]);
    let taken = selected(&pane).expect("a selection");
    assert_eq!(taken.lines().filter(|line| !line.is_empty()).count(), 2);
    let expect = |pane: &mut Pane, text: &str, kept: bool| {
        through_a_reload(pane, || fs::write(&file, text).unwrap(), |_, _, _| {});
        pane.harness.pump_until(|harness| {
            harness.pane.rendered_view().is_some_and(|view| {
                view.document()
                    .is_some_and(|document| document.is_current(view.current_key()))
            })
        });
        pane.harness.settle();
        assert_eq!(selected(pane).is_some(), kept);
        if kept {
            assert_eq!(selected(pane).as_deref(), Some(taken.as_str()));
        }
    };
    // The same text, and text with a change below.
    expect(&mut pane, &body, true);
    stays(on_screen(&mut pane));
    let below = format!("{body}More at its end.\n\n## And more\n");
    expect(&mut pane, &below, true);
    stays(on_screen(&mut pane));
    // A change in what is selected, or above it, ends the selection: it would
    // be of other text.
    let last = taken.lines().next_back().unwrap();
    assert_ne!(Some(last), taken.lines().next(), "a lower row of it");
    expect(&mut pane, &below.replace(last, "Something else."), false);
}

#[test]
fn the_header_actions_work_in_the_rendered_mode() {
    let mut pane = pane(&[("notes.md", b"# Notes\n")]);
    pane.harness.open(&pane.root.join("notes.md"));
    settle_rendered(&mut pane);
    pane.harness.advance(1.0);
    pane.harness.key(
        egui::Key::C,
        egui::Modifiers {
            command: true,
            shift: true,
            ..egui::Modifiers::NONE
        },
    );
    pane.harness.settle();
    let copied = pane.harness.copied_text().expect("the path is copied");
    assert!(copied.ends_with("notes.md"), "{copied}");
}

/// A press that brings the keyboard back to the link card starts it over on
/// Dismiss, so the Enter that follows opens nothing.
#[test]
fn a_press_that_brings_the_keyboard_back_to_the_link_card_starts_on_dismiss() {
    if isolated("a_press_that_brings_the_keyboard_back_to_the_link_card_starts_on_dismiss") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), WEB_README);
    click_link(&mut app, id, "https://example.com/docs");
    let keys = card_keys(&app, id);
    app.key(Key::Tab, Modifiers::NONE);
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Copy)
    );
    let tree = app.explorer(id).tree_focus_id();
    app.focus(tree);
    let at = app
        .response(app.explorer(id).preview_focus_id())
        .rect
        .left_bottom()
        + egui::vec2(30.0, -30.0);
    app.render_events(vec![egui::Event::PointerMoved(at)]);
    app.render_events(vec![pointer_button(at, true)]);
    assert!(app.ctx.memory(|memory| memory.has_focus(keys)));
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Dismiss)
    );
    app.render_events(vec![pointer_button(at, false)]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.settle();
    app.key(Key::Enter, Modifiers::NONE);
    assert!(app.workbench(id).document_url_card().is_none(), "dismissed");
    // A press while it has the keyboard leaves the focused action alone.
    click_link(&mut app, id, "https://example.com/docs");
    app.key(Key::Tab, Modifiers::NONE);
    app.render_events(vec![egui::Event::PointerMoved(at)]);
    app.render_events(vec![pointer_button(at, true)]);
    app.render_events(vec![pointer_button(at, false)]);
    app.settle();
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Copy)
    );
}

/// The file view shows the images of a local document, and its Refresh tries
/// the ones that failed again. A test never reaches the network: only the
/// running app allows remote images.
#[test]
fn the_file_view_shows_local_images_and_refresh_tries_failed_ones_again() {
    let icon =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/app-icon/made-icon-512.png"))
            .unwrap();
    let source = b"<p align=\"center\"><img src=\"../icon.png\" width=\"128\" height=\"128\"></p>\n\n![late](late.png) ![outside](../../outside.png) ![web](https://example.com/a.png)\n";
    let mut pane = pane(&[("docs/README.md", source), ("icon.png", &icon)]);
    fs::write(pane.root.join("../outside.png"), &icon).unwrap();
    pane.harness.open(&pane.root.join("docs/README.md"));
    settle_rendered(&mut pane);
    let counts = |harness: &PaneHarness| {
        let view = harness.pane.rendered_view().expect("rendered");
        let stats = view.images().expect("images").stats();
        (stats.ready, stats.failed)
    };
    pane.harness.pump_until(|harness| counts(harness) == (1, 3));
    let failures = |pane: &Pane| {
        let view = pane.harness.pane.rendered_view().unwrap();
        view.images().unwrap().failures()
    };
    assert_eq!(
        failures(&pane),
        [
            ImageFailure::Missing,
            ImageFailure::OutsideRoot,
            ImageFailure::RemoteOff
        ]
    );
    fs::write(pane.root.join("docs/late.png"), &icon).unwrap();
    pane.harness.click_action(PreviewAction::Refresh);
    pane.harness.pump_until(|harness| counts(harness) == (2, 2));
}

/// The link card waits again after a dialog covered it, as after it was hidden.
#[test]
fn a_document_link_card_that_a_dialog_covered_is_armed_anew() {
    if isolated("a_document_link_card_that_a_dialog_covered_is_armed_anew") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = app_with_readme(temp.path(), WEB_README);
    edit_readme(&mut app, id);
    click_link(&mut app, id, "https://example.com/docs");
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.settle();
    let armed = |app: &AppHarness| {
        app.workbench(id)
            .document_url_card()
            .expect("the card")
            .armed(std::time::Instant::now())
    };
    assert!(armed(&app), "seen for longer than the delay");
    app.time += 1.0 / 60.0;
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0))),
        time: Some(app.time),
        ..Default::default()
    };
    raw.viewports.insert(
        egui::ViewportId::ROOT,
        egui::ViewportInfo {
            events: vec![egui::ViewportEvent::Close],
            ..Default::default()
        },
    );
    let mut output = app.ctx.run_ui(raw, |ui| {
        app.model.logic(ui.ctx());
        app.model.ui(ui);
    });
    output.textures_delta.clear();
    app.settle();
    assert!(app.model.quit_prompt_open());
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.key(Key::Escape, Modifiers::NONE);
    app.render_events(Vec::new());
    assert!(!app.model.quit_prompt_open());
    assert!(!armed(&app), "it just came back");
    // Copy, which waits like Open, does nothing yet.
    app.key(Key::Tab, Modifiers::NONE);
    assert_eq!(
        app.workbench(id).document_card_focus(),
        Some(UrlCardAction::Copy)
    );
    app.key(Key::Enter, Modifiers::NONE);
    assert!(app.workbench(id).document_url_card().is_some());
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.settle();
    assert!(armed(&app));
}

/// A highlighter that never gives up on the clock: the first parse with a
/// grammar compiles its patterns, which in a debug build under load can take
/// longer than the time limit, and these tests assert colors.
fn no_time_limit() -> Highlighter {
    Highlighter::new().with_time_limit(Duration::MAX)
}

// ── Code block copy button ──────────────────────────────────────────────────

#[test]
fn code_blocks_show_copy_button_copy_raw_text_and_omit_empty() {
    let wide_line = format!("let value = \"{}\";", "x".repeat(220));
    let mut tall = wide_line.clone();
    for i in 0..50 {
        tall.push_str(&format!("\nline_{i}();"));
    }
    let source = format!(
        "Intro text for selection.\n\n```rust\n{tall}\n```\n\n```rust\n{tall}\n```\n\n```\n```\n\n<pre><code>html_line_1();\nhtml_line_2();</code></pre>\n"
    );
    let mut bench = Bench::new(MarkupKind::Markdown, &source, 640.0, 320.0);

    bench.ctx.enable_accesskit();
    let a11y_output = bench.frame(Vec::new());
    let a11y_label = |out: &egui::FullOutput, id: egui::Id| -> (egui::Role, Option<String>) {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit update");
        let (_, node) = update
            .nodes
            .iter()
            .find(|(nid, _)| *nid == id.accesskit_id())
            .unwrap_or_else(|| panic!("no accesskit node for {id:?}"));
        (node.role(), node.label().map(str::to_owned))
    };
    assert_eq!(
        a11y_label(&a11y_output, bench.view.code_copy_widget_id(0)),
        (egui::Role::Button, Some("Copy code".to_owned()))
    );

    // Three non-empty code blocks; empty fenced block has no copy target.
    let copy_focusables: Vec<_> = bench
        .view
        .focusables()
        .into_iter()
        .filter(|(kind, _)| *kind == HitKind::CopyCode)
        .collect();
    assert_eq!(copy_focusables.len(), 3, "{copy_focusables:?}");

    let first_hit = bench
        .view
        .hits()
        .iter()
        .find(|hit| hit.kind == HitKind::CopyCode && hit.raw.starts_with("copy-code:0:"))
        .expect("first code block copy hit")
        .clone();
    assert!(first_hit.rect.width() >= 24.0 && first_hit.rect.height() >= 24.0);
    assert_eq!(&*first_hit.tooltip, "Copy code");

    // Select intro text first, then click the copy button: selection stays intact.
    let intro_rect = bench.text("Intro text").rect;
    bench.drag(
        Pos2::new(intro_rect.left() + 2.0, intro_rect.center().y),
        Pos2::new(intro_rect.left() + 42.0, intro_rect.center().y),
    );
    let before_selection = bench.view.selected_text().expect("intro selected");

    let click_pos = first_hit.rect.center();
    bench.frame(vec![egui::Event::PointerMoved(click_pos)]);
    bench.frame(vec![pointer_button(click_pos, true)]);
    let out = bench.frame(vec![pointer_button(click_pos, false)]);
    let copied_frame = bench.frame(Vec::new());
    let got_clip = copied(&out);
    assert_eq!(
        got_clip.as_deref(),
        Some(tall.as_str()),
        "copies exact raw code text"
    );
    assert_eq!(
        a11y_label(&copied_frame, bench.view.code_copy_widget_id(0)),
        (egui::Role::Button, Some("Copied".to_owned()))
    );
    assert_eq!(
        bench.view.selected_text().as_deref(),
        Some(before_selection.as_str()),
        "clicking copy button must not clear existing text selection"
    );

    // Only the clicked block (not its identical duplicate) switches to "Copied".
    let hits_after = bench.view.hits();
    let first_after = hits_after
        .iter()
        .find(|hit| hit.kind == HitKind::CopyCode && hit.raw.starts_with("copy-code:0:"))
        .unwrap();
    assert_eq!(&*first_after.tooltip, "Copied");
    // While "Copied" is active, a timed repaint is scheduled (~1.5s).
    assert!(copied_frame
        .viewport_output
        .values()
        .any(|vp| vp.repaint_delay < Duration::from_secs(2)));

    // Scroll vertically into the middle of the tall block and horizontally inside it.
    let copy_y_before = first_after.rect.top();
    let block_center = Pos2::new(bench.content_rect().center().x, 200.0);
    bench.frame(vec![
        egui::Event::PointerMoved(block_center),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(-120.0, -180.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        },
    ]);
    bench.frame(Vec::new());
    let pinned = bench
        .view
        .hits()
        .iter()
        .find(|hit| hit.kind == HitKind::CopyCode && hit.raw.starts_with("copy-code:0:"))
        .expect("copy button stays reachable while vertically and horizontally scrolled");
    assert!(pinned.rect.top() >= 0.0 && pinned.rect.bottom() <= 320.0);
    assert!(
        pinned.rect.right() <= bench.content_rect().right() + 0.5,
        "copy button stays pinned to right edge of visible area"
    );
    let _ = copy_y_before;

    // Duplicate block (copy-code:1) must become visible and still say "Copy code".
    let mut dup_tooltip = None;
    for _ in 0..8 {
        bench.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -400.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        }]);
        bench.frame(Vec::new());
        if let Some(dup) = bench
            .view
            .hits()
            .iter()
            .find(|hit| hit.kind == HitKind::CopyCode && hit.raw.starts_with("copy-code:1:"))
        {
            dup_tooltip = Some(dup.tooltip.clone());
            break;
        }
    }
    assert_eq!(
        dup_tooltip.as_deref(),
        Some("Copy code"),
        "identical duplicate block must not share confirmation state"
    );

    // Keyboard activation via Tab + Space on the HTML <pre><code> block.
    // Focus is currently on copy-code:0, so two Tabs advance to copy-code:2.
    bench.key(Key::Tab);
    bench.key(Key::Tab);
    let space_out = bench.frame(vec![egui::Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    bench.frame(vec![egui::Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    bench.frame(Vec::new());
    assert_eq!(
        copied(&space_out).as_deref(),
        Some("html_line_1();\nhtml_line_2();")
    );

    // After the confirmation window passes, it reverts to "Copy code" with no ongoing repaint.
    std::thread::sleep(Duration::from_millis(1600));
    let mut reached_idle = false;
    for _ in 0..40 {
        bench.time += 0.1;
        let out = bench.frame(Vec::new());
        if out
            .viewport_output
            .values()
            .all(|vp| vp.repaint_delay == Duration::MAX)
        {
            reached_idle = true;
            break;
        }
    }
    assert!(reached_idle, "view did not reach idle after Copied expired");
    let settled = bench.frame(Vec::new());
    let html_reverted = bench
        .view
        .hits()
        .iter()
        .find(|hit| hit.kind == HitKind::CopyCode && hit.raw.starts_with("copy-code:3:"))
        .expect("html code block copy hit visible");
    assert_eq!(&*html_reverted.tooltip, "Copy code");
    let delays: Vec<_> = settled
        .viewport_output
        .values()
        .map(|vp| vp.repaint_delay)
        .collect();
    assert!(
        delays.iter().all(|d| *d == Duration::MAX),
        "no idle repaint after Copied confirmation expires: {delays:?}"
    );
}

#[test]
fn code_block_copy_does_not_start_selection_drag() {
    let source = "Intro line for selection.\n\n```txt\nhello world\n```\n";
    let mut bench = Bench::markdown(source);
    let copy_hit = bench
        .view
        .hits()
        .iter()
        .find(|hit| hit.kind == HitKind::CopyCode)
        .expect("copy hit")
        .clone();
    bench.drag(
        copy_hit.rect.center(),
        Pos2::new(copy_hit.rect.left() - 80.0, copy_hit.rect.center().y),
    );
    assert_eq!(bench.view.selected_text(), None);

    // Dragging from the copy button while text is already selected must keep
    // the existing selection unchanged.
    let intro_rect = bench.text("Intro line").rect;
    bench.drag(
        Pos2::new(intro_rect.left() + 2.0, intro_rect.center().y),
        Pos2::new(intro_rect.left() + 50.0, intro_rect.center().y),
    );
    let selected = bench.view.selected_text().expect("intro selected");
    bench.drag(
        copy_hit.rect.center(),
        Pos2::new(copy_hit.rect.left() - 100.0, intro_rect.center().y),
    );
    assert_eq!(
        bench.view.selected_text().as_deref(),
        Some(selected.as_str()),
        "dragging from copy button must not corrupt existing selection"
    );
}

#[test]
fn code_block_copy_ignores_release_after_content_changes() {
    let mut bench = Bench::markdown("```txt\noriginal\n```\n");
    let first_hit = bench
        .view
        .hits()
        .iter()
        .find(|hit| hit.kind == HitKind::CopyCode)
        .expect("copy hit")
        .clone();
    let pos = first_hit.rect.center();
    bench.frame(vec![egui::Event::PointerMoved(pos)]);
    bench.frame(vec![pointer_button(pos, true)]);
    bench
        .view
        .set_source("```txt\nreplaced\n```\n", RootGeneration::INITIAL);
    bench.settle();
    let out = bench.frame(vec![pointer_button(pos, false)]);
    assert_eq!(
        copied(&out),
        None,
        "must not copy replaced block on stale release"
    );
}
