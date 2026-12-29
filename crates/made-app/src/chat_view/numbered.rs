//! The images of the message and the places in its text that stand for them.
//!
//! In the field each is one character that no keyboard makes, so that the
//! cursor, a selection, deleting and undoing take it whole. What the agent
//! gets, and what is copied, has the words that the agent itself uses.

use std::ops::Range;

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Pos2, Rect, Shape, Stroke, StrokeKind, TextFormat, Ui,
};
use made_chat::{Image, ImageSource};

use super::kit;
use crate::theme::{self, paint_line_icon, LineIcon};

/// A part of the private characters that icon fonts leave alone.
const FIRST: u32 = 0xF_D000;
const COUNT: u32 = 0x1000;
/// Fills the place of a reference. It breaks no line and has no form.
const FILL: char = '\u{A0}';
/// Around the words of a reference: outside of its ground, and inside.
const APART: f32 = 2.0;
const PAD: f32 = 6.0;
const ICON: f32 = 14.0;
const ICON_GAP: f32 = 5.0;

fn is_mark(letter: char) -> bool {
    (FIRST..FIRST + COUNT).contains(&u32::from(letter))
}

struct Attached {
    mark: char,
    image: Image,
}

#[derive(Default)]
pub(super) struct Attachments {
    next: u32,
    /// Also those whose mark is not in the text any more: undoing brings it
    /// back.
    all: Vec<Attached>,
    /// Where the marks were drawn last.
    pub(super) places: Places,
}

pub(super) type Places = Vec<(char, Rect)>;

/// What the agent calls the image `number`, given the words before it.
pub(super) fn label(form: &str, number: usize) -> String {
    format!("[{form}{number}]")
}

/// Where `text` has the agent's words for an image, in bytes.
pub(super) fn labels(text: &str, form: &str) -> Vec<Range<usize>> {
    let begins = format!("[{form}");
    if form.is_empty() {
        return Vec::new();
    }
    let found = text.match_indices(&begins).filter_map(|(at, _)| {
        let number = &text[at + begins.len()..];
        let digits = number.bytes().take_while(u8::is_ascii_digit).count();
        let ends = (1..=6).contains(&digits) && number[digits..].starts_with(']');
        ends.then(|| at..at + begins.len() + digits + 1)
    });
    found.collect()
}

/// The room that the words of a label have before and after them, its
/// brackets included, as in the message field.
pub(super) const LABEL_ROOM: [f32; 2] = [APART + PAD + ICON + ICON_GAP, PAD + APART];

/// Draws the ground and the mark of a label, whose whole room is `place`.
pub(super) fn paint_label(painter: &egui::Painter, place: Rect) {
    let place = place.shrink2(egui::vec2(APART, 0.5));
    let ground = theme::INFO.gamma_multiply(0.13);
    painter.rect_filled(place, CornerRadius::same(6), ground);
    let at = egui::pos2(place.left() + PAD + ICON / 2.0, place.center().y);
    paint_line_icon(painter, at, ICON, LineIcon::Image, theme::INFO);
}

impl Attachments {
    pub(super) fn add(&mut self, image: Image) -> char {
        let mark = char::from_u32(FIRST + self.next % COUNT).unwrap_or(char::REPLACEMENT_CHARACTER);
        self.next += 1;
        self.all.push(Attached { mark, image });
        mark
    }

