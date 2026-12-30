//! A document flattened into rows.
//!
//! The painter never walks the document tree: the parse worker turns it into a
//! [`Flow`], a flat list of rows that are small, independent and cheap to lay
//! out one by one, however the document nests. A long list, quote, table or
//! code block is many rows, and a paragraph longer than [`TEXT_ROW_BYTES`] is
//! cut at a word boundary. Everything is plain data, indexed, in one text
//! buffer, so building and dropping it happens off the UI thread.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use made_explorer::markup::links::{drive_path, LinkTarget};
use made_explorer::markup::model::{
    Align, Block, Dimension, Document, Image, Inline, List, Table, TableRow as ModelRow,
};
use made_explorer::markup::stream::{Local, MarkdownStream, NoteRef, Numbers};

use unicode_segmentation::GraphemeCursor;

use super::{
    HitKind, BLOCK_GAP, BODY_SIZE, BULLET_INDENT, DISCLOSURE_INDENT, FOOTNOTE_INDENT,
    LIST_BLOCK_GAP, QUOTE_INDENT,
};
use crate::rendered_images::{ImageSource, IMAGES_PER_DOCUMENT};
use crate::sanitize::sanitize_display;

/// No row, container or target.
pub(super) const NONE: u32 = u32::MAX;
/// Longest text of one row. A longer run of text is cut into several rows.
pub(super) const TEXT_ROW_BYTES: usize = 4096;
/// Most spans of one row. A run of more is cut like one with too much text.
pub(super) const TEXT_ROW_SPANS: usize = 1024;
/// How much text a span counts for, as laying it out costs its own shaping.
const SPAN_COST: usize = 12;
/// A hard line break ends a row once it holds this much text.
const BREAK_ROW_BYTES: usize = 512;
/// Images in one row.
const IMAGES_PER_ROW: usize = 64;
/// Lines of code in one row.
pub(super) const CODE_ROW_LINES: usize = 16;
/// Longest text, in bytes, and most cells and blocks of a table row that is
/// laid out as a row. A bigger one shows its cells one below the other.
const TABLE_ROW_BYTES: usize = 6000;
const TABLE_ROW_PARTS: usize = 256;
/// How far from its old place a row is looked for after an edit.
const REFIND_ROWS: usize = 4096;
/// Cells of a column whose width is measured: the widest ones by estimate.
pub(super) const COLUMN_SAMPLES: usize = 3;

// ── Data ────────────────────────────────────────────────────────────────────

/// Formatting of a span, as bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub(super) struct Style(u16);

impl Style {
    pub(super) const BOLD: Self = Self(1);
    pub(super) const ITALIC: Self = Self(1 << 1);
    pub(super) const STRIKE: Self = Self(1 << 2);
    pub(super) const UNDERLINE: Self = Self(1 << 3);
    pub(super) const CODE: Self = Self(1 << 4);
    pub(super) const KBD: Self = Self(1 << 5);
    pub(super) const SUB: Self = Self(1 << 6);
    pub(super) const SUP: Self = Self(1 << 7);
    pub(super) const LINK: Self = Self(1 << 8);

    pub(super) const fn has(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The styles that choose a font.
    pub(super) const fn bits(self) -> u16 {
        self.0
    }
}

/// A run of text with one formatting and at most one target.
#[derive(Debug, Clone, Copy)]
pub(super) struct Span {
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) target: u32,
    pub(super) style: Style,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// A run of text: spans `start..end`.
    Text { start: u32, end: u32 },
    /// Images: slots `start..end`.
    Images { start: u32, end: u32 },
    /// Lines `first..first + lines` of a code block.
    Code { code: u32, first: u32, lines: u32 },
    /// A thematic break.
    Rule,
    /// A row of a table.
    Table { table: u32, row: u32 },
}

pub(super) mod flag {
    /// Muted text: a quote or a level 6 heading.
    pub(crate) const MUTED: u8 = 1;
    /// A heading of level 1 or 2 ends here: its rule follows.
    pub(crate) const RULE: u8 = 1 << 1;
    /// Goes on with the text of the row before it.
    pub(crate) const CONTINUES: u8 = 1 << 2;
    /// The first footnote: a rule precedes it.
    pub(crate) const FOOTNOTES: u8 = 1 << 3;
    /// At least one text line tall: an empty list item or a summary.
    pub(crate) const LINE: u8 = 1 << 4;
    /// Text in bold: a header cell or a heading.
    pub(crate) const BOLD: u8 = 1 << 5;
    /// Text of a heading.
    pub(crate) const HEADING: u8 = 1 << 6;
}

/// One row of the flow, or of a table cell.
#[derive(Debug, Clone, Copy)]
pub(super) struct Row {
    pub(super) kind: Kind,
    /// Space above it.
    pub(super) gap: f32,
    /// Indent from the left edge of the column or cell.
    pub(super) left: f32,
    /// Width of its text on one line at body size, estimated.
    pub(super) width: f32,
    /// Text size relative to body text.
    pub(super) scale: f32,
    /// Innermost `details` whose content it is.
    pub(super) details: u32,
    /// Innermost block quote.
    pub(super) quote: u32,
    /// The `details` whose summary it is.
    pub(super) summary: u32,
    /// First of its list, footnote and disclosure markers.
    pub(super) markers: u32,
    pub(super) marker_count: u8,
    /// How many quotes, innermost first, start at this row.
    pub(super) quote_starts: u8,
    pub(super) flags: u8,
    pub(super) align: Option<Align>,
}

