//! Plain text in lines of one height: a message of the user, a command, an
//! output, the lines of a change.
//!
//! Lines are broken to the width when it changes and only the visible ones are
//! painted, so a long text costs what is on screen. Text can grow at its end.

use std::ops::Range;

use eframe::egui::{
    self, text::LayoutJob, Align2, Color32, CornerRadius, FontId, Id, Key, Modifiers, Pos2, Rangef,
    Rect, Sense, TextFormat, Ui,
};

use super::escape::{cut, Shown};
use super::numbered::{self, LABEL_ROOM};
use crate::diff_view::{marker_color, text_color, CellKind};
use crate::rendered_view::document::folded;
use crate::theme;

/// Width of a digit of a line number.
const DIGIT: f32 = 7.0;
/// Room for the mark of a changed line, between its number and its text.
const MARKER_WIDTH: f32 = 32.0;
/// How far the color of a changed line reaches beside the text, to the edge
/// of its box.
const BLEED: f32 = 13.0;
const NUMBER: Color32 = Color32::from_rgb(0x7F, 0x88, 0x98);

/// The ground of code in a line of words.
const CODE: Color32 = Color32::from_rgb(0x15, 0x18, 0x1E);

/// Parts of a text with a color of their own, in order and apart.
pub(super) type Colors = Vec<(Range<usize>, Color32)>;

#[derive(Clone, Debug)]
pub(super) struct Style {
    pub(super) font: FontId,
    pub(super) row: f32,
    pub(super) color: Color32,
    /// Breaks between words where it can.
    pub(super) words: bool,
    /// Room for the line numbers and the mark of a change.
    pub(super) gutter: bool,
}

impl Style {
    pub(super) fn code() -> Self {
        Self {
            font: FontId::monospace(12.5),
            row: 19.0,
            color: theme::TEXT_SECONDARY,
            words: false,
            gutter: false,
        }
    }

    pub(super) fn change() -> Self {
        Self {
            gutter: true,
            row: 20.0,
            ..Self::code()
        }
    }

    pub(super) fn reading(color: Color32) -> Self {
        Self {
            font: crate::render::document_font(15.0, false, false),
            row: 23.0,
            color,
            words: true,
            gutter: false,
        }
    }

    pub(super) fn small(color: Color32) -> Self {
        Self {
            font: crate::render::document_font(12.5, false, false),
            row: 18.0,
            color,
            words: true,
            gutter: false,
        }
    }
}

fn tint(kind: CellKind) -> Option<Color32> {
    match kind {
        CellKind::Added => Some(theme::SUCCESS.gamma_multiply(0.12)),
        CellKind::Removed => Some(theme::ERROR.gamma_multiply(0.12)),
        _ => None,
    }
}

struct Line {
    range: Range<usize>,
    kind: CellKind,
    numbers: [Option<u32>; 2],
}

struct Row {
    range: Range<usize>,
    line: u32,
    first: bool,
}

pub(super) struct TextBlock {
    style: Style,
    text: String,
    marks: Vec<Range<usize>>,
    colors: Colors,
    /// Parts with a ground of their own, in order and apart.
    grounds: Colors,
    /// Parts that are code, in order and apart.
    code: Vec<Range<usize>>,
    /// Words that stand for an image, in order and apart.
    labels: Vec<Range<usize>>,
    lines: Vec<Line>,
    rows: Vec<Row>,
    /// Lines that `rows` has.
    broken: usize,
    width: f32,
    widest: f32,
    ascii: Option<[f32; 128]>,
    /// The end that stays and the one that moves, in bytes.
    selection: Option<(usize, usize)>,
}

/// What the user did in a block.
#[derive(Default)]
pub(super) struct BlockOutput {
    /// The pointer selects this far above (negative) or below the screen.
    pub(super) selecting: Option<f32>,
    pub(super) pressed: bool,
}

fn label_at(labels: &[Range<usize>], at: usize) -> Option<Range<usize>> {
    let next = labels.partition_point(|label| label.end <= at);
    let label = labels.get(next).filter(|label| label.start <= at);
    label.cloned()
}

