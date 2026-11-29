//! Where the characters of a galley are on screen.
//!
//! epaint keeps the glyphs of a line in the order they are drawn in. For text
//! written left to right that is the order of the characters, one glyph each.
//! A run written right to left is drawn from its last character to its first,
//! and epaint adds an empty glyph for every character of it but one, so the
//! glyph at a position is not the character at it. [`char_boxes`] finds which
//! glyphs draw which character.
//!
//! What epaint does with a run depends on the fonts and cannot be known from
//! the galley alone, so a run is recognized by its glyphs. A text that fits no
//! run is mapped glyph by glyph: less exact, and never wrong by more than the
//! line it is on. Aligning always moves forward and the glyphs looked at are
//! bounded by the length of the text ([`ATTEMPT_STEPS`]).

use std::ops::Range;

use eframe::egui::{Galley, Pos2, Rect, Vec2};

/// Glyphs looked at to recognize runs, for each character and glyph of a text.
/// Past that, the rest of it is mapped glyph by glyph.
const ATTEMPT_STEPS: usize = 16;
/// Glyphs looked at for a text of any length.
const SPARE_STEPS: usize = 256;

/// Where a character is, relative to its galley.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct CharBox {
    /// The line of the galley it is on.
    line: usize,
    left: f32,
    right: f32,
    baseline: f32,
    ascent: f32,
    height: f32,
    right_to_left: bool,
}

/// A part of a range of characters on one line.
#[derive(Debug, Clone, Copy)]
pub(super) struct Part {
    /// Its area, as tall as the line.
    pub(super) rect: Rect,
    /// Room to its left on its line.
    pub(super) room: f32,
    pub(super) baseline: f32,
    pub(super) ascent: f32,
    pub(super) height: f32,
}

/// A character of a script written right to left.
fn right_to_left(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF
    )
}

/// A mark that combines with the character before it.
fn mark(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0300..=0x036F
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0711
            | 0x0730..=0x074A
            | 0x08D3..=0x08FF
            | 0xFB1E
            | 0x200D
            | 0xFE00..=0xFE0F
    )
}

/// The second character of a ligature with a lam before it.
fn alef(c: char) -> bool {
    matches!(c, '\u{622}' | '\u{623}' | '\u{625}' | '\u{627}')
}

/// The box of every character of `galley`; `None` when its glyphs are its
/// characters, as without text written right to left.
fn char_boxes(galley: &Galley) -> Option<Vec<CharBox>> {
    map_chars(galley).map(|map| map.boxes)
}

/// The boxes of the characters of a galley, and what finding them took.
struct CharMap {
    boxes: Vec<CharBox>,
    /// Characters placed and glyphs looked at.
    #[cfg(test)]
    steps: usize,
}