impl Row {
    pub(super) const fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum MarkerKind {
    Bullet { depth: u8 },
    Number(u64),
    Task { checked: bool },
    Disclosure(u32),
}

/// What is drawn beside the first row of an item.
#[derive(Debug, Clone, Copy)]
pub(super) struct Marker {
    pub(super) left: f32,
    pub(super) width: f32,
    pub(super) kind: MarkerKind,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Quote {
    pub(super) left: f32,
    pub(super) parent: u32,
}

#[derive(Debug, Clone)]
pub(super) struct DetailsInfo {
    /// The enclosing `details`.
    pub(super) parent: u32,
    /// Starts expanded.
    pub(super) open: bool,
    /// Rows of its content, outside table cells.
    pub(super) rows: Range<u32>,
    /// Row of its summary, or of the table row that holds it.
    pub(super) row: u32,
    /// The target that toggles it.
    pub(super) target: u32,
    /// Its summary as text and which one with that text it is. It names the
    /// same `details` again after an edit elsewhere in the document.
    pub(super) name: (Arc<str>, u32),
}

/// What activating a target does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    Link(LinkTarget),
    /// To a footnote, by number.
    Footnote(usize),
    /// Back to a reference of a footnote: number and occurrence.
    FootnoteBack(usize, usize),
    Toggle(u32),
    /// Copies the raw text of code block `index`.
    CopyCode(u32),
}

/// Something Tab reaches: a link, a footnote reference or a summary.
#[derive(Debug, Clone)]
pub(super) struct Target {
    pub(super) action: Action,
    pub(super) kind: HitKind,
    pub(super) raw: Arc<str>,
    pub(super) tooltip: Arc<str>,
    /// The row that shows it first.
    pub(super) row: u32,
    /// The innermost `details` it is in.
    pub(super) details: u32,
    /// Its column, when it is in a table.
    pub(super) column: u32,
    /// Nothing of it is shown, as for a link without text.
    pub(super) empty: bool,
}

/// An image of the document.
#[derive(Debug, Clone)]
pub(super) struct Slot {
    /// The image, in [`Flow::images`], or [`NONE`] for one that is not loaded.
    pub(super) image: u32,
    /// Identifies its source as written.
    print: u64,
    /// The path that its source names, when it begins with a drive letter. No
    /// document loads one; the owner of a document may.
    pub(super) drive: Option<Box<str>>,
    pub(super) alt: String,
    pub(super) width: Option<Dimension>,
    pub(super) height: Option<Dimension>,
    pub(super) align: Option<Align>,
    pub(super) target: u32,
}

#[derive(Debug, Clone)]
pub(super) struct Code {
    pub(super) language: Option<String>,
    /// Its text in the buffer.
    pub(super) text: Range<u32>,
    /// Its lines, in [`Flow::code_lines`].
    pub(super) lines: Range<u32>,
    /// Columns of its longest line of ASCII, whose width they give exactly.
    pub(super) columns: u32,
    /// The widest other line and its columns, by estimate.
    pub(super) rough: Option<(u32, u32)>,
    /// Identifies its language and text.
    pub(super) hash: u64,
    /// Target that copies the block's raw text, or [`NONE`] when empty.
    pub(super) copy_target: u32,
}

#[derive(Debug, Clone)]
pub(super) struct Cell {
    /// Its rows, in [`Flow::cell_rows`].
    pub(super) rows: Range<u32>,
}

#[derive(Debug, Clone)]
pub(super) struct TableRow {
    /// Its cells, in [`Flow::cells`].
    pub(super) cells: Range<u32>,
    pub(super) header: bool,
    pub(super) striped: bool,
    /// The last row of its table.
    pub(super) last: bool,
    /// Lines of text of its tallest cell, estimated.
    pub(super) lines: f32,
    /// The images in it, in [`Flow::slots`].
    pub(super) slots: Range<u32>,
}

#[derive(Debug, Clone)]
pub(super) struct FlowTable {
    pub(super) columns: u32,
    /// Per column, the cells to measure for its width.
    pub(super) samples: Vec<[u32; COLUMN_SAMPLES]>,
    /// The images in those cells, whose sizes its columns depend on.
    pub(super) images: Vec<u32>,
    /// The first part of the table it is a part of, which may be itself.
    pub(super) whole: u32,
    /// The rows of that table, in [`Flow::rows`]; none in a cell.
    pub(super) rows: Range<u32>,
}

/// A flattened document.
#[derive(Debug, Default)]
pub(super) struct Flow {
    pub(super) text: String,
    pub(super) spans: Vec<Span>,
    pub(super) rows: Vec<Row>,
    pub(super) cell_rows: Vec<Row>,
    pub(super) cells: Vec<Cell>,
    pub(super) table_rows: Vec<TableRow>,
    pub(super) tables: Vec<FlowTable>,
    pub(super) codes: Vec<Code>,
    /// What identifies each of them.
    pub(super) code_hashes: HashSet<u64>,
    pub(super) code_lines: Vec<(u32, u32)>,
    pub(super) slots: Vec<Slot>,
    /// The distinct images it may load, in document order.
    pub(super) images: Vec<Arc<ImageSource>>,
    /// It names more images than it may load.
    pub(super) images_withheld: bool,
    pub(super) details: Vec<DetailsInfo>,
    pub(super) quotes: Vec<Quote>,
    pub(super) markers: Vec<Marker>,
    pub(super) targets: Vec<Target>,
    /// Row of each leaf of the blocks, as [`Anchor::leaf`] counts them.
    ///
    /// [`Anchor::leaf`]: made_explorer::markup::model::Anchor::leaf
    leaf_rows: Vec<u32>,
    /// What each row shows, to find it again after an edit.
    pub(super) prints: Vec<u64>,
    /// Row of each footnote by its number.
    notes: HashMap<usize, u32>,
    /// Target of each footnote reference by number and occurrence.
    references: HashMap<(usize, usize), u32>,
    /// `details` by name.
    names: HashMap<(Arc<str>, u32), u32>,
}

impl Flow {
    /// Flattens `document`.
    pub(super) fn build(document: &Document) -> Self {
        let mut builder = Builder::default();
        for block in &document.blocks {
            builder.top(block);
        }
        for (index, note) in document.footnotes.iter().enumerate() {
            builder.note(index, note.number, note.references, &note.blocks);
        }
        builder.finish()
    }

    /// The row a fragment of `document` names.
    pub(super) fn anchor_row(&self, document: &Document, name: &str) -> Option<u32> {
        self.leaf_row(document.anchor(name)?.leaf)
    }

    /// The row of leaf `leaf` of the blocks.
    pub(super) fn leaf_row(&self, leaf: usize) -> Option<u32> {
        // A leaf that shows nothing is where the next row is.
        let last = (self.rows.len() as u32).saturating_sub(1);
        // An anchor after the last leaf names the end of the document.
        self.leaf_rows
            .get(leaf)
            .or(self.leaf_rows.last())
            .map(|row| (*row).min(last))
            .or((!self.rows.is_empty()).then_some(0))
    }

