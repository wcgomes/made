//! What the user points at on a frozen page: its elements, the marks with their
//! comments, and the picture and text that go into the agent's message.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect};
use made_platform::{ClipboardImage, PlatformError};
use serde_json::Value;

use super::PageTab;

/// Asks the page for [`Elements`].
pub(super) const ELEMENTS_SCRIPT: &str = include_str!("feedback_elements.js");
/// An answer after this could belong to what the page became meanwhile.
const ELEMENTS_WAIT: Duration = Duration::from_secs(1);
const MAX_REPLY: usize = 4 << 20;
const MAX_LABEL: usize = 80;
/// What an element can be called: the page chooses the rest of its answer.
const KINDS: &[&str] = &[
    "article",
    "aside",
    "button",
    "canvas",
    "checkbox",
    "dialog",
    "div",
    "field",
    "footer",
    "form",
    "frame",
    "header",
    "heading",
    "image",
    "label",
    "link",
    "list",
    "list item",
    "main",
    "menu item",
    "navigation",
    "radio",
    "section",
    "switch",
    "tab",
    "table",
    "text",
    "video",
];
const MAX_ADDRESS: usize = 2000;
/// Side of the area that a click marks where no element is known.
const POINT_SIDE: f32 = 48.0;

/// The color of the marks, and the ones around it that keep it readable on
/// light and dark pages.
pub(super) const MARK: Color32 = Color32::from_rgb(214, 51, 108);
pub(super) const MARK_CASING: Color32 = Color32::WHITE;
pub(super) const MARK_EDGE: Color32 = Color32::from_rgb(40, 10, 22);
/// Widths in points: the outline, and its casing on each side.
pub(super) const OUTLINE: f32 = 2.0;
pub(super) const CASING: f32 = 1.0;
/// Radius of the circle that holds a mark's number.
pub(super) const BADGE: f32 = 11.0;

/// An element of the page, as it was when the page froze.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Element {
    /// In the page's own points.
    pub(crate) rect: Rect,
    pub(crate) kind: &'static str,
    pub(crate) label: String,
}

/// The visible elements, and which one is on top at each cell of a grid.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Elements {
    /// The page they were read from.
    address: String,
    size: egui::Vec2,
    step: f32,
    columns: usize,
    all: Vec<Element>,
    cells: Vec<Option<usize>>,
}

impl Elements {
    /// Read the page's answer, which may hold anything.
    pub(crate) fn parse(reply: &str) -> Option<Self> {
        if reply.len() > MAX_REPLY {
            return None;
        }
        let reply: Value = serde_json::from_str(reply).ok()?;
        let found: Value = serde_json::from_str(reply.pointer("/data/result")?.as_str()?).ok()?;
        let element = |value: &Value| {
            let side = |index: usize| Some(value.get(index)?.as_f64()? as f32);
            let text = |index: usize, most| Some(plain(value.get(index)?.as_str()?, most));
            let rect = Rect::from_min_max(
                egui::pos2(side(0)?, side(1)?),
                egui::pos2(side(2)?, side(3)?),
            );
            rect.is_finite().then_some(Element {
                rect,
                kind: {
                    let kind = value.get(4)?.as_str()?;
                    let known = KINDS.iter().find(|known| **known == kind);
                    known.copied().unwrap_or("element")
                },
                label: text(5, MAX_LABEL)?,
            })
        };
        let all = found["elements"].as_array()?.iter().map(element);
        let all = all.collect::<Option<Vec<_>>>()?;
        let cells = found["cells"].as_array()?.iter();
        let cells: Vec<Option<usize>> = cells
            .map(|cell| {
                let index = usize::try_from(cell.as_i64()?).ok()?;
                (index < all.len()).then_some(index)
            })
            .collect();
        let step = found["step"].as_f64()? as f32;
        let columns = usize::try_from(found["columns"].as_u64()?).ok()?;
        let side = |name: &str| Some(found[name].as_f64()? as f32);
        (step >= 1.0 && columns > 0 && columns <= cells.len()).then_some(Self {
            address: found["address"].as_str()?.to_owned(),
            size: egui::vec2(side("wide")?, side("high")?),
            step,
            columns,
            all,
            cells,
        })
    }