    /// The images that `text` has, in order, with their marks.
    pub(super) fn of<'a>(&'a self, text: &'a str) -> impl Iterator<Item = (char, &'a Image)> {
        let all = self.all.iter();
        all.filter(|one| text.contains(one.mark))
            .map(|one| (one.mark, &one.image))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub(super) fn forget(&mut self, mark: char) {
        self.all.retain(|one| one.mark != mark);
    }

    /// They go with the message.
    pub(super) fn take(&mut self, text: &str) -> Vec<Image> {
        let all = std::mem::take(&mut self.all).into_iter();
        all.filter(|one| text.contains(one.mark))
            .map(|one| one.image)
            .collect()
    }

    /// A mark in `text` whose image is not here any more.
    pub(super) fn lost(&self, text: &str) -> Option<char> {
        text.chars()
            .find(|letter| is_mark(*letter) && self.all.iter().all(|one| one.mark != *letter))
    }

    pub(super) fn clear(&mut self) {
        self.all.clear();
        self.places.clear();
    }

    /// `text` with the words of the agent for each image.
    pub(super) fn written(&self, text: &str, form: &str) -> String {
        self.written_among(text, text, form)
    }

    /// The same for `text` that is a part of `whole`, which has the numbers.
    pub(super) fn written_among(&self, text: &str, whole: &str, form: &str) -> String {
        if !text.contains(is_mark) {
            return text.to_owned();
        }
        let numbers: Vec<char> = self.of(whole).map(|(mark, _)| mark).collect();
        let mut written = String::with_capacity(text.len());
        for letter in text.chars() {
            match numbers.iter().position(|mark| *mark == letter) {
                Some(index) => written.push_str(&label(form, index + 1)),
                None => written.push(letter),
            }
        }
        written
    }

    /// The text of a message that comes back, with a mark for each of its
    /// images that is still there. They come before the ones that are here.
    /// Returns whether all of them are.
    pub(super) fn read(&mut self, text: &str, images: &[Image], form: &str) -> (String, bool) {
        let mut found = Vec::new();
        let mut beside = Vec::new();
        let mut whole = true;
        let here = std::mem::take(&mut self.all);
        for (index, image) in images.iter().enumerate() {
            let words = label(form, index + 1);
            let at = text.find(&words).map(|at| at..at + words.len());
            let there = !matches!(image.source, ImageSource::Missing | ImageSource::Remote(_));
            whole &= there;
            let mark = there.then(|| self.add(image.clone()));
            match at {
                Some(at) => found.push((at, mark)),
                None => beside.extend(mark),
            }
        }
        self.all.extend(here);
        found.sort_by_key(|(at, _)| at.start);
        let mut read = String::with_capacity(text.len());
        let mut at = 0;
        for (range, mark) in found {
            read.push_str(&text[at..range.start]);
            read.extend(mark);
            at = range.end;
        }
        read.push_str(&text[at..]);
        for mark in beside {
            if !read.is_empty() && !read.ends_with(char::is_whitespace) {
                read.push(' ');
            }
            read.push(mark);
        }
        (read, whole)
    }

    /// The image whose mark the pointer is on.
    pub(super) fn pointed(&self, ui: &Ui) -> Option<char> {
        let pointer = ui.input(|input| input.pointer.hover_pos())?;
        let mut places = self.places.iter();
        let (mark, _) = places.find(|(_, place)| place.contains(pointer))?;
        Some(*mark)
    }

    /// The formats that give each mark in `text` the room of its words.
    pub(super) fn measure(&self, ui: &Ui, text: &str, form: &str, plain: &TextFormat) -> Marks {
        let places = self.of(text).enumerate();
        let known = places
            .map(|(index, (mark, _))| {
                let words = words(form, index + 1);
                let galley = ui.painter().layout_no_wrap(words, font(), theme::INFO);
                let width = galley.size().x + ICON + ICON_GAP + 2.0 * (PAD + APART);
                let own = ui.fonts_mut(|fonts| fonts.glyph_width(&plain.font_id, FILL));
                let mut format = plain.clone();
                // The letter is as wide as its font is large.
                format.font_id.size *= width / own.max(0.1);
                (mark, format)
            })
            .collect();
        Marks(known)
    }

    /// Draws the marks of `text` over the place that they have in `output`.
    pub(super) fn paint(
        &self,
        ui: &Ui,
        text: &str,
        form: &str,
        lit: Option<char>,
        output: &egui::text_edit::TextEditOutput,
    ) -> (Vec<Shape>, Places) {
        let mut places = Vec::new();
        let mut grounds = Vec::new();
        let mut letters = text.chars();
        for row in &output.galley.rows {
            for glyph in &row.glyphs {
                let Some(mark) = letters.next().filter(|letter| is_mark(*letter)) else {
                    continue;
                };
                let left = row.pos.x + glyph.pos.x;
                let place = Rect::from_min_max(
                    egui::pos2(left + APART, row.rect().top() + 0.5),
                    egui::pos2(
                        left + glyph.advance_width - APART,
                        row.rect().bottom() - 0.5,
                    ),
                );
                let place = place.translate(output.galley_pos.to_vec2());
                places.push((mark, place));
            }
            if row.ends_with_newline {
                letters.next();
            }
        }
        let order: Vec<char> = self.of(text).map(|(mark, _)| mark).collect();
        for (mark, place) in &places {
            let Some(index) = order.iter().position(|known| known == mark) else {
                continue;
            };
            let share = if lit == Some(*mark) { 0.3 } else { 0.13 };
            let radius = CornerRadius::same(6);
            grounds.push(Shape::rect_filled(
                *place,
                radius,
                theme::INFO.gamma_multiply(share),
            ));
            if lit == Some(*mark) {
                let line = Stroke::new(1.0, theme::INFO);
                ui.painter()
                    .rect_stroke(*place, radius, line, StrokeKind::Inside);
            }
            let at = egui::pos2(place.left() + PAD + ICON / 2.0, place.center().y);
            paint_line_icon(ui.painter(), at, ICON, LineIcon::Image, theme::INFO);
            let at = egui::pos2(at.x + ICON / 2.0 + ICON_GAP, at.y);
            kit::text(ui, at, &words(form, index + 1), font(), theme::INFO, 400.0);
        }
        let clip = ui.clip_rect();
        let places = places
            .into_iter()
            .map(|(mark, place)| (mark, place.intersect(clip)))
            .collect();
        (grounds, places)
    }
}