impl TextBlock {
    pub(super) fn new(style: Style) -> Self {
        Self {
            style,
            text: String::new(),
            marks: Vec::new(),
            colors: Vec::new(),
            grounds: Vec::new(),
            code: Vec::new(),
            labels: Vec::new(),
            lines: Vec::new(),
            rows: Vec::new(),
            broken: 0,
            width: 0.0,
            widest: 0.0,
            ascii: None,
            selection: None,
        }
    }

    pub(super) fn of(style: Style, text: &str) -> Self {
        let mut block = Self::new(style);
        block.push(text);
        block
    }

    pub(super) fn revealed(style: Style, shown: Shown) -> Self {
        let mut block = Self::new(style);
        block.push(&shown.text);
        block.marks = shown.marks;
        block
    }

    /// Adds whole lines.
    pub(super) fn push(&mut self, text: &str) {
        for line in text.split('\n') {
            self.push_line(CellKind::Context, [None, None], line);
        }
    }

    pub(super) fn push_line(&mut self, kind: CellKind, numbers: [Option<u32>; 2], text: &str) {
        if !self.lines.is_empty() {
            self.text.push('\n');
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.lines.push(Line {
            range: start..self.text.len(),
            kind,
            numbers,
        });
    }

    pub(super) fn push_shown(&mut self, kind: CellKind, numbers: [Option<u32>; 2], shown: Shown) {
        self.push_line(kind, numbers, &shown.text);
        let start = self.text.len() - shown.text.len();
        let moved = shown
            .marks
            .into_iter()
            .map(|mark| mark.start + start..mark.end + start);
        self.marks.extend(moved);
    }

    /// Keeps the first `count` lines.
    pub(super) fn truncate(&mut self, count: usize) {
        if count >= self.lines.len() {
            return;
        }
        let end = count
            .checked_sub(1)
            .map_or(0, |last| self.lines[last].range.end);
        self.text.truncate(end);
        cut(&mut self.colors, end);
        cut(&mut self.grounds, end);
        self.lines.truncate(count);
        self.broken = self.broken.min(count);
        let kept = self
            .rows
            .partition_point(|row| (row.line as usize) < self.broken);
        self.rows.truncate(kept);
        if self
            .selection
            .is_some_and(|(from, to)| from.max(to) > self.text.len())
        {
            self.selection = None;
        }
    }

    /// Gives parts of the text a color. Escapes keep theirs.
    pub(super) fn color(&mut self, colors: Colors) {
        self.colors = colors;
    }

    /// Adds whole lines with colors of their own: that of parts of their text,
    /// and of the ground of parts.
    pub(super) fn push_colored(&mut self, text: &str, colors: Colors, grounds: Colors) {
        self.push(text);
        let start = self.text.len() - text.len();
        let moved =
            |(part, color): (Range<usize>, Color32)| (part.start + start..part.end + start, color);
        self.colors.extend(colors.into_iter().map(moved));
        self.grounds.extend(grounds.into_iter().map(moved));
    }

    #[cfg(test)]
    pub(super) fn tones(&self) -> (&Colors, &Colors) {
        (&self.colors, &self.grounds)
    }

    /// Shows parts of the text as code. It is not laid out yet.
    pub(super) fn set_code(&mut self, code: Vec<Range<usize>>) {
        self.code = code;
    }

    /// Shows parts of the text as the images that they stand for. It is not
    /// laid out yet.
    pub(super) fn set_labels(&mut self, mut labels: Vec<Range<usize>>) {
        let apart = |label: &Range<usize>| {
            let mut code = self.code.iter();
            !code.any(|part| part.start < label.end && label.start < part.end)
        };
        labels.retain(apart);
        self.labels = labels;
    }

    fn code_font(&self) -> FontId {
        FontId::monospace((self.style.font.size * 0.87).round())
    }

    /// Whether something in it was written out because it would not show.
    pub(super) fn has_marks(&self) -> bool {
        !self.marks.is_empty()
    }

    /// The lines with their places in the text.
    pub(super) fn parts(&self) -> impl Iterator<Item = (CellKind, Range<usize>)> + '_ {
        self.lines
            .iter()
            .map(|line| (line.kind, line.range.clone()))
    }

    pub(super) fn lines(&self) -> usize {
        self.lines.len()
    }