    /// The row of this flow that shows what `row` of `old` shows: the edit
    /// between the two left one end of the rows alone, or else the nearest row
    /// that looks the same is taken.
    pub(super) fn row_of(&self, old: &Self, row: u32) -> u32 {
        let (before, after) = (&old.prints, &self.prints);
        let row = row as usize;
        let same = before.iter().zip(after).take_while(|(a, b)| a == b).count();
        if row < same {
            return row as u32;
        }
        let from_end = before.len() - row;
        let same_end = before[same..]
            .iter()
            .rev()
            .zip(after[same..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if from_end <= same_end {
            return (after.len() - from_end) as u32;
        }
        let last = after.len().saturating_sub(1);
        let print = before[row];
        (0..=REFIND_ROWS)
            .flat_map(|distance| [row.checked_sub(distance), row.checked_add(distance)])
            .flatten()
            .find(|candidate| after.get(*candidate) == Some(&print))
            .unwrap_or_else(|| row.min(last)) as u32
    }

    pub(super) fn note_row(&self, number: usize) -> Option<u32> {
        self.notes.get(&number).copied()
    }

    /// The target that references footnote `number` for the `occurrence`th
    /// time.
    pub(super) fn reference(&self, number: usize, occurrence: usize) -> Option<u32> {
        self.references.get(&(number, occurrence)).copied()
    }

    pub(super) fn details_named(&self, name: &(Arc<str>, u32)) -> Option<u32> {
        self.names.get(name).copied()
    }

    /// The text of spans `start..end`.
    pub(super) fn span_text(&self, start: u32, end: u32) -> &str {
        let spans = &self.spans[start as usize..end as usize];
        match (spans.first(), spans.last()) {
            (Some(first), Some(last)) => &self.text[first.start as usize..last.end as usize],
            _ => "",
        }
    }

    /// Line `line` of `code`.
    pub(super) fn code_line(&self, code: &Code, line: u32) -> &str {
        let (start, end) = self.code_lines[(code.lines.start + line) as usize];
        &self.text[start as usize..end as usize]
    }

    pub(super) fn code_text(&self, code: &Code) -> &str {
        &self.text[code.text.start as usize..code.text.end as usize]
    }

    /// Gives back what building left unused.
    fn shrink(&mut self) {
        self.text.shrink_to_fit();
        self.spans.shrink_to_fit();
        self.rows.shrink_to_fit();
        self.cell_rows.shrink_to_fit();
        self.cells.shrink_to_fit();
        self.table_rows.shrink_to_fit();
        self.code_lines.shrink_to_fit();
        self.targets.shrink_to_fit();
        self.leaf_rows.shrink_to_fit();
    }

    /// Identifies what `row` shows.
    fn print(&self, row: &Row) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash_row(row, &mut hasher);
        hasher.finish()
    }

    fn hash_row(&self, row: &Row, hasher: &mut impl Hasher) {
        match row.kind {
            Kind::Text { start, end } => {
                0_u8.hash(hasher);
                self.span_text(start, end).hash(hasher);
            }
            Kind::Images { start, end } => {
                1_u8.hash(hasher);
                for slot in &self.slots[start as usize..end as usize] {
                    slot.print.hash(hasher);
                }
            }
            Kind::Code { code, first, lines } => {
                2_u8.hash(hasher);
                let code = &self.codes[code as usize];
                for line in first..first + lines {
                    self.code_line(code, line).hash(hasher);
                }
            }
            Kind::Rule => 3_u8.hash(hasher),
            Kind::Table { row, .. } => {
                4_u8.hash(hasher);
                let cells = self.table_rows[row as usize].cells.clone();
                for cell in &self.cells[cells.start as usize..cells.end as usize] {
                    for row in &self.cell_rows[cell.rows.start as usize..cell.rows.end as usize] {
                        self.hash_row(row, hasher);
                    }
                }
            }
        }
    }

    /// The images of `row`, nested tables included.
    pub(super) fn row_slots(&self, row: &Row) -> &[Slot] {
        let slots = match row.kind {
            Kind::Images { start, end } => start..end,
            Kind::Table { row, .. } => self.table_rows[row as usize].slots.clone(),
            Kind::Text { .. } | Kind::Code { .. } | Kind::Rule => return &[],
        };
        &self.slots[slots.start as usize..slots.end as usize]
    }

    /// How much text laying `row` out handles.
    pub(super) fn cost(&self, row: &Row) -> usize {
        match row.kind {
            Kind::Text { start, end } => {
                self.span_text(start, end).len() + (end - start) as usize * SPAN_COST
            }
            Kind::Images { start, end } => {
                self.slots[start as usize..end as usize]
                    .iter()
                    .map(|slot| slot.alt.len())
                    .sum::<usize>()
                    + 1
            }
            Kind::Code { .. } | Kind::Rule => 1,
            Kind::Table { row, .. } => {
                let row = &self.table_rows[row as usize];
                self.cells[row.cells.start as usize..row.cells.end as usize]
                    .iter()
                    .flat_map(|cell| {
                        &self.cell_rows[cell.rows.start as usize..cell.rows.end as usize]
                    })
                    .map(|row| self.cost(row))
                    .sum::<usize>()
                    + 1
            }
        }
    }
}

/// The estimated advance of `c` relative to the font size.
fn em(c: char) -> f32 {
    match c {
        'i' | 'l' | 'j' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.28,
        't' | 'f' | 'r' | ' ' | '(' | ')' | '[' | ']' | '/' => 0.36,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 0.88,
        'A'..='Z' | '0'..='9' => 0.66,
        _ if c.is_ascii() => 0.57,
        _ if wide(c) => 1.0,
        _ => 0.6,
    }
}

/// A character about two columns wide in a monospace font.
pub(super) fn wide(c: char) -> bool {
    matches!(
        u32::from(c),
        0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF
            | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

/// The columns of `c` in a code block.
pub(super) fn columns(c: char) -> u32 {
    match c {
        '\t' => 4,
        _ if c.is_ascii() => 1,
        _ if wide(c) => 2,
        _ => 1,
    }
}

// ── Building ────────────────────────────────────────────────────────────────

/// Where a block is placed.
#[derive(Debug, Clone, Copy)]
struct Place {
    left: f32,
    details: u32,
    quote: u32,
    muted: bool,
    bold: bool,
    align: Option<Align>,
    list_depth: u8,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            left: 0.0,
            details: NONE,
            quote: NONE,
            muted: false,
            bold: false,
            align: None,
            list_depth: 0,
        }
    }
}

/// Text formatting while inlines are walked.
#[derive(Debug, Clone, Copy)]
struct Format {
    style: Style,
    target: u32,
}

impl Default for Format {
    fn default() -> Self {
        Self {
            style: Style::default(),
            target: NONE,
        }
    }
}

/// A run of inlines that becomes rows.
#[derive(Debug, Clone, Copy)]
struct Run {
    place: Place,
    scale: f32,
    flags: u8,
    summary: u32,
    align: Option<Align>,
    /// First span of the row being filled.
    span: u32,
    /// First byte of its text.
    text: usize,
    /// First image of the row being filled.
    slot: u32,
    width: f32,
    /// First target of the run.
    target: u32,
    /// The row being filled goes on with the text of the one before it.
    continues: bool,
    started: bool,
}

#[derive(Default)]
struct Builder {
    flow: Flow,
    /// The images seen, by key.
    images: HashMap<[u8; 32], u32>,
    /// Rows of the table cell being built, when there is one.
    cell: Option<Vec<Row>>,
    /// Column of the outermost table cell being built.
    column: Option<u32>,
    /// What the next row takes: its gap, markers, quote starts and flags.
    gap: f32,
    markers: Vec<Marker>,
    quote_starts: u8,
    flags: u8,
    names: HashMap<Arc<str>, u32>,
    /// The footnotes are being built.
    notes: bool,
    /// Blocks of the document built, those in others not counted.
    blocks: usize,
    /// The numbers of the footnotes in what is built, when it is a part of a
    /// document that grows: a hash of all of a code block is not made then.
    local: Option<Local>,
    /// The footnote references built, in order.
    references: Vec<(usize, usize)>,
}

impl Builder {
    fn finish(mut self) -> Flow {
        for (index, details) in self.flow.details.iter().enumerate() {
            self.flow.names.insert(details.name.clone(), index as u32);
        }
        self.flow.code_hashes = self.flow.codes.iter().map(|code| code.hash).collect();
        let prints = self.flow.rows.iter().map(|row| self.flow.print(row));
        self.flow.prints = prints.collect();
        self.flow.shrink();
        self.flow
    }

    /// The next block of the document.
    fn top(&mut self, block: &Block) {
        let gap = if self.blocks == 0 {
            0.0
        } else {
            match block {
                Block::Heading { level: 1 | 2, .. } => 22.0,
                Block::Heading { .. } => 16.0,
                _ => BLOCK_GAP,
            }
        };
        self.blocks += 1;
        self.block(block, &Place::default(), gap);
    }

    /// Footnote `number`, at `index` among them.
    fn note(&mut self, index: usize, number: usize, references: usize, blocks: &[Block]) {
        self.notes = true;
        let row = self.flow.rows.len() as u32;
        self.flow.notes.insert(number, row);
        self.markers.push(Marker {
            left: 0.0,
            width: FOOTNOTE_INDENT,
            kind: MarkerKind::Number(number as u64),
        });
        if index == 0 {
            self.flags = flag::FOOTNOTES;
        }
        let place = Place {
            left: FOOTNOTE_INDENT,
            ..Place::default()
        };
        let gap = if index == 0 { 26.0 } else { LIST_BLOCK_GAP };
        self.footnote((number, references), blocks, &place, gap);
    }

    /// The main row that shows what is being built.
    fn owner(&self) -> u32 {
        self.flow.rows.len() as u32
    }

    fn push(&mut self, kind: Kind, place: &Place, shape: RowShape) {
        let markers = self.flow.markers.len() as u32;
        let marker_count = self.markers.len().min(usize::from(u8::MAX)) as u8;
        self.flow
            .markers
            .extend(self.markers.drain(..).take(usize::from(marker_count)));
        let row = Row {
            kind,
            gap: std::mem::take(&mut self.gap),
            left: place.left,
            width: shape.width,
            scale: shape.scale,
            details: place.details,
            quote: place.quote,
            summary: shape.summary,
            markers,
            marker_count,
            quote_starts: std::mem::take(&mut self.quote_starts),
            flags: std::mem::take(&mut self.flags)
                | shape.flags
                | if place.muted { flag::MUTED } else { 0 },
            align: shape.align,
        };
        match self.cell.as_mut() {
            Some(rows) => rows.push(row),
            None => self.flow.rows.push(row),
        }
    }