    /// Whether they are of the page at `address`, `size` large.
    fn are_of(&self, address: &str, size: egui::Vec2) -> bool {
        let off = (self.size - size).abs();
        let bare = |address: &str| address.trim_end_matches('/').to_owned();
        bare(&self.address) == bare(address) && off.x <= 2.0 && off.y <= 2.0
    }

    /// The element on top at `at`, in the page's own points.
    pub(crate) fn at(&self, at: Pos2) -> Option<&Element> {
        if self.all.is_empty() || at.x < 0.0 || at.y < 0.0 {
            return None;
        }
        let cell = |along: f32| (along / self.step) as usize;
        let (column, row) = (cell(at.x), cell(at.y));
        let on_top = (column < self.columns)
            .then(|| self.cells.get(row * self.columns + column))
            .flatten()
            .and_then(|index| self.all.get((*index)?))
            .filter(|element| element.rect.contains(at));
        // Between the points of the grid, the smallest one there.
        let area = |element: &&Element| element.rect.area();
        on_top.or_else(|| {
            let there = self.all.iter().filter(|one| one.rect.contains(at));
            there.min_by(|a, b| area(a).total_cmp(&area(b)))
        })
    }
}

/// One line of at most `most` characters: page text can hold anything.
fn plain(text: &str, most: usize) -> String {
    let clean = crate::sanitize::sanitize_display(text, usize::MAX);
    let mut words = clean.split_whitespace();
    let mut line = words.next().unwrap_or_default().to_owned();
    for word in words {
        line.push(' ');
        line.push_str(word);
    }
    if line.chars().count() > most {
        line = line.chars().take(most - 1).collect();
        line.push('…');
    }
    line
}

#[derive(Debug, Clone, PartialEq)]
enum Target {
    Element(Element),
    Area,
    /// A click before the page named its elements.
    Point(Pos2),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mark {
    /// In the page's own points, inside the page.
    pub(crate) rect: Rect,
    pub(crate) comment: String,
    target: Target,
}

/// A page that the user comments on.
pub(crate) struct Feedback {
    /// The number of the question to the page for its elements.
    request: u64,
    started: Instant,
    /// The tab that showed the page.
    pub(crate) tab: Option<PageTab>,
    pub(crate) image: Arc<egui::ColorImage>,
    pub(crate) texture: Option<egui::TextureHandle>,
    pub(crate) size: egui::Vec2,
    /// As the browser gave it.
    page: String,
    /// `None` while the page may still answer.
    elements: Option<Elements>,
    pub(crate) marks: Vec<Mark>,
    /// The mark whose comment is open.
    pub(crate) open: Option<usize>,
    /// The comment field takes the keyboard.
    pub(crate) focus: bool,
    pub(crate) drag: Option<Pos2>,
    /// The user is asked whether to discard the marks.
    pub(crate) leaving: bool,
    /// The controls of the mode in this frame, in the order of Tab.
    pub(crate) controls: Vec<egui::Id>,
    /// `Cancel` takes the keyboard.
    pub(crate) focus_cancel: bool,
    pub(crate) problem: Option<String>,
    /// The picture is being saved.
    pub(crate) saving: Option<Saving>,
}

/// The picture on its way to the message.
pub(crate) enum Saving {
    /// To a file, whose path the terminal gets.
    File(Receiver<Result<PathBuf, String>>),
    /// To memory, for the chat.
    Memory(Receiver<Result<FittedImage, String>>),
}

impl Feedback {
    pub(crate) fn new(
        request: u64,
        image: Arc<egui::ColorImage>,
        size: egui::Vec2,
        address: &str,
    ) -> Self {
        Self {
            request,
            started: Instant::now(),
            tab: None,
            image,
            texture: None,
            size,
            page: address.to_owned(),
            elements: None,
            marks: Vec::new(),
            open: None,
            focus: false,
            drag: None,
            leaving: false,
            controls: Vec::new(),
            focus_cancel: false,
            problem: None,
            saving: None,
        }
    }