fn map_chars(galley: &Galley) -> Option<CharMap> {
    let text = &galley.job.text;
    if text.is_ascii() {
        return None;
    }
    let total: usize = galley
        .rows
        .iter()
        .map(|row| row.char_count_including_newline().0)
        .sum();
    // A cluster can also be drawn with more glyphs than it has characters.
    if total == char_count(galley) && !text.chars().any(right_to_left) {
        return None;
    }
    let mut glyphs = Vec::new();
    // Where the glyphs of each line of text end, and on which line.
    let mut breaks = Vec::new();
    for (line, placed) in galley.rows.iter().enumerate() {
        glyphs.extend((0..placed.row.glyphs.len()).map(|index| (line, index)));
        if placed.ends_with_newline {
            breaks.push((glyphs.len(), line));
        }
    }
    let chars: Vec<char> = text.chars().collect();
    // Where each section ends: a run never goes on past it.
    let mut cuts = Vec::with_capacity(galley.job.sections.len());
    let mut count = 0;
    for section in &galley.job.sections {
        let range = section.byte_range.start.0..section.byte_range.end.0;
        count += text.get(range).map_or(0, |part| part.chars().count());
        cuts.push(count);
    }
    let last = (glyphs.len(), galley.rows.len().saturating_sub(1));
    let mut aligner = Aligner {
        galley,
        boxes: vec![CharBox::default(); chars.len()],
        limit: ATTEMPT_STEPS * (chars.len() + glyphs.len()) + SPARE_STEPS,
        steps: 0,
        chars,
        glyphs,
    };
    // The lines of the text and those of the glyphs are paired one by one, so
    // whatever does not fit on one line has no effect on the next.
    let mut from = 0;
    let mut glyph = 0;
    let mut cut = 0;
    let ends: Vec<usize> = (0..aligner.chars.len())
        .filter(|at| aligner.chars[*at] == '\n')
        .chain([aligner.chars.len()])
        .collect();
    for (index, to) in ends.into_iter().enumerate() {
        let (glyph_end, line) = breaks.get(index).copied().unwrap_or(last);
        let glyph_end = glyph_end.max(glyph);
        aligner.line(from..to, glyph..glyph_end, &cuts, &mut cut);
        if let Some(line_break) = aligner.boxes.get_mut(to) {
            *line_break = line_end(galley, line);
        }
        from = to + 1;
        glyph = glyph_end;
    }
    Some(CharMap {
        boxes: aligner.boxes,
        #[cfg(test)]
        steps: aligner.steps,
    })
}

struct Aligner<'a> {
    galley: &'a Galley,
    /// Line and index on it of every glyph.
    glyphs: Vec<(usize, usize)>,
    chars: Vec<char>,
    boxes: Vec<CharBox>,
    steps: usize,
    /// Steps after which no more runs are looked for.
    limit: usize,
}