    pub(super) fn rows(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn row_height(&self) -> f32 {
        self.style.row
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn height(&self) -> f32 {
        self.rows.len() as f32 * self.style.row
    }

    /// The width that the text takes, up to the one it was laid out for.
    pub(super) fn used_width(&self) -> f32 {
        self.widest.ceil()
    }

    fn gutter(&self) -> f32 {
        if !self.style.gutter {
            0.0
        } else {
            self.number_width() + MARKER_WIDTH
        }
    }

    /// Room for the numbers of the lines, which rise.
    fn number_width(&self) -> f32 {
        if !self.has_numbers() {
            return 0.0;
        }
        let numbers = self.lines.iter().rev().take(8);
        let most = numbers.filter_map(|line| line.numbers[1].max(line.numbers[0]));
        let digits = most.max().map_or(1, |most| most.max(1).ilog10() + 1);
        (digits as f32 * DIGIT).max(20.0)
    }

    pub(super) fn has_numbers(&self) -> bool {
        // The first line of a change is its header, which has none.
        self.lines
            .iter()
            .take(8)
            .any(|line| line.numbers != [None, None])
    }

    /// Breaks the lines that are new, or all for another width. Returns the
    /// height.
    pub(super) fn lay_out(&mut self, ui: &Ui, width: f32) -> f32 {
        if (width - self.width).abs() > 0.5 {
            self.width = width;
            self.rows.clear();
            self.broken = 0;
            self.widest = 0.0;
        }
        if self.broken < self.lines.len() {
            // Room for what rounding adds.
            let room = (width - self.gutter() - 2.0).max(self.style.font.size * 2.0);
            let code_font = self.code_font();
            let label_font = numbered::font();
            let style = &self.style;
            ui.fonts_mut(|fonts| {
                let ascii = *self.ascii.get_or_insert_with(|| {
                    std::array::from_fn(|at| fonts.glyph_width(&style.font, at as u8 as char))
                });
                for index in self.broken..self.lines.len() {
                    let line = &self.lines[index];
                    let text = &self.text[line.range.clone()];
                    let mut start = 0;
                    let mut used = 0.0;
                    // Where a word could end, and the width up to there.
                    let mut space = None;
                    let first = line.range.start;
                    let mut code = self.code.partition_point(|part| part.end <= first);
                    for (at, character) in text.char_indices() {
                        while self
                            .code
                            .get(code)
                            .is_some_and(|part| part.end <= first + at)
                        {
                            code += 1;
                        }
                        let part = self.code.get(code);
                        let is_code = part.is_some_and(|part| part.start <= first + at);
                        let label = label_at(&self.labels, first + at);
                        let edge = |of: fn(&Range<usize>) -> usize| {
                            label.as_ref().is_some_and(|label| of(label) == first + at)
                        };
                        let wide = match ascii.get(character as usize) {
                            // The brackets are the room around the words.
                            _ if edge(|label| label.start) => LABEL_ROOM[0],
                            _ if edge(|label| label.end - 1) => LABEL_ROOM[1],
                            _ if label.is_some() => fonts.glyph_width(&label_font, character),
                            _ if is_code => fonts.glyph_width(&code_font, character),
                            Some(width) => *width,
                            None => fonts.glyph_width(&style.font, character),
                        };
                        if used + wide > room && at > start {
                            let (end, before) = space
                                .filter(|(end, _)| *end > start && *end < at + 1)
                                .unwrap_or((at, used));
                            self.rows.push(Row {
                                range: line.range.start + start..line.range.start + end,
                                line: index as u32,
                                first: start == 0,
                            });
                            self.widest = self.widest.max(before);
                            start = end;
                            used -= before;
                            space = None;
                        }
                        used += wide;
                        if style.words && matches!(character, ' ' | '\t') && label.is_none() {
                            space = Some((at + character.len_utf8(), used));
                        }
                    }
                    self.widest = self.widest.max(used);
                    self.rows.push(Row {
                        range: line.range.start + start..line.range.end,
                        line: index as u32,
                        first: start == 0,
                    });
                }
            });
            self.broken = self.lines.len();
        }
        self.height()
    }

    fn row_job(&self, ui: &Ui, range: &Range<usize>, color: Color32) -> LayoutJob {
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        job.keep_trailing_whitespace = true;
        let mut mark = self.marks.partition_point(|mark| mark.end <= range.start);
        let mut tone = self
            .colors
            .partition_point(|(part, _)| part.end <= range.start);
        let mut code = self.code.partition_point(|part| part.end <= range.start);
        let mut at = range.start;
        while at < range.end {
            while self.code.get(code).is_some_and(|part| part.end <= at) {
                code += 1;
            }
            while self.marks.get(mark).is_some_and(|mark| mark.end <= at) {
                mark += 1;
            }
            while self
                .colors
                .get(tone)
                .is_some_and(|(part, _)| part.end <= at)
            {
                tone += 1;
            }
            if let Some(label) = label_at(&self.labels, at) {
                let end = label.end.min(range.end);
                self.add_label(ui, &mut job, &label, at..end);
                at = end;
                continue;
            }
            let mut format = TextFormat::simple(self.style.font.clone(), color);
            let mut end = range.end;
            let next = self.labels.partition_point(|label| label.end <= at);
            if let Some(label) = self.labels.get(next) {
                end = end.min(label.start);
            }
            if let Some((part, own)) = self.colors.get(tone) {
                if part.start <= at {
                    format.color = *own;
                    end = end.min(part.end);
                } else {
                    end = end.min(part.start);
                }
            }
            if let Some(part) = self.code.get(code) {
                if part.start <= at {
                    format.font_id = self.code_font();
                    end = end.min(part.end);
                } else {
                    end = end.min(part.start);
                }
            }
            if let Some(mark) = self.marks.get(mark) {
                if mark.start <= at {
                    format.color = theme::WARNING;
                    format.background = theme::WARNING.gamma_multiply(0.25);
                    end = end.min(mark.end);
                } else {
                    end = end.min(mark.start);
                }
            }
            job.append(&self.text[at..end], 0.0, format);
            at = end;
        }
        job
    }

    /// Adds the part of a label that is in one row. Its brackets take the room
    /// around the words and do not show.
    fn add_label(&self, ui: &Ui, job: &mut LayoutJob, label: &Range<usize>, part: Range<usize>) {
        let font = numbered::font();
        let [before, after] = LABEL_ROOM;
        for (at, letter) in self.text[part.clone()].char_indices() {
            let at = part.start + at;
            let room = match at {
                _ if at == label.start => Some(before),
                _ if at + 1 == label.end => Some(after),
                _ => None,
            };
            let mut format = TextFormat::simple(font.clone(), theme::INFO);
            let mut leading = 0.0;
            if let Some(room) = room {
                format.color = Color32::TRANSPARENT;
                let own = ui.fonts_mut(|fonts| fonts.glyph_width(&font, letter));
                leading = room - own;
            }
            job.append(letter.encode_utf8(&mut [0; 4]), leading, format);
        }
    }

    /// Paints what is inside the clip rectangle of `ui`, with the first line at
    /// `origin`.
    pub(super) fn paint(&mut self, ui: &mut Ui, origin: Pos2, id: Id) -> BlockOutput {
        let mut output = BlockOutput::default();
        let clip = ui.clip_rect();
        let row_height = self.style.row;
        let gutter = self.gutter();
        let area = Rect::from_min_size(origin, egui::vec2(self.width, self.height()));
        // Not a stop of Tab: a copy control beside it is.
        let mut sense = Sense::CLICK | Sense::DRAG;
        if ui.memory(|memory| memory.has_focus(id)) {
            // It has the keyboard after a press, and would lose it otherwise.
            sense |= Sense::FOCUSABLE;
        }
        let response = ui.interact(area.intersect(clip), id, sense);
        let left = origin.x + gutter;
        let row_at = |y: f32| {
            let row = ((y - origin.y) / row_height).floor().max(0.0) as usize;
            row.min(self.rows.len().saturating_sub(1))
        };
        let first = row_at(clip.top());
        let last = (row_at(clip.bottom()) + 1).min(self.rows.len());

        let pointer = response.interact_pointer_pos();
        let pressed =
            ui.input(|input| input.pointer.primary_pressed()) && response.contains_pointer();
        if let (Some(at), false) = (pointer, self.rows.is_empty()) {
            if pressed || response.dragged_by(egui::PointerButton::Primary) {
                let row = &self.rows[row_at(at.y)];
                let galley =
                    ui.painter()
                        .layout_job(self.row_job(ui, &row.range, self.style.color));
                let cursor = galley.cursor_from_pos(egui::vec2(at.x - left, 1.0));
                let text = &self.text[row.range.clone()];
                let at_byte = text
                    .char_indices()
                    .nth(cursor.index.0)
                    .map_or(text.len(), |(at, _)| at);
                let here = row.range.start + at_byte;
                let shift = ui.input(|input| input.modifiers.shift);
                self.selection = match self.selection {
                    Some((from, _)) if !pressed || shift => Some((from, here)),
                    _ => Some((here, here)),
                };
                if pressed {
                    ui.memory_mut(|memory| memory.request_focus(id));
                    output.pressed = true;
                }
                if at.y < clip.top() {
                    output.selecting = Some(at.y - clip.top());
                } else if at.y > clip.bottom() {
                    output.selecting = Some(at.y - clip.bottom());
                }
            }
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if ui.memory(|memory| memory.has_focus(id)) {
            if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::A)) {
                self.selection = Some((0, self.text.len()));
            }
            let copy = ui.input(|input| {
                input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Copy))
            });
            if let Some(text) = self.selected().filter(|_| copy) {
                ui.ctx().copy_text(text.to_owned());
            }
        }
        self.context_menu(&response);