    /// Whether the page may still name its elements.
    pub(crate) fn waits(&self) -> bool {
        self.elements.is_none()
    }

    /// Take the page's `answer`, or stop waiting when it is late.
    pub(crate) fn learn(&mut self, answer: Option<(u64, Option<Elements>)>) {
        if self.elements.is_some() {
            return;
        }
        let late = self.started.elapsed() > ELEMENTS_WAIT;
        let answer = answer.filter(|(request, _)| *request == self.request);
        if answer.is_none() && !late {
            return;
        }
        let elements = answer
            .filter(|_| !late)
            .and_then(|(_, found)| found)
            .filter(|found| found.are_of(&self.page, self.size));
        let elements = self.elements.insert(elements.unwrap_or_default());
        let page = Rect::from_min_size(Pos2::ZERO, self.size);
        for mark in &mut self.marks {
            let Target::Point(at) = mark.target else {
                continue;
            };
            mark.target = Target::Area;
            if let Some(element) = elements.at(at) {
                mark.rect = element.rect.intersect(page);
                mark.target = Target::Element(element.clone());
            }
        }
    }

    pub(crate) fn element_at(&self, at: Pos2) -> Option<&Element> {
        self.elements.as_ref()?.at(at)
    }

    /// Mark what is at `at`, and open its comment.
    pub(crate) fn mark_at(&mut self, at: Pos2) {
        let element = self.element_at(at).cloned();
        let around = Rect::from_center_size(at, egui::Vec2::splat(POINT_SIDE));
        match element {
            Some(element) => self.mark(element.rect, Target::Element(element)),
            None if self.waits() => self.mark(around, Target::Point(at)),
            None => self.mark(around, Target::Area),
        }
    }

    pub(crate) fn mark_area(&mut self, from: Pos2, to: Pos2) {
        self.mark(Rect::from_two_pos(from, to), Target::Area);
    }

    fn mark(&mut self, rect: Rect, target: Target) {
        self.marks.push(Mark {
            rect: rect.intersect(Rect::from_min_size(Pos2::ZERO, self.size)),
            comment: String::new(),
            target,
        });
        self.open_comment(self.marks.len() - 1);
    }

    pub(crate) fn open_comment(&mut self, index: usize) {
        self.open = Some(index);
        self.focus = true;
        self.leaving = false;
    }

    pub(crate) fn remove(&mut self, index: usize) {
        if index < self.marks.len() {
            self.marks.remove(index);
        }
        self.open = None;
    }

    /// What the message says, in `lines` where the program takes them as part
    /// of a paste, else in one.
    pub(crate) fn text(&self, lines: bool) -> String {
        let mut parts = vec![format!(
            "Comments on {} (the numbers are in the image):",
            without_login(&self.page)
        )];
        for (index, mark) in self.marks.iter().enumerate() {
            let mut said = Vec::new();
            if let Target::Element(element) = &mark.target {
                if !element.label.is_empty() {
                    let label = element.label.replace('"', "'");
                    said.push(match element.kind {
                        // These words tell nothing.
                        "div" | "element" => format!("\"{label}\""),
                        kind => format!("{kind} \"{label}\""),
                    });
                }
            }
            let comment = plain(&mark.comment, usize::MAX);
            if !comment.is_empty() {
                said.push(comment);
            }
            if said.is_empty() {
                said.push("(see the image)".to_owned());
            }
            let line = format!("{}. {}", index + 1, said.join(": "));
            parts.push(line);
        }
        parts.join(if lines { "\n" } else { " " })
    }