impl Aligner<'_> {
    /// Aligns the characters of one line of text with its glyphs. Each turn
    /// places at least one character.
    fn line(&mut self, chars: Range<usize>, glyphs: Range<usize>, cuts: &[usize], cut: &mut usize) {
        let (mut at, mut next) = (chars.start, glyphs.start);
        // Where the section being aligned starts on this line.
        let mut start = (at, next);
        let mut whole = false;
        while at < chars.end {
            while cuts.get(*cut).is_some_and(|end| *end <= at) {
                *cut += 1;
                (start, whole) = ((at, next), false);
            }
            let stop = cuts
                .get(*cut)
                .map_or(chars.end, |end| (*end).min(chars.end));
            self.steps += 1;
            let turned = right_to_left(self.chars[at])
                || next >= glyphs.end
                || self.glyph_char(next) != self.chars[at];
            let mut found = None;
            if turned {
                found = self.run(at, stop, next..glyphs.end);
                // The run may have begun with characters of no direction that
                // looked like the glyphs of its end.
                if found.is_none() && !whole {
                    whole = true;
                    found = self
                        .right_to_left_run(start.0..stop, start.1..glyphs.end)
                        .map(|after| (stop, after));
                }
            }
            match found {
                Some((to, after)) => {
                    at = to.max(at + 1);
                    next = after.max(next);
                }
                None => {
                    // An extra glyph of the cluster before is passed over.
                    if turned
                        && next + 1 < glyphs.end
                        && self.glyph_char(next + 1) == self.chars[at]
                    {
                        next += 1;
                    }
                    self.boxes[at] = if next < glyphs.end {
                        self.glyph_box(next, false)
                    } else {
                        self.after_glyphs(glyphs.clone())
                    };
                    at += 1;
                    next = (next + 1).min(glyphs.end);
                }
            }
        }
    }

    /// No more runs are looked for.
    fn spent(&self) -> bool {
        self.steps > self.limit
    }

    /// The end of the right-to-left run that starts at character `at` and the
    /// first of `glyphs`, at most `stop`, as character and glyph. The end is
    /// past `at`.
    fn run(&mut self, at: usize, stop: usize, glyphs: Range<usize>) -> Option<(usize, usize)> {
        let word = (at..stop)
            .find(|i| !right_to_left(self.chars[*i]) && !mark(self.chars[*i]))
            .unwrap_or(stop)
            .max(at + 1)
            .min(stop);
        // Most often a word: the characters around it have another font. With
        // one font for all of it, the rest of the section. Else anything.
        for end in [word, stop].into_iter().chain(word + 1..stop) {
            if self.spent() {
                return None;
            }
            if let Some(after) = self.right_to_left_run(at..end, glyphs.clone()) {
                return Some((end, after));
            }
        }
        None
    }

    /// Aligns `chars` as one right-to-left run, when the first of `glyphs` are
    /// one: its clusters from the last to the first, and an empty glyph for
    /// each character beyond the glyphs of the first cluster. Returns the
    /// glyph after them.
    fn right_to_left_run(&mut self, chars: Range<usize>, glyphs: Range<usize>) -> Option<usize> {
        if chars.is_empty() || chars.len() > glyphs.len() {
            return None;
        }
        let mut found: Vec<(usize, usize, CharBox)> = Vec::new();
        let mut next = glyphs.start;
        let mut end = chars.end;
        let mut merged = chars.end;
        let mut drawn = 0;
        while end > chars.start {
            let mut start = end - 1;
            while start > chars.start && mark(self.chars[start]) {
                start -= 1;
            }
            self.steps += end - start;
            if self.spent() {
                return None;
            }
            let base = self.chars[start];
            let mut area: Option<CharBox> = None;
            drawn = 0;
            while drawn < end - start && next < glyphs.end && self.glyph_char(next) == base {
                let glyph = self.glyph_box(next, true);
                let empty = glyph.right <= glyph.left;
                area = Some(match area {
                    // A mark is drawn with its base: the base has the width.
                    Some(area) if empty => area,
                    Some(area) if area.right <= area.left => glyph,
                    Some(area) => CharBox {
                        left: area.left.min(glyph.left),
                        right: area.right.max(glyph.right),
                        ..area
                    },
                    None => glyph,
                });
                next += 1;
                drawn += 1;
                if !empty {
                    break;
                }
            }
            match area {
                Some(area) => {
                    found.push((start, merged, area));
                    merged = start;
                }
                // Drawn together with the character before it.
                None if alef(base) && start > chars.start && self.chars[start - 1] == '\u{644}' => {
                }
                None => return None,
            }
            end = start;
        }
        for expected in chars.start + drawn..chars.end {
            self.steps += 1;
            let empty = next < glyphs.end && {
                let glyph = self.glyph_box(next, true);
                glyph.right <= glyph.left && self.glyph_char(next) == self.chars[expected]
            };
            if !empty {
                return None;
            }
            next += 1;
        }
        for (start, end, area) in found {
            self.boxes[start..end].fill(area);
        }
        Some(next)
    }

    fn glyph_char(&self, glyph: usize) -> char {
        let (line, index) = self.glyphs[glyph];
        self.galley.rows[line].row.glyphs[index].chr
    }

    fn glyph_box(&self, glyph: usize, right_to_left: bool) -> CharBox {
        let (line, index) = self.glyphs[glyph];
        let placed = &self.galley.rows[line];
        let glyph = &placed.row.glyphs[index];
        let left = placed.pos.x + glyph.pos.x;
        CharBox {
            line,
            left,
            right: left + glyph.advance_width.max(0.0),
            baseline: placed.pos.y + glyph.pos.y,
            ascent: glyph.font_ascent,
            height: glyph.font_height,
            right_to_left,
        }
    }

    /// A character with no glyph left for it: after the last of `glyphs`.
    fn after_glyphs(&self, glyphs: Range<usize>) -> CharBox {
        let Some(last) = glyphs.end.checked_sub(1) else {
            return CharBox::default();
        };
        let last = self.glyph_box(last, false);
        CharBox {
            left: last.right,
            ..last
        }
    }
}