    fn block(&mut self, block: &Block, place: &Place, gap: f32) {
        self.gap = self.gap.max(gap);
        let leaf = match block {
            Block::Paragraph { .. }
            | Block::Heading { .. }
            | Block::CodeBlock { .. }
            | Block::ThematicBreak => true,
            Block::Details(details) => !details.summary.is_empty(),
            Block::BlockQuote(_) | Block::List(_) | Block::Table(_) => false,
        };
        if leaf && !self.notes {
            let row = self.owner();
            self.flow.leaf_rows.push(row);
        }
        match block {
            Block::Paragraph { align, content } => {
                let run = self.run(place, 1.0, 0, NONE, place.align.or(*align));
                self.inlines(run, content, &[]);
            }
            Block::Heading {
                level,
                align,
                content,
                ..
            } => {
                let (scale, flags) = heading(*level);
                let run = self.run(place, scale, flags, NONE, place.align.or(*align));
                self.inlines(run, content, &[]);
            }
            Block::CodeBlock { language, text } => self.code(language.as_deref(), text, place),
            Block::BlockQuote(children) => {
                let quote = self.flow.quotes.len() as u32;
                self.flow.quotes.push(Quote {
                    left: place.left,
                    parent: place.quote,
                });
                let inner = Place {
                    left: place.left + QUOTE_INDENT,
                    quote,
                    muted: true,
                    ..*place
                };
                self.quote_starts = self.quote_starts.saturating_add(1);
                for (index, child) in children.iter().enumerate() {
                    let gap = if index == 0 {
                        0.0
                    } else {
                        LIST_BLOCK_GAP + 2.0
                    };
                    self.block(child, &inner, gap);
                }
            }
            Block::List(list) => self.list(list, place),
            Block::ThematicBreak => self.push(Kind::Rule, place, RowShape::default()),
            Block::Table(table) => self.table(table, place),
            Block::Details(details) => {
                let index = self.details(details, place);
                let inner = Place {
                    left: place.left + DISCLOSURE_INDENT,
                    details: index,
                    ..*place
                };
                let start = self.flow.rows.len() as u32;
                for child in &details.blocks {
                    self.block(child, &inner, LIST_BLOCK_GAP + 2.0);
                }
                let end = self.flow.rows.len() as u32;
                if self.cell.is_none() {
                    self.flow.details[index as usize].rows = start..end;
                }
            }
        }
    }

    /// The summary of a `details`; returns its index.
    fn details(&mut self, details: &made_explorer::markup::model::Details, place: &Place) -> u32 {
        let index = self.flow.details.len() as u32;
        let mut label = String::new();
        plain_text(&details.summary, &mut label);
        if label.trim().is_empty() && details.summary.is_empty() {
            label = "Details".to_owned();
        }
        let label: Arc<str> = label.into();
        let seen = self.names.entry(Arc::clone(&label)).or_insert(0);
        let name = (Arc::clone(&label), *seen);
        *seen += 1;
        let row = self.owner();
        self.flow.details.push(DetailsInfo {
            parent: place.details,
            open: details.open,
            rows: row..row,
            row,
            target: self.flow.targets.len() as u32,
            name,
        });
        self.markers.push(Marker {
            left: place.left,
            width: DISCLOSURE_INDENT,
            kind: MarkerKind::Disclosure(index),
        });
        let (scale, flags) = match &details.heading {
            Some(title) => heading(title.level),
            None => (1.0, 0),
        };
        let inner = Place {
            left: place.left + DISCLOSURE_INDENT,
            ..*place
        };
        let run = self.run(&inner, scale, flags | flag::LINE, index, place.align);
        let tooltip: Arc<str> = sanitize_display(&label, 120).into();
        self.target(
            Action::Toggle(index),
            HitKind::Summary,
            label,
            tooltip,
            place.details,
        );
        let fallback = [Inline::Text("Details".to_owned())];
        let content = if details.summary.is_empty() {
            &fallback[..]
        } else {
            &details.summary[..]
        };
        self.inlines(run, content, &[]);
        index
    }

    fn list(&mut self, list: &List, place: &Place) {
        let indent = match list.start {
            Some(start) => {
                let last = start.saturating_add(list.items.len() as u64);
                last.to_string().len() as f32 * 8.0 + 18.0
            }
            None => BULLET_INDENT,
        };
        let inner = Place {
            left: place.left + indent,
            list_depth: place.list_depth.saturating_add(1),
            align: None,
            ..*place
        };
        let gap = if list.tight { 3.0 } else { BLOCK_GAP - 2.0 };
        for (index, item) in list.items.iter().enumerate() {
            let kind = match (item.checked, list.start) {
                (Some(checked), _) => MarkerKind::Task { checked },
                (None, Some(start)) => MarkerKind::Number(start.saturating_add(index as u64)),
                (None, None) => MarkerKind::Bullet {
                    depth: place.list_depth,
                },
            };
            let item_gap = if index == 0 { 0.0 } else { gap };
            self.gap = self.gap.max(item_gap);
            self.markers.push(Marker {
                left: place.left,
                width: indent,
                kind,
            });
            for (position, child) in item.blocks.iter().enumerate() {
                let gap = match (position, list.tight) {
                    (0, _) => 0.0,
                    (_, true) => 2.0,
                    (_, false) => LIST_BLOCK_GAP,
                };
                self.block(child, &inner, gap);
            }
            // A marker no block took: the item shows on a line of its own.
            if !self.markers.is_empty() {
                let end = self.flow.spans.len() as u32;
                self.push(
                    Kind::Text { start: end, end },
                    &inner,
                    RowShape {
                        flags: flag::LINE,
                        ..RowShape::default()
                    },
                );
            }
        }
    }

    fn footnote(
        &mut self,
        (number, references): (usize, usize),
        blocks: &[Block],
        place: &Place,
        gap: f32,
    ) {
        self.gap = gap;
        let backs: Vec<(usize, usize)> = (1..=references)
            .map(|occurrence| (number, occurrence))
            .collect();
        let (last, rest) = match blocks.split_last() {
            Some((Block::Paragraph { align, content }, rest)) => {
                (Some((*align, content.as_slice())), rest)
            }
            _ => (None, blocks),
        };
        for (index, block) in rest.iter().enumerate() {
            self.block(block, place, if index == 0 { 0.0 } else { LIST_BLOCK_GAP });
        }
        if !rest.is_empty() {
            self.gap = self.gap.max(LIST_BLOCK_GAP);
        }
        let (align, content) = last.unwrap_or((None, &[]));
        let run = self.run(place, 1.0, flag::LINE, NONE, align);
        self.inlines(run, content, &backs);
    }

    fn code(&mut self, language: Option<&str>, text: &str, place: &Place) {
        let code = self.flow.codes.len() as u32;
        let start = self.flow.text.len() as u32;
        self.flow.text.push_str(text);
        let first_line = self.flow.code_lines.len() as u32;
        let mut longest = 0;
        let mut rough = None;
        let mut at = start;
        for line in text.split('\n') {
            let end = at + line.len() as u32;
            self.flow.code_lines.push((at, end));
            let width = line.chars().map(columns).sum();
            if line.is_ascii() {
                longest = longest.max(width);
            } else if rough.is_none_or(|(_, widest)| width > widest) {
                rough = Some((self.flow.code_lines.len() as u32 - 1 - first_line, width));
            }
            at = end + 1;
        }
        let end_line = self.flow.code_lines.len() as u32;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        if self.local.is_some() {
            language.hash(&mut hasher);
        } else {
            (language, text).hash(&mut hasher);
        }
        let hash = hasher.finish();
        let owner = self.owner();
        let copy_target = if text.is_empty() {
            NONE
        } else {
            let target = self.target(
                Action::CopyCode(code),
                HitKind::CopyCode,
                format!("copy-code:{code}:{hash:016x}").into(),
                "Copy code".into(),
                place.details,
            );
            self.flow.targets[target as usize].row = owner;
            target
        };
        self.flow.codes.push(Code {
            language: language.map(str::to_owned),
            text: start..start + text.len() as u32,
            lines: first_line..end_line,
            columns: longest,
            rough,
            hash,
            copy_target,
        });
        let total = end_line - first_line;
        let mut first = 0;
        while first < total {
            let lines = (total - first).min(CODE_ROW_LINES as u32);
            self.push(
                Kind::Code { code, first, lines },
                place,
                RowShape {
                    flags: if first == 0 { 0 } else { flag::CONTINUES },
                    ..RowShape::default()
                },
            );
            first += lines;
        }
    }

    // ── Tables ──────────────────────────────────────────────────────────────