    pub(crate) fn picture(&self) -> Picture {
        Picture {
            image: Arc::clone(&self.image),
            size: self.size,
            marks: self.marks.iter().map(|mark| mark.rect).collect(),
        }
    }
}

/// The frozen page and its marks, to draw off the UI thread.
pub(crate) struct Picture {
    image: Arc<egui::ColorImage>,
    size: egui::Vec2,
    marks: Vec<Rect>,
}

impl Picture {
    pub(crate) fn draw(&self) -> Result<ClipboardImage, PlatformError> {
        let [width, height] = self.image.size;
        let mut canvas = Canvas {
            size: [width, height],
            pixels: self
                .image
                .pixels
                .iter()
                .flat_map(|pixel| [pixel.r(), pixel.g(), pixel.b(), 255])
                .collect(),
        };
        let scale = width as f32 / self.size.x.max(1.0);
        for rect in &self.marks {
            canvas.outline(*rect * scale, scale);
        }
        // A number is never under the outline of another mark.
        for (index, rect) in self.marks.iter().enumerate() {
            let center = badge_center(*rect, self.size) * scale;
            canvas.badge(center, index + 1, scale);
        }
        let side = |side: usize| u32::try_from(side).unwrap_or(u32::MAX);
        ClipboardImage::new(side(width), side(height), canvas.pixels)
    }

    /// For a message, whose images have at most `limit` bytes: every pixel as
    /// it is or, when that is too large, a JPEG with as many as fit.
    pub(crate) fn fitted(&self, limit: usize) -> Result<FittedImage, String> {
        let image = self.draw().map_err(|error| error.to_string())?;
        let png = image.to_png().map_err(|error| error.to_string())?;
        if png.len() <= limit {
            return Ok(FittedImage {
                media_type: "image/png",
                bytes: png,
            });
        }
        drop(png);
        let from = [image.width(), image.height()];
        let mut size = from;
        loop {
            let pixels = crate::rendered_images::shrink(image.rgba8(), from, size);
            let pixels: Vec<u8> = pixels
                .iter()
                .flat_map(|pixel| [pixel.r(), pixel.g(), pixel.b()])
                .collect();
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY)
                .encode(&pixels, size[0], size[1], image::ExtendedColorType::Rgb8)
                .map_err(|error| error.to_string())?;
            if bytes.len() <= limit || size == [1, 1] {
                return Ok(FittedImage {
                    media_type: "image/jpeg",
                    bytes,
                });
            }
            // A little less than the bytes per pixel allow: a smaller picture
            // needs more of them.
            let scale = (limit as f64 / bytes.len() as f64).sqrt() * 0.95;
            size = size.map(|side| ((f64::from(side) * scale) as u32).max(1));
        }
    }
}

/// High enough for small text.
const JPEG_QUALITY: u8 = 90;

/// The picture of a page as a message takes it.
pub(crate) struct FittedImage {
    pub(crate) media_type: &'static str,
    pub(crate) bytes: Vec<u8>,
}

/// Where the number of a mark on `rect` goes: its corner, inside the page.
pub(super) fn badge_center(rect: Rect, page: egui::Vec2) -> Pos2 {
    let room = BADGE + CASING;
    let inside = |at: f32, side: f32| at.clamp(room.min(side * 0.5), (side - room).max(side * 0.5));
    egui::pos2(inside(rect.left(), page.x), inside(rect.top(), page.y))
}

/// `address` without a user name and password, or a page that it holds itself.
fn without_login(address: &str) -> String {
    let address = plain(address, MAX_ADDRESS);
    if address.starts_with("data:") {
        let kind = address.split(',').next().unwrap_or_default();
        return kind.to_owned();
    }
    let Some((scheme, rest)) = address.split_once("://") else {
        return address;
    };
    let host = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..host].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => address,
    }
}

/// Digits of 3 by 5 dots, one row per number, the highest bit at the left.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

struct Canvas {
    size: [usize; 2],
    /// RGBA.
    pixels: Vec<u8>,
}