/// The end of line `line` of `galley`.
fn line_end(galley: &Galley, line: usize) -> CharBox {
    let Some(placed) = galley.rows.get(line) else {
        return CharBox::default();
    };
    let end = placed.pos.x + placed.row.size.x;
    CharBox {
        line,
        left: end,
        right: end,
        ..CharBox::default()
    }
}

/// How many characters `galley` holds.
pub(super) fn char_count(galley: &Galley) -> usize {
    galley.job.text.chars().count()
}

/// Calls `each` with every part of the characters of every range: one per line
/// for text of one direction, more where a range is not drawn in one piece.
/// The ranges are in text order.
pub(super) fn for_ranges<T>(
    galley: &Galley,
    ranges: &[(usize, usize, T)],
    each: &mut dyn FnMut(&T, Part),
) {
    if ranges.is_empty() {
        return;
    }
    match char_boxes(galley) {
        Some(boxes) => {
            for (start, end, value) in ranges {
                box_parts(galley, &boxes, *start, *end, &mut |part| each(value, part));
            }
        }
        None => glyph_parts(galley, ranges, each),
    }
}

/// The parts of ranges when the glyphs are the characters, walked once.
fn glyph_parts<T>(galley: &Galley, ranges: &[(usize, usize, T)], each: &mut dyn FnMut(&T, Part)) {
    let mut next = 0;
    let mut start = 0;
    for placed in &galley.rows {
        let glyphs = &placed.row.glyphs;
        let end = start + glyphs.len();
        while ranges.get(next).is_some_and(|range| range.1 <= start) {
            next += 1;
        }
        for (from, to, value) in ranges[next..].iter().take_while(|range| range.0 < end) {
            let (from, to) = ((*from).max(start), (*to).min(end));
            if from >= to {
                continue;
            }
            let first = &glyphs[from - start];
            let last = &glyphs[to - start - 1];
            each(
                value,
                Part {
                    rect: Rect::from_min_max(
                        Pos2::new(placed.pos.x + first.pos.x, placed.pos.y),
                        Pos2::new(
                            placed.pos.x + last.max_x(),
                            placed.pos.y + placed.row.size.y,
                        ),
                    ),
                    room: first.pos.x,
                    baseline: placed.pos.y + first.pos.y,
                    ascent: first.font_ascent,
                    height: first.font_height,
                },
            );
        }
        start = end + usize::from(placed.ends_with_newline);
    }
}

/// The parts of characters `start..end` by their boxes: on each line, the
/// boxes that touch make one part.
fn box_parts(
    galley: &Galley,
    boxes: &[CharBox],
    start: usize,
    end: usize,
    each: &mut dyn FnMut(Part),
) {
    let mut rest = &boxes[start.min(boxes.len())..end.min(boxes.len())];
    while let Some(first) = rest.first() {
        let count = rest.iter().take_while(|b| b.line == first.line).count();
        let mut line: Vec<CharBox> = rest[..count]
            .iter()
            .copied()
            .filter(|b| b.right > b.left)
            .collect();
        rest = &rest[count..];
        line.sort_by(|a, b| a.left.total_cmp(&b.left));
        let mut parts: Vec<CharBox> = Vec::new();
        for next in line {
            match parts.last_mut() {
                Some(part) if next.left <= part.right + 1.0 => {
                    part.right = part.right.max(next.right);
                }
                _ => parts.push(next),
            }
        }
        for part in parts {
            let placed = &galley.rows[part.line];
            each(Part {
                rect: Rect::from_min_max(
                    Pos2::new(part.left, placed.pos.y),
                    Pos2::new(part.right, placed.pos.y + placed.row.size.y),
                ),
                room: part.left - placed.pos.x,
                baseline: part.baseline,
                ascent: part.ascent,
                height: part.height,
            });
        }
    }
}