    fn table(&mut self, table: &Table, place: &Place) {
        let columns = table
            .rows
            .iter()
            .map(|row| row.cells.len())
            .max()
            .unwrap_or(0);
        if columns == 0 {
            return;
        }
        let mut widest = vec![[(0.0_f32, NONE); COLUMN_SAMPLES]; columns];
        let first_row = self.flow.rows.len() as u32;
        // A row too big to be one splits the table: the parts have the same
        // columns, and each scrolls on its own.
        let mut parts: Vec<u32> = Vec::new();
        let mut open = None;
        for (position, row) in table.rows.iter().enumerate() {
            if oversized(row) {
                self.end_table(open.take());
                for cell in &row.cells {
                    let inner = Place {
                        bold: row.header || cell.header,
                        align: cell.align,
                        ..*place
                    };
                    for block in &cell.blocks {
                        self.block(block, &inner, BLOCK_GAP);
                    }
                }
                continue;
            }
            let part = match open {
                Some((part, _)) => part,
                None => {
                    let part = self.flow.tables.len() as u32;
                    parts.push(part);
                    self.flow.tables.push(FlowTable {
                        columns: columns as u32,
                        samples: Vec::new(),
                        images: Vec::new(),
                        whole: parts[0],
                        rows: 0..0,
                    });
                    part
                }
            };
            let row = self.table_row(part, position, row, place, &mut widest);
            open = Some((part, row));
        }
        self.end_table(open);
        let samples: Vec<[u32; COLUMN_SAMPLES]> = widest
            .into_iter()
            .map(|samples| samples.map(|(_, cell)| cell))
            .collect();
        let images = self.sample_images(&samples);
        let rows = first_row..self.flow.rows.len() as u32;
        for part in parts {
            let part = &mut self.flow.tables[part as usize];
            part.samples.clone_from(&samples);
            part.images.clone_from(&images);
            part.rows = rows.clone();
        }
    }

    /// The distinct images in the cells `samples`, nested tables included.
    fn sample_images(&self, samples: &[[u32; COLUMN_SAMPLES]]) -> Vec<u32> {
        let mut images = Vec::new();
        for cell in samples.iter().flatten().filter(|cell| **cell != NONE) {
            let rows = self.flow.cells[*cell as usize].rows.clone();
            for row in &self.flow.cell_rows[rows.start as usize..rows.end as usize] {
                match row.kind {
                    Kind::Images { start, end } => images.extend(
                        self.flow.slots[start as usize..end as usize]
                            .iter()
                            .map(|slot| slot.image),
                    ),
                    Kind::Table { table, .. } => {
                        images.extend(&self.flow.tables[table as usize].images);
                    }
                    Kind::Text { .. } | Kind::Code { .. } | Kind::Rule => {}
                }
            }
            images.sort_unstable();
            images.dedup();
        }
        images.retain(|image| *image != NONE);
        images
    }

    /// Marks the last row built of a table as such.
    fn end_table(&mut self, open: Option<(u32, u32)>) {
        if let Some((_, row)) = open {
            self.flow.table_rows[row as usize].last = true;
        }
    }

    fn table_row(
        &mut self,
        table: u32,
        position: usize,
        row: &ModelRow,
        place: &Place,
        widest: &mut [[(f32, u32); COLUMN_SAMPLES]],
    ) -> u32 {
        // The row itself takes what is pending; its cells start afresh.
        let gap = std::mem::take(&mut self.gap);
        let markers = std::mem::take(&mut self.markers);
        let quote_starts = std::mem::take(&mut self.quote_starts);
        let flags = std::mem::take(&mut self.flags);
        let first_slot = self.flow.slots.len() as u32;
        let mut cells = Vec::with_capacity(row.cells.len());
        let mut naturals = Vec::with_capacity(row.cells.len());
        let mut lines = 1.0_f32;
        for (column, cell) in row.cells.iter().enumerate() {
            let outer = self.cell.replace(Vec::new());
            let outer_column = self.column;
            self.column.get_or_insert(column as u32);
            let inner = Place {
                left: 0.0,
                quote: NONE,
                muted: place.muted,
                bold: row.header || cell.header,
                align: cell.align,
                list_depth: 0,
                details: place.details,
            };
            for (index, block) in cell.blocks.iter().enumerate() {
                self.block(block, &inner, if index == 0 { 0.0 } else { LIST_BLOCK_GAP });
            }
            self.gap = 0.0;
            self.markers.clear();
            self.quote_starts = 0;
            self.column = outer_column;
            let rows = std::mem::replace(&mut self.cell, outer).unwrap_or_default();
            let natural = rows
                .iter()
                .map(|row| row.left + row.width * row.scale)
                .fold(0.0, f32::max);
            let height: f32 = rows
                .iter()
                .map(|row| (row.width * row.scale / 400.0).ceil().max(1.0))
                .sum();
            lines = lines.max(height);
            let start = self.flow.cell_rows.len() as u32;
            self.flow.cell_rows.extend(rows);
            cells.push(Cell {
                rows: start..self.flow.cell_rows.len() as u32,
            });
            naturals.push(natural);
        }
        // Nested tables added cells of their own meanwhile: only now are these
        // numbered.
        let base = self.flow.cells.len() as u32;
        for (column, natural) in naturals.into_iter().enumerate() {
            let samples = &mut widest[column];
            if let Some(slot) = samples
                .iter()
                .position(|(width, cell)| *cell == NONE || natural > *width)
            {
                samples[slot..].rotate_right(1);
                samples[slot] = (natural, base + column as u32);
            }
        }
        self.flow.cells.extend(cells);
        let index = self.flow.table_rows.len() as u32;
        self.flow.table_rows.push(TableRow {
            cells: base..self.flow.cells.len() as u32,
            header: row.header,
            striped: position.is_multiple_of(2),
            last: false,
            lines,
            slots: first_slot..self.flow.slots.len() as u32,
        });
        self.gap = gap;
        self.markers = markers;
        self.quote_starts = quote_starts;
        self.flags = flags;
        self.push(
            Kind::Table { table, row: index },
            place,
            RowShape::default(),
        );
        index
    }

    // ── Inline content ──────────────────────────────────────────────────────

    fn run(&self, place: &Place, scale: f32, flags: u8, summary: u32, align: Option<Align>) -> Run {
        Run {
            place: *place,
            scale,
            flags: flags | if place.bold { flag::BOLD } else { 0 },
            summary,
            align,
            span: self.flow.spans.len() as u32,
            text: self.flow.text.len(),
            slot: self.flow.slots.len() as u32,
            width: 0.0,
            target: self.flow.targets.len() as u32,
            continues: false,
            started: false,
        }
    }

    /// Turns `content`, and links back to the references `backs`, into rows.
    fn inlines(&mut self, mut run: Run, content: &[Inline], backs: &[(usize, usize)]) {
        self.walk(&mut run, content, Format::default());
        for &(number, occurrence) in backs {
            self.back(&mut run, number, occurrence);
        }
        self.flush_text(&mut run, false);
        self.flush_images(&mut run);
        if !run.started && run.flags & flag::LINE != 0 {
            let end = self.flow.spans.len() as u32;
            self.push_run(&mut run, Kind::Text { start: end, end });
        }
        if run.started && run.flags & flag::RULE != 0 {
            let rows = match self.cell.as_mut() {
                Some(rows) => rows,
                None => &mut self.flow.rows,
            };
            if let Some(last) = rows.last_mut() {
                last.flags |= flag::RULE;
            }
        }
        // A link nothing was shown of cannot be reached.
        let owner = self.owner();
        for target in &mut self.flow.targets[run.target as usize..] {
            if target.row == NONE {
                target.row = owner;
                target.empty = true;
            }
        }
    }

    fn push_run(&mut self, run: &mut Run, kind: Kind) {
        let continues = if run.continues { flag::CONTINUES } else { 0 };
        self.push(
            kind,
            &run.place,
            RowShape {
                width: run.width,
                scale: run.scale,
                flags: (run.flags & !flag::RULE) | continues,
                summary: run.summary,
                align: run.align,
            },
        );
        run.width = 0.0;
        run.started = true;
        run.continues = false;
    }

    fn target(
        &mut self,
        action: Action,
        kind: HitKind,
        raw: Arc<str>,
        tooltip: Arc<str>,
        details: u32,
    ) -> u32 {
        let index = self.flow.targets.len() as u32;
        let row = match action {
            Action::Toggle(_) => self.owner(),
            _ => NONE,
        };
        self.flow.targets.push(Target {
            action,
            kind,
            raw,
            tooltip,
            row,
            details,
            column: self.column.unwrap_or(NONE),
            empty: false,
        });
        index
    }