/// The name without what sets it apart in the text of a message.
fn words(form: &str, number: usize) -> String {
    format!("{form}{number}")
}

pub(super) fn font() -> FontId {
    kit::font(14.0)
}

/// What the marks of a text look like while it is laid out.
pub(super) struct Marks(Vec<(char, TextFormat)>);

impl Marks {
    /// Adds `text` to `job`, `leading` from what is before it.
    pub(super) fn append(
        &self,
        job: &mut LayoutJob,
        text: &str,
        mut leading: f32,
        plain: &TextFormat,
    ) {
        let mut start = 0;
        for (at, letter) in text.char_indices() {
            let known = self.0.iter().find(|(mark, _)| *mark == letter);
            let Some((_, format)) = known else { continue };
            if start < at {
                job.append(&text[start..at], leading, plain.clone());
                leading = 0.0;
            }
            job.append(FILL.encode_utf8(&mut [0; 4]), leading, format.clone());
            leading = 0.0;
            start = at + letter.len_utf8();
        }
        if start < text.len() || start == 0 {
            job.append(&text[start..], leading, plain.clone());
        }
    }
}

/// The number of an attached image, over its corner.
pub(super) fn paint_number(ui: &Ui, image: Rect, number: usize) {
    let color = theme::TEXT_PRIMARY;
    let words = number.to_string();
    let galley = ui.painter().layout_no_wrap(words, kit::bold(11.0), color);
    let size = galley.size() + egui::vec2(10.0, 3.0);
    let at = Pos2::new(image.left() + 5.0, image.bottom() - 5.0 - size.y);
    let place = Rect::from_min_size(at, size.max(egui::vec2(18.0, 0.0)));
    let ground = Color32::from_rgba_unmultiplied(12, 15, 19, 204);
    ui.painter()
        .rect_filled(place, CornerRadius::same(6), ground);
    let at = place.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Image {
        Image {
            source: ImageSource::File("a.png".into()),
            name: None,
        }
    }

    #[test]
    fn numbers_follow_the_images_and_words_that_look_alike_stay() {
        let mut attached = Attachments::default();
        let one = attached.add(image());
        let two = attached.add(image());
        let text = format!("{one} and {two}, not [Image #7]");
        let written = attached.written(&text, "Image #");
        assert_eq!(written, "[Image #1] and [Image #2], not [Image #7]");
        let text = text.replace(one, "");
        assert_eq!(
            attached.written(&text, "Image "),
            " and [Image 1], not [Image #7]"
        );
        assert_eq!(attached.of(&text).count(), 1);
    }

    #[test]
    fn labels_are_found_as_the_agent_writes_them() {
        let text = "[Image #12], [Image #] [Image 3] and [Image #4";
        assert_eq!(labels(text, "Image #"), vec![0..11]);
        assert_eq!(labels(text, "Image "), vec![23..32]);
        assert!(labels(text, "").is_empty());
    }

    #[test]
    fn a_message_that_comes_back_has_its_images_where_they_were() {
        let mut attached = Attachments::default();
        let gone = Image {
            source: ImageSource::Missing,
            name: None,
        };
        let images = [image(), gone, image()];
        let text = "[Image #1] [Image #2]like [Image #9]";
        let (read, whole) = attached.read(text, &images, "Image #");
        assert!(!whole);
        let written = attached.written(&read, "Image #");
        assert_eq!(written, "[Image #1] like [Image #9] [Image #2]");
    }
}