        let selection = self
            .selection
            .map(|(from, to)| from.min(to)..from.max(to))
            .filter(|range| !range.is_empty());
        let painter = ui.painter().with_clip_rect(clip);
        for (index, row) in self.rows.iter().enumerate().take(last).skip(first) {
            let line = &self.lines[row.line as usize];
            let top = origin.y + index as f32 * row_height;
            let rect = Rect::from_min_size(
                egui::pos2(origin.x, top),
                egui::vec2(self.width, row_height),
            );
            let mut color = self.style.color;
            if self.style.gutter {
                color = text_color(line.kind);
                if let Some(tint) = tint(line.kind) {
                    let rect = rect.expand2(egui::vec2(BLEED, 0.0));
                    painter.rect_filled(rect, CornerRadius::ZERO, tint);
                }
                if row.first {
                    self.paint_gutter(&painter, rect, line, gutter);
                }
            }
            let galley = painter.layout_job(self.row_job(ui, &row.range, color));
            let count = |end: usize| self.text[row.range.start..end].chars().count();
            let x = |end: usize| {
                let cursor = egui::text::CCursor::new(count(end));
                galley.pos_from_cursor(cursor).left()
            };
            let ground = self
                .grounds
                .partition_point(|(part, _)| part.end <= row.range.start);
            let grounds = self.grounds[ground..].iter();
            for (part, color) in grounds.take_while(|(part, _)| part.start < row.range.end) {
                let from = left + x(part.start.max(row.range.start));
                let to = left + x(part.end.min(row.range.end));
                let ground = Rect::from_x_y_ranges(from..=to, top..=top + row_height);
                painter.rect_filled(ground, CornerRadius::ZERO, *color);
            }
            let code = self
                .code
                .partition_point(|part| part.end <= row.range.start);
            let code = self.code[code..].iter();
            for part in code.take_while(|part| part.start < row.range.end) {
                let from = left + x(part.start.max(row.range.start));
                let to = left + x(part.end.min(row.range.end));
                let ground = Rect::from_min_max(
                    egui::pos2(from - 2.0, top + 2.0),
                    egui::pos2(to + 2.0, top + row_height - 2.0),
                );
                painter.rect_filled(ground, CornerRadius::same(4), CODE);
            }
            let labels = self
                .labels
                .partition_point(|label| label.end <= row.range.start);
            let labels = self.labels[labels..].iter();
            let whole = |label: &&Range<usize>| label.start >= row.range.start;
            for label in labels.take_while(|label| label.end <= row.range.end) {
                if !whole(&label) {
                    continue;
                }
                // Where its first bracket begins is not where its room does.
                let words = left + x(label.start + 1);
                let last = left + x(label.end - 1);
                let own = ui.fonts_mut(|fonts| fonts.glyph_width(&numbered::font(), ']'));
                let place = Rect::from_min_max(
                    egui::pos2(words - LABEL_ROOM[0], top),
                    egui::pos2(last + own, top + row_height),
                );
                numbered::paint_label(&painter, place);
            }
            if let Some(range) = &selection {
                let (from, to) = (
                    range.start.max(row.range.start),
                    range.end.min(row.range.end),
                );
                let whole = range.start <= row.range.end && range.end > row.range.end;
                if from < to || (whole && from <= to) {
                    let (start, mut end) = (x(from), x(to));
                    if whole {
                        end += 5.0;
                    }
                    let [r, g, b] = theme::TERMINAL_SELECTION_BACKGROUND;
                    painter.rect_filled(
                        Rect::from_min_max(
                            egui::pos2(left + start, top),
                            egui::pos2(left + end, top + row_height),
                        ),
                        CornerRadius::ZERO,
                        Color32::from_rgb(r, g, b),
                    );
                }
            }
            let y = top + (row_height - galley.size().y) / 2.0;
            painter.galley(egui::pos2(left, y), galley, color);
        }
        output
    }

    fn paint_gutter(&self, painter: &egui::Painter, rect: Rect, line: &Line, gutter: f32) {
        if self.has_numbers() {
            // The number that the line has now, or had before it was removed.
            if let Some(number) = line.numbers[1].or(line.numbers[0]) {
                painter.text(
                    egui::pos2(rect.left() + gutter - MARKER_WIDTH, rect.center().y),
                    Align2::RIGHT_CENTER,
                    number.to_string(),
                    self.style.font.clone(),
                    NUMBER,
                );
            }
        }
        let mark = line.kind.marker();
        if !mark.is_empty() {
            painter.text(
                egui::pos2(
                    rect.left() + gutter - MARKER_WIDTH * 0.5 - 1.0,
                    rect.center().y,
                ),
                Align2::CENTER_CENTER,
                mark,
                self.style.font.clone(),
                marker_color(line.kind),
            );
        }
    }

    pub(super) fn selected(&self) -> Option<&str> {
        let (from, to) = self.selection?;
        (from != to).then(|| &self.text[from.min(to)..from.max(to)])
    }

    /// Selects the place number `nth` of `words`, which are in small letters
    /// and one line. Returns where it is from the top, as last laid out, or how
    /// many places there are.
    pub(super) fn find(&mut self, words: &str, nth: usize) -> Result<Rangef, usize> {
        let text = folded(&self.text);
        let Some((at, _)) = text.match_indices(words).nth(nth) else {
            return Err(text.matches(words).count());
        };
        // Small letters can take more or fewer bytes.
        let from = text[..at].chars().count();
        let byte = |count: usize| {
            let mut letters = self.text.char_indices();
            letters.nth(count).map_or(self.text.len(), |(at, _)| at)
        };
        let (start, end) = (byte(from), byte(from + words.chars().count()));
        self.selection = Some((start, end));
        let row = self.rows.partition_point(|row| row.range.start <= start);
        let top = row.saturating_sub(1) as f32 * self.style.row;
        Ok(Rangef::new(top, top + self.style.row))
    }

    pub(super) fn clear_selection(&mut self) {
        self.selection = None;
    }

    fn context_menu(&mut self, response: &egui::Response) {
        let id = response.id.with("menu");
        egui::Popup::menu(response)
            .id(id)
            .open_memory(
                response
                    .secondary_clicked()
                    .then_some(egui::SetOpenCommand::Bool(true)),
            )
            .at_pointer_fixed()
            .show(|ui| {
                let width = theme::context_menu_width(ui, &["Copy", "Select All"]);
                ui.set_width(width);
                let selected = self.selected().map(str::to_owned);
                let enabled = selected.is_some();
                let copy = theme::context_menu_action(ui, id.with("copy"), "Copy", enabled, width);
                if let Some(text) = selected.filter(|_| copy.activated) {
                    ui.ctx().copy_text(text);
                    ui.close();
                }
                let all = theme::context_menu_action(ui, id.with("all"), "Select All", true, width);
                if all.activated {
                    self.selection = Some((0, self.text.len()));
                    ui.close();
                }
            });
    }
}