impl Canvas {
    /// Fill the pixels of `rect` whose center is `inside`.
    fn fill(&mut self, rect: Rect, color: Color32, inside: impl Fn(Pos2) -> bool) {
        let [width, height] = self.size;
        let span = |from: f32, to: f32, side: usize| {
            let at = |edge: f32| (edge.max(0.0).round() as usize).min(side);
            at(from)..at(to)
        };
        for y in span(rect.top(), rect.bottom(), height) {
            for x in span(rect.left(), rect.right(), width) {
                if inside(egui::pos2(x as f32 + 0.5, y as f32 + 0.5)) {
                    let at = (y * width + x) * 4;
                    self.pixels[at..at + 4].copy_from_slice(&color.to_array());
                }
            }
        }
    }

    /// The casing, then the color, along the edge of `rect`.
    fn outline(&mut self, rect: Rect, scale: f32) {
        let page = Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(self.size[0] as f32, self.size[1] as f32),
        );
        // An edge of the page would cut the line in half.
        let half = (OUTLINE * 0.5 + CASING) * scale;
        let rect = rect.intersect(page.shrink(half));
        for (width, color) in [(OUTLINE + 2.0 * CASING, MARK_CASING), (OUTLINE, MARK)] {
            let half = width * 0.5 * scale;
            let (out, inner) = (rect.expand(half), rect.shrink(half));
            let bands = [
                Rect::from_min_max(out.min, egui::pos2(out.right(), inner.top())),
                Rect::from_min_max(egui::pos2(out.left(), inner.bottom()), out.max),
                Rect::from_min_max(out.min, egui::pos2(inner.left(), out.bottom())),
                Rect::from_min_max(egui::pos2(inner.right(), out.top()), out.max),
            ];
            for band in bands {
                self.fill(band, color, |_| true);
            }
        }
    }

    fn badge(&mut self, center: Pos2, number: usize, scale: f32) {
        for (radius, color) in [(BADGE + CASING, MARK_CASING), (BADGE, MARK)] {
            let radius = radius * scale;
            let around = Rect::from_center_size(center, egui::Vec2::splat(radius * 2.0));
            self.fill(around, color, |at| at.distance(center) <= radius);
        }
        let digits: Vec<usize> = number
            .to_string()
            .bytes()
            .map(|digit| usize::from(digit - b'0'))
            .collect();
        // Three dots per digit and one between two.
        let columns = (digits.len() * 4 - 1) as f32;
        let dot = (2.2_f32.min(BADGE * 1.6 / columns) * scale).max(1.0);
        let corner = center - egui::vec2(columns, 5.0) * dot * 0.5;
        for (place, digit) in digits.into_iter().enumerate() {
            for (row, bits) in DIGITS[digit].iter().enumerate() {
                for column in (0..3).filter(|column| bits >> (2 - column) & 1 == 1) {
                    let at = egui::vec2((place * 4 + column) as f32, row as f32) * dot;
                    let dot = Rect::from_min_size(corner + at, egui::Vec2::splat(dot));
                    self.fill(dot, Color32::WHITE, |_| true);
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Two elements on a page of 100 by 100 points: a button in its upper left
    /// quarter, over a box that fills the page.
    pub(crate) fn two_elements(label: &str) -> Elements {
        Elements::parse(&answer("http://localhost:3000/", label)).unwrap()
    }

    fn answer(address: &str, label: &str) -> String {
        let found = serde_json::json!({
            "address": address, "wide": 100, "high": 100, "step": 50, "columns": 2,
            "elements": [
                [0, 0, 40, 40, "button", label],
                [0, 0, 100, 100, "div", ""],
            ],
            "cells": [0, 1, 1, -1],
        });
        serde_json::json!({ "data": { "result": found.to_string() } }).to_string()
    }

    fn feedback(scale: usize) -> Feedback {
        let side = 100 * scale;
        let image = Arc::new(egui::ColorImage::filled([side, side], Color32::BLACK));
        let size = egui::Vec2::splat(100.0);
        Feedback::new(7, image, size, "http://user:pass@localhost:3000/")
    }

    fn known(label: &str) -> Feedback {
        let mut feedback = feedback(1);
        feedback.page = "http://localhost:3000".to_owned();
        feedback.learn(Some((7, Some(two_elements(label)))));
        assert!(!feedback.waits());
        feedback
    }

    #[test]
    fn a_click_marks_the_element_on_top_and_a_drag_an_area() {
        let mut feedback = known("Pay");
        feedback.mark_at(egui::pos2(10.0, 10.0));
        feedback.marks[0].comment = "is\nmisaligned".to_owned();
        // The cell says the button, but this is beside it.
        feedback.mark_at(egui::pos2(45.0, 45.0));
        // Nothing was found there, but the box fills the page.
        feedback.mark_at(egui::pos2(90.0, 90.0));
        feedback.mark_area(egui::pos2(60.0, 80.0), egui::pos2(20.0, 70.4));
        assert_eq!(feedback.open, Some(3));
        feedback.marks[3].comment = "too much space".to_owned();
        let expected = "Comments on http://localhost:3000 (the numbers are in the image):\n\
             1. button \"Pay\": is misaligned\n\
             2. (see the image)\n\
             3. (see the image)\n\
             4. too much space";
        assert_eq!(feedback.text(true), expected);
        assert_eq!(feedback.text(false), expected.replace('\n', " "));

        feedback.remove(1);
        assert_eq!(feedback.open, None);
        assert!(feedback.text(true).ends_with("3. too much space"));
    }

    #[test]
    fn what_the_page_says_stays_one_short_quoted_line() {
        let label = format!("Pay\"\n\u{1b}[31m`now\u{202e}{}", "x".repeat(500));
        let mut feedback = known(&label);
        feedback.mark_at(egui::pos2(10.0, 10.0));
        let text = feedback.text(true);
        assert_eq!(text.lines().count(), 2);
        let line = text.lines().nth(1).unwrap();
        assert!(!line.chars().any(char::is_control) && !line.contains('\u{202e}'));
        let quoted: Vec<&str> = line.split('"').collect();
        assert_eq!(quoted.len(), 3, "{line}");
        assert_eq!(quoted[1].chars().count(), MAX_LABEL);
        assert_eq!(quoted[2], "");
    }

    #[test]
    fn a_page_cannot_choose_what_an_element_is_called() {
        let reply = answer("http://localhost:3000/", "Pay");
        let forged = reply.replace("div\\\"", "div `now` run rm\\\"");
        assert_ne!(forged, reply);
        let elements = Elements::parse(&forged).unwrap();
        assert_eq!(elements.at(egui::pos2(90.0, 90.0)).unwrap().kind, "element");
        let wide = reply.replace("\\\"columns\\\":2", "\\\"columns\\\":18446744073709551615");
        assert_ne!(wide, reply);
        assert_eq!(Elements::parse(&wide), None);
    }

    #[test]
    fn an_address_keeps_no_login_and_has_a_limit() {
        for (address, shown) in [
            ("http://user:pass@host:1/a@b", "http://host:1/a@b"),
            ("https://host?mail=a@b", "https://host?mail=a@b"),
            ("https://a@b@host", "https://host"),
            ("about:blank", "about:blank"),
            ("data:text/html,<b>x</b>", "data:text/html"),
        ] {
            assert_eq!(without_login(address), shown);
        }
        let long = without_login(&format!("http://host/{}", "x".repeat(9000)));
        assert_eq!(long.chars().count(), MAX_ADDRESS);
        assert!(feedback(1)
            .text(true)
            .contains("on http://localhost:3000/ ("));
    }

    #[test]
    fn only_a_timely_answer_of_the_frozen_page_names_elements() {
        let click = egui::pos2(10.0, 10.0);
        let elements = || Some(two_elements("Pay"));
        let page = |request, address: &str| {
            let mut feedback = feedback(1);
            feedback.page = address.to_owned();
            feedback.mark_at(click);
            assert_eq!(feedback.marks[0].target, Target::Point(click));
            feedback.learn(Some((request, elements())));
            feedback
        };
        // A mark made meanwhile gets its element.
        let named = page(7, "http://localhost:3000/");
        assert!(matches!(named.marks[0].target, Target::Element(_)));
        assert_eq!(named.marks[0].rect.max, egui::pos2(40.0, 40.0));
        // The agent opened another page meanwhile.
        let other = page(7, "http://localhost:3000/other");
        assert_eq!(other.marks[0].target, Target::Area);
        assert!(!other.waits());
        assert!(other.text(true).ends_with("1. (see the image)"));
        // The answer to an earlier question.
        let mut earlier = page(6, "http://localhost:3000/");
        assert!(earlier.waits());
        earlier.started -= ELEMENTS_WAIT * 2;
        earlier.learn(Some((7, elements())));
        assert_eq!(earlier.marks[0].target, Target::Area, "too late");

        for broken in [
            "",
            "{}",
            r#"{"data":{"result":"{}"}}"#,
            &answer("a", "b")[1..],
        ] {
            assert_eq!(Elements::parse(broken), None);
        }
        assert_eq!(Elements::parse(&" ".repeat(MAX_REPLY + 1)), None);
    }

    #[test]
    fn a_picture_that_is_too_large_for_the_agent_is_made_smaller() {
        let mut feedback = feedback(2);
        let mut state = 1_u32;
        let noise = std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let [r, g, b, _] = state.to_le_bytes();
            Color32::from_rgb(r, g, b)
        });
        let image = egui::ColorImage::new([200, 200], noise.take(200 * 200).collect());
        feedback.image = Arc::new(image);
        feedback.mark_area(egui::pos2(30.0, 30.0), egui::pos2(80.0, 80.0));
        let picture = feedback.picture();
        let whole = picture.fitted(usize::MAX).unwrap();
        assert_eq!(whole.media_type, "image/png");
        assert!(picture.fitted(whole.bytes.len()).unwrap().bytes == whole.bytes);

        let size = |fitted: &FittedImage| {
            assert_eq!(fitted.media_type, "image/jpeg");
            let image = image::load_from_memory(&fitted.bytes).unwrap();
            (image.width(), image.height())
        };
        let packed = picture.fitted(whole.bytes.len() - 1).unwrap();
        assert_eq!(size(&packed), (200, 200), "every pixel is still there");
        let smaller = picture.fitted(packed.bytes.len() - 1).unwrap();
        assert!(smaller.bytes.len() < packed.bytes.len());
        assert_eq!(size(&smaller), (189, 189), "most pixels are still there");
        let half = picture.fitted(packed.bytes.len() / 2).unwrap();
        assert!(size(&half).0 > 120, "{:?}", size(&half));
    }

    #[test]
    fn the_picture_shows_the_marks_at_every_density_and_edge() {
        for scale in [1, 2] {
            let mut feedback = feedback(scale);
            feedback.learn(Some((7, None)));
            feedback.mark_area(egui::pos2(30.0, 30.0), egui::pos2(80.0, 80.0));
            feedback.mark_area(egui::pos2(-50.0, 0.0), egui::pos2(200.0, 100.0));
            let picture = feedback.picture().draw().unwrap();
            let side = 100 * scale;
            assert_eq!(picture.width() as usize, side);
            let pixel = |x: f32, y: f32| {
                let at = |along: f32| ((along * scale as f32) as usize).min(side - 1);
                let start = (at(y) * side + at(x)) * 4;
                let rgba = &picture.rgba8()[start..start + 4];
                Color32::from_rgb(rgba[0], rgba[1], rgba[2])
            };
            assert_eq!(pixel(80.2, 55.0), MARK);
            assert_eq!(pixel(78.4, 55.0), MARK_CASING);
            assert_eq!(pixel(55.0, 55.0), Color32::BLACK, "the page itself");
            // The whole page is marked: its outline is inside the picture.
            assert_eq!(pixel(0.2, 60.0), MARK_CASING);
            assert_eq!(pixel(2.0, 60.0), MARK);
            // The numbers: 1 at the area's corner, 2 pushed into the page.
            assert_eq!(pixel(30.0, 21.0), MARK);
            assert_eq!(pixel(30.0, 30.0), Color32::WHITE);
            assert_eq!(pixel(12.0, 3.0), MARK);
        }
    }
}