    /// Text of the row being filled starts here.
    fn restart(&mut self, run: &mut Run) {
        run.span = self.flow.spans.len() as u32;
        run.text = self.flow.text.len();
    }

    fn flush_text(&mut self, run: &mut Run, continues: bool) {
        let (start, end) = (run.span, self.flow.spans.len() as u32);
        if start == end {
            return;
        }
        let spans = &self.flow.spans[start as usize..];
        let blank = self.flow.span_text(start, end).trim().is_empty();
        if blank && spans.iter().all(|span| span.target == NONE) {
            self.flow.spans.truncate(start as usize);
            self.restart(run);
            run.width = 0.0;
            return;
        }
        let owner = self.owner();
        for span in spans {
            if span.target != NONE {
                let target = &mut self.flow.targets[span.target as usize];
                if target.row == NONE {
                    target.row = owner;
                }
            }
        }
        self.push_run(run, Kind::Text { start, end });
        run.continues = continues;
        self.restart(run);
    }

    fn flush_images(&mut self, run: &mut Run) {
        let (start, end) = (run.slot, self.flow.slots.len() as u32);
        if start == end {
            return;
        }
        let owner = self.owner();
        for slot in &self.flow.slots[start as usize..] {
            if slot.target != NONE {
                let target = &mut self.flow.targets[slot.target as usize];
                if target.row == NONE {
                    target.row = owner;
                }
            }
        }
        run.continues = false;
        self.push_run(run, Kind::Images { start, end });
        run.slot = end;
    }

    fn text(&mut self, run: &mut Run, text: &str, format: Format) {
        if text.is_empty() {
            return;
        }
        // A line of images ends where visible text starts.
        if run.slot < self.flow.slots.len() as u32 {
            if text.trim().is_empty() {
                return;
            }
            self.flush_images(run);
        }
        let mut rest = text;
        while !rest.is_empty() {
            let used = self.flow.text.len() - run.text;
            let room = TEXT_ROW_BYTES.saturating_sub(used);
            if rest.len() <= room {
                self.append(run, rest, format);
                return;
            }
            let cut = cut(rest, room, used);
            self.append(run, &rest[..cut], format);
            self.flush_text(run, true);
            rest = &rest[cut..];
            if cut == 0 {
                // The row is empty from here on, which makes the next turn
                // take some of the text.
                self.restart(run);
            }
        }
    }

    fn append(&mut self, run: &mut Run, text: &str, format: Format) {
        if text.is_empty() {
            return;
        }
        let start = self.flow.text.len() as u32;
        self.flow.text.push_str(text);
        run.width += text.chars().map(em).sum::<f32>() * BODY_SIZE;
        let end = self.flow.text.len() as u32;
        if self.flow.spans.len() as u32 > run.span {
            if let Some(last) = self.flow.spans.last_mut() {
                if last.style == format.style && last.target == format.target {
                    last.end = end;
                    return;
                }
            }
        }
        if self.flow.spans.len() - run.span as usize >= TEXT_ROW_SPANS {
            // The text just added starts the next row.
            let text = self.flow.text.len() - (end - start) as usize;
            self.flush_text(run, true);
            run.text = text;
        }
        self.flow.spans.push(Span {
            start,
            end,
            target: format.target,
            style: format.style,
        });
    }

    fn line_break(&mut self, run: &mut Run, format: Format) {
        self.flush_images(run);
        if self.flow.text.len() - run.text >= BREAK_ROW_BYTES {
            self.flush_text(run, false);
        } else {
            self.append_break(run, format);
        }
    }

    fn append_break(&mut self, run: &mut Run, format: Format) {
        let start = self.flow.text.len() as u32;
        self.flow.text.push('\n');
        let end = self.flow.text.len() as u32;
        // Rounds the estimate up to whole lines.
        run.width = (run.width / BREAK_WIDTH).floor() * BREAK_WIDTH + BREAK_WIDTH;
        self.flow.spans.push(Span {
            start,
            end,
            target: format.target,
            style: format.style,
        });
    }

    fn walk(&mut self, run: &mut Run, inlines: &[Inline], format: Format) {
        for inline in inlines {
            let styled = |style: Style| Format {
                style: format.style.with(style),
                ..format
            };
            match inline {
                Inline::Text(text) => {
                    if text.contains(['\n', '\r', '\t']) {
                        self.text(run, &text.replace(['\n', '\r', '\t'], " "), format);
                    } else {
                        self.text(run, text, format);
                    }
                }
                Inline::Code(text) => self.text(run, text, styled(Style::CODE)),
                Inline::SoftBreak => self.text(run, " ", format),
                Inline::LineBreak => self.line_break(run, format),
                Inline::Emphasis(children) => self.walk(run, children, styled(Style::ITALIC)),
                Inline::Strong(children) => self.walk(run, children, styled(Style::BOLD)),
                Inline::Strikethrough(children) => {
                    self.walk(run, children, styled(Style::STRIKE));
                }
                Inline::Inserted(children) => self.walk(run, children, styled(Style::UNDERLINE)),
                Inline::Subscript(children) => self.walk(run, children, styled(Style::SUB)),
                Inline::Superscript(children) => self.walk(run, children, styled(Style::SUP)),
                Inline::Keyboard(children) => self.walk(run, children, styled(Style::KBD)),
                Inline::Link {
                    target,
                    title,
                    content,
                } => {
                    let shown = sanitize_display(&target.raw, 300);
                    let raw: Arc<str> = target.raw.as_str().into();
                    let tooltip: Arc<str> = match title {
                        Some(title) => {
                            format!("{shown} \u{2014} {}", sanitize_display(title, 120)).into()
                        }
                        None if *shown == *raw => Arc::clone(&raw),
                        None => shown.into(),
                    };
                    let index = self.target(
                        Action::Link(target.clone()),
                        HitKind::Link,
                        raw,
                        tooltip,
                        run.place.details,
                    );
                    let next = Format {
                        style: format.style.with(Style::LINK),
                        target: index,
                    };
                    self.walk(run, content, next);
                }
                Inline::Image(image) => self.image(run, image, format),
                Inline::FootnoteRef { number, occurrence } => {
                    let (number, occurrence) = match &self.local {
                        Some(local) => local.global(*number, *occurrence),
                        None => (*number, *occurrence),
                    };
                    let index = self.target(
                        Action::Footnote(number),
                        HitKind::Footnote,
                        format!("#fn-{number}").into(),
                        format!("Footnote {number}").into(),
                        run.place.details,
                    );
                    self.flow.references.insert((number, occurrence), index);
                    self.references.push((number, occurrence));
                    let next = Format {
                        style: format.style.with(Style::SUP).with(Style::LINK),
                        target: index,
                    };
                    self.text(run, &number.to_string(), next);
                }
            }
        }
    }

    /// A link back to the `occurrence`th reference of footnote `number`.
    fn back(&mut self, run: &mut Run, number: usize, occurrence: usize) {
        let index = self.target(
            Action::FootnoteBack(number, occurrence),
            HitKind::FootnoteBack,
            format!("#fnref-{number}-{occurrence}").into(),
            format!("Back to reference {occurrence}").into(),
            run.place.details,
        );
        let link = Format {
            style: Style::LINK,
            target: index,
        };
        self.text(run, " ", Format::default());
        self.text(run, super::BACK_ARROW, link);
        if occurrence > 1 {
            let raised = Format {
                style: link.style.with(Style::SUP),
                ..link
            };
            self.text(run, &occurrence.to_string(), raised);
        }
    }

    /// The image `target` names, when it may be loaded and the document has
    /// room for it.
    fn source(&mut self, target: &LinkTarget) -> u32 {
        let Some(source) = ImageSource::of(target) else {
            return NONE;
        };
        if let Some(known) = self.images.get(source.key()) {
            return *known;
        }
        if self.flow.images.len() >= IMAGES_PER_DOCUMENT {
            self.flow.images_withheld = true;
            return NONE;
        }
        let index = self.flow.images.len() as u32;
        self.images.insert(*source.key(), index);
        self.flow.images.push(Arc::new(source));
        index
    }