/// The character of `galley` at `pos`, counting from the start of its text.
pub(super) fn char_at(galley: &Galley, pos: Vec2) -> usize {
    let Some(boxes) = char_boxes(galley) else {
        return galley.cursor_from_pos(pos).index.0;
    };
    let line = galley
        .rows
        .iter()
        .position(|row| pos.y < row.max_y())
        .unwrap_or(galley.rows.len().saturating_sub(1));
    // Beyond either edge of the line is its start or its end, whatever way its
    // words are written.
    let drawn = |b: &&CharBox| b.line == line && b.right > b.left;
    let left = boxes.iter().filter(drawn).map(|b| b.left).reduce(f32::min);
    let right = boxes.iter().filter(drawn).map(|b| b.right).reduce(f32::max);
    if left.is_some_and(|left| pos.x < left) {
        return boxes.iter().position(|b| drawn(&b)).unwrap_or(0);
    }
    if right.is_some_and(|right| pos.x > right) {
        return boxes
            .iter()
            .rposition(|b| drawn(&b))
            .map_or(0, |last| last + 1);
    }
    let distance = |b: &CharBox| (b.left - pos.x).max(pos.x - b.right).max(0.0);
    let nearest = boxes
        .iter()
        .enumerate()
        .filter(|(_, b)| b.line == line)
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)));
    let Some((at, found)) = nearest else {
        return boxes.len();
    };
    // Characters drawn together are passed together.
    let same = |b: &CharBox| b.line == line && b.left == found.left && b.right == found.right;
    let start = boxes[..at]
        .iter()
        .rposition(|b| !same(b))
        .map_or(0, |i| i + 1);
    let end = at + boxes[at..].iter().take_while(|b| same(b)).count();
    let left_half = pos.x < (found.left + found.right) / 2.0;
    if left_half == found.right_to_left {
        end
    } else {
        start
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{DOCUMENT_FACES, SVG_FONT_FACES};
    use eframe::egui::epaint::text::{
        FontData, FontDefinitions, Fonts, LayoutJob, TextFormat, TextOptions,
    };
    use eframe::egui::{Align, Color32, FontFamily, FontId};
    use std::sync::Arc;

    /// The most steps aligning `chars` characters with `glyphs` glyphs takes.
    fn allowed(chars: usize, glyphs: usize) -> usize {
        (ATTEMPT_STEPS + 2) * (chars + glyphs) + SPARE_STEPS
    }

    /// The font sets of the tests: egui's own, without any right-to-left
    /// glyph; the document faces before a face that has them, as in the app
    /// with a system font; that face alone, so that a whole text is one run;
    /// and a monospace face alone, which lacks nearly everything.
    fn font_sets() -> Vec<(&'static str, Fonts)> {
        let set = |faces: &[(&str, &'static [u8])]| {
            let mut fonts = FontDefinitions::default();
            for (name, bytes) in faces {
                fonts
                    .font_data
                    .insert((*name).to_owned(), Arc::new(FontData::from_static(bytes)));
            }
            let names: Vec<String> = faces.iter().map(|(name, _)| (*name).to_owned()).collect();
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                let mut chain = names.clone();
                if chain.is_empty() {
                    chain = fonts.families[&family].clone();
                }
                fonts.families.insert(family, chain);
            }
            fonts
        };
        let inter = DOCUMENT_FACES[0].face.expect("the document face");
        let dejavu = SVG_FONT_FACES[0];
        let mut lacking = set(&[]);
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            lacking.families.insert(family, vec!["Hack".to_owned()]);
        }
        [
            ("egui", set(&[])),
            ("document", set(&[inter, dejavu])),
            ("one face", set(&[dejavu])),
            ("lacking", lacking),
        ]
        .into_iter()
        .map(|(name, fonts)| (name, Fonts::new(TextOptions::default(), fonts)))
        .collect()
    }

    /// A text of several formats, laid out `width` wide.
    fn galley(fonts: &mut Fonts, parts: &[(String, u8)], width: f32, align: Align) -> Arc<Galley> {
        let mut job = LayoutJob::default();
        job.wrap.max_width = width;
        job.halign = align;
        for (text, style) in parts {
            let (font_id, space) = match style {
                1 => (FontId::monospace(12.0), 4.5),
                2 => (FontId::monospace(10.0), 4.5),
                3 => (FontId::proportional(21.0), 0.0),
                _ => (FontId::proportional(14.0), 0.0),
            };
            let format = TextFormat {
                font_id,
                color: Color32::from_gray(100 + style),
                line_height: Some(21.7),
                ..Default::default()
            };
            job.sections.push(eframe::egui::text::LayoutSection {
                leading_space: space,
                byte_range: eframe::egui::text::ByteIndex(job.text.len())
                    ..eframe::egui::text::ByteIndex(job.text.len() + text.len()),
                format,
            });
            job.text.push_str(text);
        }
        fonts.with_pixels_per_point(1.0).layout_job(job)
    }

    /// Everything that must hold of any galley.
    #[track_caller]
    fn check(galley: &Galley, case: &str) {
        let chars = char_count(galley);
        let glyphs: usize = galley.rows.iter().map(|row| row.row.glyphs.len()).sum();
        if let Some(map) = map_chars(galley) {
            assert_eq!(map.boxes.len(), chars, "{case}");
            let allowed = allowed(chars, glyphs);
            assert!(map.steps <= allowed, "{case}: {} of {allowed}", map.steps);
            for found in &map.boxes {
                assert!(found.line < galley.rows.len().max(1), "{case}: {found:?}");
                assert!(
                    found.left.is_finite() && found.right >= found.left,
                    "{case}"
                );
            }
        }
        let ranges = [(0, chars, ()), (chars / 2, chars, ())];
        for_ranges(galley, &ranges, &mut |(), part| {
            assert!(part.rect.is_finite(), "{case}: {:?}", part.rect);
        });
        for x in [-50.0, 0.0, 40.0, 5000.0] {
            for y in [-10.0, 5.0, 30.0, 5000.0] {
                assert!(char_at(galley, Vec2::new(x, y)) <= chars, "{case}");
            }
        }
    }

    /// A deterministic source of choices.
    struct Choices(u64);

    impl Choices {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }
    }

    const PIECES: &[&str] = &[
        "\u{2764}\u{fe0f}",
        "\u{1f469}\u{200d}\u{1f469}\u{200d}\u{1f467}",
        "\u{1f468}\u{1f3fd}\u{200d}\u{1f4bb}",
        "\u{1f1e7}\u{1f1f7}",
        "1\u{fe0f}\u{20e3}",
        "\u{1f600}",
        "\u{fe0e}",
        "\u{200d}",
        "\u{200c}",
        "\u{200b}",
        "\u{200f}",
        "\u{202e}",
        "\u{2067}",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
        "\u{5d0}",
        "\u{5d0}\u{5d0}\u{5d0}\u{5d0}",
        "\u{5e9}\u{5c1}\u{5b8}\u{5dc}\u{5d5}\u{5b9}\u{5dd}",
        "\u{5b8}\u{5b9}",
        "\u{645}\u{631}\u{62d}\u{628}\u{627}",
        "\u{644}\u{627}\u{644}\u{627}",
        "\u{627}\u{644}\u{644}\u{651}\u{64e}\u{647}",
        "\u{fedf}\u{fe8e}",
        "\u{710}\u{712}",
        "\u{1e900}\u{1e922}",
        "e\u{301}",
        "\u{301}\u{302}\u{303}",
        "\u{6f22}\u{5b57}",
        "\u{e01}\u{e33}",
        "\u{915}\u{94d}\u{937}\u{93f}",
        "latin",
        "308",
        "\u{661}\u{662}\u{663}",
        " ",
        "  ",
        "\u{a0}",
        "\t",
        "\n",
        "\n\n",
        "\r",
        "(",
        ")",
        ".",
        "\u{2014}",
        "-",
        "\u{fffd}",
        "\u{10ffff}",
        "\u{0}",
    ];

    #[test]
    fn texts_that_once_never_ended_are_mapped() {
        let part = |text: &str, style: u8| (text.to_owned(), style);
        let cases = [
            vec![
                part("\u{2764}\u{fe0f} \u{5e9}\u{5dc}\u{5d5}\u{5dd}", 0),
                part("\n", 0),
                part("second ", 0),
                part("x", 1),
            ],
            vec![
                part(
                    "\u{1f469}\u{200d}\u{1f469}\u{200d}\u{1f467}284 \u{5e9}\u{5dc}\u{5d5}\u{5dd}287 ",
                    0,
                ),
                part("\n", 0),
                part("\u{645}\u{631}\u{62d}\u{628}\u{627}308", 2),
            ],
        ];
        for (name, mut fonts) in font_sets() {
            for parts in &cases {
                for width in [f32::INFINITY, 400.0, 60.0, 1.0] {
                    let galley = galley(&mut fonts, parts, width, Align::Min);
                    check(&galley, &format!("{name}: {parts:?} at {width}"));
                }
            }
        }
    }

    #[test]
    fn any_mix_of_scripts_marks_breaks_and_formats_is_mapped_in_bounded_steps() {
        const CASES: usize = 6_000;
        for (set, (name, mut fonts)) in font_sets().into_iter().enumerate() {
            let mut choices = Choices(0x9E37_79B9_7F4A_7C15 ^ (set as u64 + 1));
            for case in 0..CASES {
                let mut parts: Vec<(String, u8)> = Vec::new();
                for _ in 0..=choices.below(5) {
                    let mut text = String::new();
                    for _ in 0..choices.below(7) {
                        text.push_str(PIECES[choices.below(PIECES.len())]);
                    }
                    if choices.below(40) == 0 {
                        text = text.repeat(1 + choices.below(30));
                    }
                    parts.push((text, choices.below(4) as u8));
                }
                let width = [f32::INFINITY, 400.0, 90.0, 12.0][choices.below(4)];
                let align = [Align::Min, Align::Center, Align::Max][choices.below(3)];
                let galley = galley(&mut fonts, &parts, width, align);
                check(&galley, &format!("{name} {case}: {parts:?} at {width}"));
            }
        }
    }

    #[test]
    fn the_steps_of_a_mapping_grow_with_its_text() {
        // Texts where every prefix looks like a run until its very end.
        for unit in [
            "\u{5d0}",
            "\u{5d0}\u{5d0} ",
            "\u{5d0} ",
            "\u{5d0}\u{5b8}",
            "\u{644}\u{627}",
            "\u{2764}\u{fe0f}\u{5d0} ",
            "\u{5d0}\u{1f600}",
        ] {
            for (name, mut fonts) in font_sets() {
                let parts = [(unit.repeat(1500), 0)];
                let galley = galley(&mut fonts, &parts, 600.0, Align::Min);
                check(&galley, &format!("{name}: {unit:?}"));
            }
        }
    }

    #[test]
    fn a_word_beside_an_emoji_is_still_found() {
        let parts = [(
            "\u{2764}\u{fe0f} \u{5e9}\u{5dc}\u{5d5}\u{5dd} abc".to_owned(),
            0,
        )];
        let (_, mut fonts) = font_sets().swap_remove(1);
        let galley = galley(&mut fonts, &parts, f32::INFINITY, Align::Min);
        let map = map_chars(&galley).expect("right to left");
        // The letters of the word are drawn from its last to its first.
        let word: Vec<f32> = map.boxes[3..7].iter().map(|b| b.left).collect();
        assert!(word.windows(2).all(|pair| pair[1] < pair[0]), "{word:?}");
        let after: Vec<f32> = map.boxes[8..11].iter().map(|b| b.left).collect();
        assert!(after[0] > word[0], "{after:?} follows {word:?}");
        assert!(after.windows(2).all(|pair| pair[0] < pair[1]), "{after:?}");
    }
}