    fn image(&mut self, run: &mut Run, image: &Image, format: Format) {
        self.flush_text(run, false);
        let mut print = std::collections::hash_map::DefaultHasher::new();
        image.source.raw.hash(&mut print);
        let source = self.source(&image.source);
        self.flow.slots.push(Slot {
            image: source,
            print: print.finish(),
            drive: drive_path(&image.source.raw).map(|drive| drive.path.into()),
            alt: sanitize_display(&image.alt, 200),
            width: image.width,
            height: image.height,
            align: image.align,
            target: format.target,
        });
        run.width += 120.0;
        if self.flow.slots.len() as u32 - run.slot >= IMAGES_PER_ROW as u32 {
            self.flush_images(run);
        }
    }
}

// ── Growing ─────────────────────────────────────────────────────────────────

/// How much of a flow there is at some point of building it, and what is
/// pending there.
#[derive(Debug, Clone, Default)]
pub(super) struct Point {
    pub(super) rows: usize,
    pub(super) tables: usize,
    pub(super) codes: usize,
    pub(super) details: usize,
    pub(super) targets: usize,
    text: usize,
    spans: usize,
    cell_rows: usize,
    cells: usize,
    table_rows: usize,
    code_lines: usize,
    slots: usize,
    images: usize,
    images_withheld: bool,
    quotes: usize,
    flow_markers: usize,
    leaf_rows: usize,
    references: usize,
    gap: f32,
    markers: Vec<Marker>,
    quote_starts: u8,
    flags: u8,
    blocks: usize,
}

/// The flow of a text that grows at its end: that of its finished parts stays
/// as it is.
#[derive(Default)]
pub(super) struct Growing {
    builder: Builder,
    /// Where each part starts, and the footnotes.
    marks: Vec<Point>,
    numbers: Numbers,
    /// What `numbers` went through: the parts and then the footnotes.
    entered: Vec<Arc<[NoteRef]>>,
}

impl Growing {
    pub(super) const fn flow(&self) -> &Flow {
        &self.builder.flow
    }

    /// Where part `part` starts.
    pub(super) fn mark(&self, part: usize) -> Point {
        self.marks.get(part).cloned().unwrap_or_default()
    }

    /// Builds the parts of `stream` from `from` on again. The footnotes are
    /// always built again, as they come last.
    pub(super) fn update(&mut self, stream: &MarkdownStream, from: usize) {
        let from = from.min(self.marks.len().saturating_sub(1));
        for refs in self.entered.drain(from..).rev() {
            self.numbers.leave(&refs);
        }
        let mark = self.mark(from);
        self.builder.truncate(&mark);
        self.marks.truncate(from);
        for part in &stream.parts()[from..] {
            self.marks.push(self.builder.mark());
            self.builder.local = Some(self.numbers.enter(&part.refs));
            self.entered.push(Arc::clone(&part.refs));
            for block in &part.blocks {
                self.builder.top(block);
            }
        }
        self.marks.push(self.builder.mark());
        // A footnote is numbered when what is before it is, and says how often
        // it is referenced, by later ones too.
        let mut notes = Vec::new();
        let found = |numbers: &Numbers, index: usize| {
            let key = numbers.key(index + 1)?;
            stream.note(key)
        };
        while let Some(note) = found(&self.numbers, notes.len()) {
            let local = self.numbers.enter(&note.refs);
            self.entered.push(Arc::clone(&note.refs));
            notes.push((note, local));
        }
        for (index, (note, local)) in notes.into_iter().enumerate() {
            self.builder.local = Some(local);
            let references = self.numbers.references(index + 1);
            self.builder
                .note(index, index + 1, references, &note.blocks);
        }
        self.builder.notes = false;
        self.builder.name_new(mark.details, mark.rows);
    }
}

impl Builder {
    fn mark(&self) -> Point {
        let flow = &self.flow;
        Point {
            rows: flow.rows.len(),
            tables: flow.tables.len(),
            codes: flow.codes.len(),
            details: flow.details.len(),
            targets: flow.targets.len(),
            text: flow.text.len(),
            spans: flow.spans.len(),
            cell_rows: flow.cell_rows.len(),
            cells: flow.cells.len(),
            table_rows: flow.table_rows.len(),
            code_lines: flow.code_lines.len(),
            slots: flow.slots.len(),
            images: flow.images.len(),
            images_withheld: flow.images_withheld,
            quotes: flow.quotes.len(),
            flow_markers: flow.markers.len(),
            leaf_rows: flow.leaf_rows.len(),
            references: self.references.len(),
            gap: self.gap,
            markers: self.markers.clone(),
            quote_starts: self.quote_starts,
            flags: self.flags,
            blocks: self.blocks,
        }
    }

    /// Goes back to `mark`.
    fn truncate(&mut self, mark: &Point) {
        let flow = &mut self.flow;
        for details in flow.details.drain(mark.details..).rev() {
            flow.names.remove(&details.name);
            let (label, before) = details.name;
            if before == 0 {
                self.names.remove(&label);
            } else {
                self.names.insert(label, before);
            }
        }
        for image in flow.images.drain(mark.images..) {
            self.images.remove(image.key());
        }
        for reference in self.references.drain(mark.references..) {
            flow.references.remove(&reference);
        }
        flow.notes.clear();
        flow.text.truncate(mark.text);
        flow.spans.truncate(mark.spans);
        flow.rows.truncate(mark.rows);
        flow.prints.truncate(mark.rows);
        flow.cell_rows.truncate(mark.cell_rows);
        flow.cells.truncate(mark.cells);
        flow.table_rows.truncate(mark.table_rows);
        flow.tables.truncate(mark.tables);
        flow.codes.truncate(mark.codes);
        flow.code_lines.truncate(mark.code_lines);
        flow.slots.truncate(mark.slots);
        flow.images_withheld = mark.images_withheld;
        flow.quotes.truncate(mark.quotes);
        flow.markers.truncate(mark.flow_markers);
        flow.targets.truncate(mark.targets);
        flow.leaf_rows.truncate(mark.leaf_rows);
        self.gap = mark.gap;
        self.markers.clone_from(&mark.markers);
        self.quote_starts = mark.quote_starts;
        self.flags = mark.flags;
        self.blocks = mark.blocks;
    }

    /// Lets the `details` and the rows from these on be found again.
    fn name_new(&mut self, details: usize, rows: usize) {
        for index in details..self.flow.details.len() {
            let name = self.flow.details[index].name.clone();
            self.flow.names.insert(name, index as u32);
        }
        for index in rows..self.flow.rows.len() {
            let print = self.flow.print(&self.flow.rows[index]);
            self.flow.prints.push(print);
        }
    }
}

/// What a row adds to its kind and place.
struct RowShape {
    width: f32,
    scale: f32,
    flags: u8,
    summary: u32,
    align: Option<Align>,
}

impl Default for RowShape {
    fn default() -> Self {
        Self {
            width: 0.0,
            scale: 1.0,
            flags: 0,
            summary: NONE,
            align: None,
        }
    }
}

/// A column width a hard line break counts for in an estimate.
const BREAK_WIDTH: f32 = 600.0;

/// The size of a heading relative to body text, and its flags.
fn heading(level: u8) -> (f32, u8) {
    let (scale, flags) = match level {
        1 => (2.0, flag::BOLD | flag::RULE),
        2 => (1.5, flag::BOLD | flag::RULE),
        3 => (1.25, flag::BOLD),
        4 => (1.0, flag::BOLD),
        5 => (0.875, flag::BOLD),
        _ => (0.85, flag::BOLD | flag::MUTED),
    };
    (scale, flags | flag::HEADING)
}

/// Where to cut `text` so that at most `room` bytes of it stay in a row that
/// holds `used` already: after a space when there is one, else before the
/// text when the row is half full, else between characters.
fn cut(text: &str, room: usize, used: usize) -> usize {
    let limit = grapheme_floor(text, room);
    let mut space = text[..limit].rfind(' ');
    while let Some(at) = space {
        if grapheme_floor(text, at + 1) == at + 1 {
            return at + 1;
        }
        space = text[..at].rfind(' ');
    }
    if used > TEXT_ROW_BYTES / 2 {
        return 0;
    }
    if limit > 0 {
        return limit;
    }
    // One grapheme longer than the room: it goes on the next row, and one
    // longer than a row is cut between characters, as rows are bounded.
    if used > 0 {
        return 0;
    }
    let mut limit = room.min(text.len());
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    limit.max(text.chars().next().map_or(0, char::len_utf8))
}

/// The last grapheme boundary of `text` at or before byte `at`.
pub(super) fn grapheme_floor(text: &str, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    let mut at = at;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    if cursor.is_boundary(text, 0) == Ok(true) {
        return at;
    }
    cursor
        .prev_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Whether a table row is too big to be laid out as one.
fn oversized(row: &ModelRow) -> bool {
    let mut bytes = 0;
    let mut parts = row.cells.len();
    for cell in &row.cells {
        for block in &cell.blocks {
            measure(block, &mut bytes, &mut parts);
            if bytes > TABLE_ROW_BYTES || parts > TABLE_ROW_PARTS {
                return true;
            }
        }
    }
    parts > TABLE_ROW_PARTS
}

fn measure(block: &Block, bytes: &mut usize, parts: &mut usize) {
    *parts += 1;
    if *bytes > TABLE_ROW_BYTES || *parts > TABLE_ROW_PARTS {
        return;
    }
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
            measure_inlines(content, bytes, parts);
        }
        Block::CodeBlock { text, .. } => {
            *bytes += text.len();
            *parts += text.len() / 256;
        }
        Block::ThematicBreak => {}
        Block::BlockQuote(children) => {
            for child in children {
                measure(child, bytes, parts);
            }
        }
        Block::List(list) => {
            for item in &list.items {
                *parts += 1;
                for child in &item.blocks {
                    measure(child, bytes, parts);
                }
            }
        }
        Block::Table(table) => {
            for cell in table.rows.iter().flat_map(|row| &row.cells) {
                *parts += 1;
                for child in &cell.blocks {
                    measure(child, bytes, parts);
                }
            }
        }
        Block::Details(details) => {
            measure_inlines(&details.summary, bytes, parts);
            for child in &details.blocks {
                measure(child, bytes, parts);
            }
        }
    }
}

fn measure_inlines(inlines: &[Inline], bytes: &mut usize, parts: &mut usize) {
    for inline in inlines {
        match inline {
            Inline::Text(text) | Inline::Code(text) => *bytes += text.len(),
            Inline::SoftBreak | Inline::LineBreak => *bytes += 1,
            Inline::FootnoteRef { .. } => *bytes += 3,
            Inline::Image(_) => *parts += 1,
            Inline::Emphasis(children)
            | Inline::Strong(children)
            | Inline::Strikethrough(children)
            | Inline::Inserted(children)
            | Inline::Subscript(children)
            | Inline::Superscript(children)
            | Inline::Keyboard(children)
            | Inline::Link {
                content: children, ..
            } => measure_inlines(children, bytes, parts),
        }
    }
}

fn plain_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text(text) | Inline::Code(text) => out.push_str(text),
            Inline::SoftBreak | Inline::LineBreak => out.push(' '),
            Inline::Emphasis(children)
            | Inline::Strong(children)
            | Inline::Strikethrough(children)
            | Inline::Inserted(children)
            | Inline::Subscript(children)
            | Inline::Superscript(children)
            | Inline::Keyboard(children)
            | Inline::Link {
                content: children, ..
            } => plain_text(children, out),
            Inline::Image(_) | Inline::FootnoteRef { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_explorer::markup::model::ParseKey;
    use made_explorer::markup::parse_markdown;
    use made_explorer::root_switch::RootGeneration;
    use unicode_segmentation::UnicodeSegmentation;

    fn flow(source: &str) -> Flow {
        Flow::build(&parse_markdown(
            source,
            ParseKey::new(RootGeneration::INITIAL, 1),
        ))
    }

    #[test]
    fn a_run_is_never_cut_inside_a_grapheme() {
        for unit in [
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}",
            "\u{1f1e7}\u{1f1f7}",
            "e\u{301}\u{327}",
            "\u{1112}\u{1161}\u{11ab}",
            "x\u{6f22}",
        ] {
            for prefix in ["", "a", "ab", "abc "] {
                let source = format!("{prefix}{}", unit.repeat(3 * TEXT_ROW_BYTES / unit.len()));
                let flow = flow(&source);
                let mut boundaries: Vec<usize> =
                    source.grapheme_indices(true).map(|(at, _)| at).collect();
                boundaries.push(source.len());
                let mut at = 0;
                let mut rows = 0;
                for row in &flow.rows {
                    let Kind::Text { start, end } = row.kind else {
                        panic!("{row:?}");
                    };
                    let text = flow.span_text(start, end);
                    assert!(text.len() <= TEXT_ROW_BYTES);
                    at += text.len();
                    rows += 1;
                    assert!(
                        boundaries.binary_search(&at).is_ok(),
                        "{prefix:?} {unit:?}: cut at {at}"
                    );
                }
                assert!(rows >= 3 && at == source.len(), "{rows} rows, {at} bytes");
            }
        }
    }

    #[test]
    fn a_grapheme_longer_than_a_row_is_still_bounded() {
        let flow = flow(&format!("a{}", "\u{301}".repeat(4 * TEXT_ROW_BYTES)));
        for row in &flow.rows {
            let Kind::Text { start, end } = row.kind else {
                panic!("{row:?}");
            };
            assert!(flow.span_text(start, end).len() <= TEXT_ROW_BYTES);
        }
        assert_eq!(flow.text.len(), 1 + 8 * TEXT_ROW_BYTES);
    }

    /// All of `flow` that is not a hash of all of a code block.
    fn shown(flow: &Flow) -> String {
        let sorted = |mut entries: Vec<String>| {
            entries.sort();
            entries
        };
        let mut codes = flow.codes.clone();
        for code in &mut codes {
            code.hash = 0;
        }
        let mut targets = flow.targets.clone();
        for target in &mut targets {
            if target.kind == HitKind::CopyCode {
                target.raw = "".into();
            }
        }
        let last = flow.rows.len().saturating_sub(1) as u32;
        let leaves: Vec<u32> = flow.leaf_rows.iter().map(|row| (*row).min(last)).collect();
        format!(
            "{:?}",
            (
                (&flow.text, &flow.spans, &flow.rows, &flow.cell_rows),
                (&flow.cells, &flow.table_rows, &flow.tables, codes),
                (&flow.code_lines, &flow.slots, &flow.images, targets),
                (&flow.details, &flow.quotes, &flow.markers, leaves),
                (&flow.prints, flow.images_withheld),
                sorted(flow.notes.iter().map(|e| format!("{e:?}")).collect()),
                sorted(flow.references.iter().map(|e| format!("{e:?}")).collect()),
                sorted(flow.names.iter().map(|e| format!("{e:?}")).collect()),
            )
        )
    }

    #[test]
    fn a_flow_that_grows_is_that_of_the_whole_text() {
        let text = "# Title\n\nOne[^a] [late] ![i](a.png)\n\n> - x\n> - ![i](b.png)\n\n\
            <details><summary>S</summary>\n\n[^b] in\n\n</details>\n\n\
            <details><summary>S</summary>\n\nsecond\n\n</details>\n\n\
            | a | b |\n|---|---|\n| ![i](a.png) | [^a] |\n| x |\n\n[^a]: Note[^b]\n\n    ```rs\n    x\n    ```\n\n\
            ```rust\nlet x = 1;\n\nlet y = 2;\n```\n\n>\n\nend[^b]\n\n[^b]: Two\n\n[late]: /url\n\n\
            - \n- [ ] t\n\n---\n\nx[^a]\n";
        for size in [1, 2, 5, 17] {
            let mut stream = MarkdownStream::new();
            let mut growing = Growing::default();
            let chars: Vec<char> = text.chars().collect();
            for piece in chars.chunks(size) {
                stream.push(&piece.iter().collect::<String>());
                let change = stream.update().expect("a change");
                growing.update(&stream, change.from);
                assert_eq!(shown(growing.flow()), shown(&flow(stream.text())));
            }
        }
    }
}
