//! The rendered face of a Markdown or HTML document.
//!
//! The document model comes from `made_explorer::markup`. A worker thread
//! parses it and flattens it into rows ([`flow`]); this module lays the rows in
//! the viewport out and paints them with egui, without a webview, scripts or
//! style sheets. Rows outside the viewport have an estimated height, and the
//! position of the row at the top of the viewport is kept when an estimate is
//! replaced, so nothing jumps. The text laid out in one frame is bounded
//! ([`FRAME_TEXT`]), code is highlighted on a worker, and no frame does work
//! that grows with the document, so one at the 2 MiB text limit never blocks
//! input.
//!
//! One widget covers the whole view: links, summaries, selection and focus are
//! resolved against what was painted, so a dense row costs no widgets. Links
//! and `summary` elements are reached by Tab through the flow's list of
//! targets, which is also what the painter draws them from, so every one of
//! them is reachable however far it is scrolled. Activating a link never
//! navigates: it is reported to the owner of the view as a [`LinkActivation`].

mod flow;
mod glyphs;
pub(crate) mod pool;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use eframe::egui::scroll_area::ScrollBarVisibility;
use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, EventFilter, FontId, Key, Modifiers, Pos2,
    Rect, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use made_explorer::highlight::HIGHLIGHT_TIME_LIMIT;
use made_explorer::markup::links::{FileRef, TargetKind};
use made_explorer::markup::model::{Align as ModelAlign, Dimension, Document, ParseKey};
use made_explorer::markup::{parse_html, parse_markdown};
use made_explorer::root_switch::RootGeneration;

use self::flow::{
    columns, flag, grapheme_floor, Action, Code, DetailsInfo, Flow, FlowTable, Kind, MarkerKind,
    Row, Slot, Style, NONE,
};
use self::glyphs::{char_at, char_count, for_ranges, Part};
use self::pool::Pool;
use crate::explorer_view::ensure_preview_contrast;
use crate::remote_workspace::NEEDS_UPDATED_HELPER;
use crate::render::{document_font, document_font_needs_synthetic_slant};
use crate::rendered_images::{shown_size, DocumentImages, LocalReader, Look, Room};
use crate::theme;

/// Size of body text. Every other size derives from it and none falls below
/// [`MIN_TEXT_SIZE`].
pub const BODY_SIZE: f32 = 14.0;
/// No text in a rendered document is smaller than this.
pub const MIN_TEXT_SIZE: f32 = 10.0;
/// Widest the text column grows; wider panes center it.
const COLUMN_MAX_WIDTH: f32 = 880.0;
/// Space between the pane edge and the column.
const SIDE_PADDING: f32 = 24.0;
const TOP_PADDING: f32 = 12.0;
const BOTTOM_PADDING: f32 = 24.0;
const LINE_HEIGHT: f32 = 1.55;
/// Space between blocks.
const BLOCK_GAP: f32 = 12.0;
const LIST_BLOCK_GAP: f32 = 6.0;
const QUOTE_INDENT: f32 = 16.0;
const BULLET_INDENT: f32 = 22.0;
const DISCLOSURE_INDENT: f32 = 18.0;
const FOOTNOTE_INDENT: f32 = 28.0;
const TABLE_CELL_PAD_X: f32 = 13.0;
const TABLE_CELL_PAD_Y: f32 = 6.0;
/// A cell has a border on its left and above it. The last ones of a table have
/// one on their other sides as well.
const TABLE_BORDER: f32 = 1.0;
const TABLE_COLUMN_MIN: f32 = 40.0;
/// Widest a column is made for the sake of a word in it.
const TABLE_COLUMN_MAX: f32 = 420.0;
/// Narrowest a column is made for the sake of the others.
const TABLE_COLUMN_LEAST: f32 = 120.0;
/// Text of a table, in bytes from its start, whose words are measured so that
/// its columns are not too narrow for them. A cell counts for some as well.
const TABLE_WORDS: usize = 64 * 1024;
const TABLE_WORDS_CELL: usize = 16;
/// A cell estimated wider than this is not measured: one of a table with few
/// columns, and one of any other.
const TABLE_SAMPLE_MAX: f32 = 2.0 * COLUMN_MAX_WIDTH;
const TABLE_SAMPLE_MANY: f32 = 900.0;
/// A table with more columns lays out only the ones on screen.
const TABLE_COLUMNS_ALL: u32 = 16;
const CODE_PAD: f32 = 10.0;
const CODE_SIZE: f32 = 12.5;
const CODE_LINE: f32 = CODE_SIZE * 1.45;
const CODE_COPY_SIZE: f32 = 24.0;
const CODE_COPY_INSET: f32 = 6.0;
const CODE_COPY_FEEDBACK: Duration = Duration::from_millis(1500);
/// Characters of a code line laid out as one piece; a longer line is laid out
/// where it is visible only.
const CODE_PIECE: usize = 128;
/// Size of inline code and key caps relative to the text around them.
const INLINE_CODE_SCALE: f32 = 0.85;
const KEY_CAP_SCALE: f32 = 0.8;
/// Space inside an inline code or key cap chip, at body size.
const CHIP_PAD: f32 = 4.5;
/// Text with chips of more lines than this, by estimate, is laid out once.
const CHIP_LINES: f32 = 8.0;
const IMAGE_GAP: f32 = 6.0;
/// Height of the place of an image of unknown size, and size of the mark in
/// the place of one that is not shown.
const IMAGE_CHIP: f32 = 24.0;
const BROKEN_MARK: f32 = 12.0;
/// Height of the note below a document that shows not all of its images.
const NOTE_HEIGHT: f32 = 24.0;
const IMAGES_NOTE: &str = "Some images were not loaded.";
const RULE_HEIGHT: f32 = 10.0;
/// What a level 1 or 2 heading adds for its rule.
const HEADING_RULE: f32 = 7.0;
/// The mark of a link back to a footnote reference.
const BACK_ARROW: &str = "\u{2191}";
/// Text, in bytes, laid out for the first time in one frame. The rows that do
/// not fit wait for the next one. The row that uses the last of it up may take
/// more, and no more than one row does: one that is bigger than all of it, or
/// whose text is laid out again for its chips.
pub const FRAME_TEXT: usize = 16 * 1024;
/// Code blocks highlighted by one job.
const HIGHLIGHT_BATCH: usize = 24;
/// Time a document spends on highlighting its code; what is left is plain.
const HIGHLIGHT_TOTAL: Duration = Duration::from_secs(15);
/// Highlighted code blocks kept.
const HIGHLIGHTS_KEPT: usize = 256;
/// Documents with more spans, rows, images and targets than this are dropped
/// on a worker.
const RETIRE_PARTS: usize = 4096;
/// Room for the scroll bar below what scrolls sideways: the bar never covers
/// text or links.
const SCROLL_LANE: f32 = 10.0;
/// Width of the place a selection can begin or end at where there is no text.
const EMPTY_WIDTH: f32 = 6.0;
/// Pieces of one code line painted in a frame.
const PIECES_PAINTED: usize = 64;
/// Lines of code whose pieces were measured that are kept.
const LINE_WIDTHS_KEPT: usize = 256;
/// Documents parsed at once, over all views. A view that was closed, or whose
/// text changed again, does not wait in line.
const PARSERS: usize = 2;

static PARSER_POOL: LazyLock<Arc<Pool>> =
    LazyLock::new(|| Arc::new(Pool::new("made-markup-parse", PARSERS)));

/// How long after the last edit the source is parsed again.
pub const EDIT_DEBOUNCE: Duration = Duration::from_millis(150);

/// Which parser a document uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkupKind {
    Markdown,
    Html,
}

impl MarkupKind {
    /// The kind of `path` by its extension, `None` for any other file.
    #[must_use]
    pub fn of_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "md" | "markdown" | "mdown" | "mkd" | "mkdn" => Some(Self::Markdown),
            "html" | "htm" | "xhtml" => Some(Self::Html),
            _ => None,
        }
    }
}

/// Which face of a document the file view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocMode {
    /// The laid-out document, the default.
    #[default]
    Rendered,
    /// The text, editable like any document.
    Source,
}

/// What activating a link asks of the owner of the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkActivation {
    /// An absolute web URL, to be offered only through the confirmation card.
    Web(String),
    /// A relative file or folder target, to be resolved under the path guard.
    File(FileRef),
    /// A link that is never opened, with the reason to show.
    Notice(String),
}

/// What one frame of the view reports.
#[derive(Debug, Default)]
pub struct RenderedOutput {
    /// A link activated this frame.
    pub link: Option<LinkActivation>,
    /// Its target as written, for an owner that resolves it elsewhere.
    pub raw: Option<Arc<str>>,
    /// Escape was pressed while the view had focus.
    pub escape: bool,
}

/// What the owner passes each frame.
#[derive(Debug, Clone, Copy)]
pub struct RenderedParams {
    /// `false` while a dialog owns the keyboard: nothing activates.
    pub interactive: bool,
}

impl Default for RenderedParams {
    fn default() -> Self {
        Self { interactive: true }
    }
}

/// The kind of a clickable area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitKind {
    Link,
    Footnote,
    FootnoteBack,
    Summary,
    CopyCode,
}

/// A clickable area painted in the last frame.
#[derive(Debug, Clone)]
pub struct Hit {
    pub rect: Rect,
    pub kind: HitKind,
    /// A link's target as written; a summary's text.
    pub raw: Arc<str>,
    /// The sanitized text shown on hover.
    pub tooltip: Arc<str>,
    /// The part of it that is on screen.
    visible: Rect,
    target: u32,
}

/// Counters of the last frame, for tests and diagnostics.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderStats {
    /// Rows painted.
    pub blocks_painted: usize,
    /// Rows laid out that were not in the frame before.
    pub blocks_measured_last_frame: usize,
    /// Text, in bytes, of those rows.
    pub text_laid_out: usize,
    /// Text, in bytes, whose words were measured for the columns of tables.
    pub column_text: usize,
    /// Code blocks and tables that scroll horizontally.
    pub hscroll_regions: usize,
}

/// What the place of an image shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageLook {
    /// Its alternative text, while it loads.
    Waiting,
    /// Its alternative text and a broken-image mark.
    Broken,
    /// The image.
    Shown(egui::TextureId),
}

/// An image place painted in the last frame.
#[derive(Debug, Clone, Copy)]
pub struct PaintedImage {
    pub rect: Rect,
    pub look: ImageLook,
}

/// A parsed document and its rows.
struct Content {
    document: Document,
    flow: Flow,
}

/// The colored runs of each line of a code block: their length and color.
type CodeLines = Vec<Vec<(u32, Color32)>>;
/// Code blocks a job colored, by what identifies them.
type Highlighted = Vec<(u64, Arc<CodeLines>)>;

/// Code blocks being highlighted on a worker, which stops when this is gone.
struct HighlightJob {
    /// What it colored, and the time it took.
    result: Receiver<(Highlighted, Duration)>,
    _wanted: Arc<()>,
}

struct ParseJob {
    key: ParseKey,
    receiver: Receiver<Arc<Content>>,
}

/// Where the next frame starts.
#[derive(Debug, Clone, Copy)]
enum Jump {
    /// A row at the top of the viewport.
    Row(u32),
    /// A row, with its gap, this far below the top of the viewport.
    At(u32, f32),
    /// The end of the document.
    End,
}

/// A place in the text of the document: a row, a text of it and a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct TextPos {
    row: u32,
    part: u64,
    at: usize,
}

/// Selected text, from where the drag began to where the pointer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Selection {
    anchor: TextPos,
    head: TextPos,
}

impl Selection {
    fn range(&self) -> (TextPos, TextPos) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// The characters selected in a text of `len` characters from `start`,
    /// which can be none of a text the selection only passes.
    fn within(&self, row: u32, part: u64, start: usize, len: usize) -> Option<(usize, usize)> {
        let (from, to) = self.range();
        let at = (row, part);
        if at < (from.row, from.part) || at > (to.row, to.part) {
            return None;
        }
        let begin = if at == (from.row, from.part) {
            from.at.saturating_sub(start).min(len)
        } else {
            0
        };
        let end = if at == (to.row, to.part) {
            to.at.saturating_sub(start).min(len)
        } else {
            len
        };
        (begin <= end).then_some((begin, end))
    }
}

/// A text painted in the last frame.
struct PaintedText {
    row: u32,
    part: u64,
    /// Characters of the text before this piece of it.
    start: usize,
    origin: Pos2,
    /// Its area, as far as it is on screen; negative when it is not.
    rect: Rect,
    galley: Arc<egui::Galley>,
}

/// A text or a table cell, by its index.
#[derive(Debug, Clone, Copy)]
enum Painted {
    Text(usize),
    Cell(usize),
}

/// A table cell painted in the last frame. The cells in it come after it.
struct PaintedCell {
    /// Its area between its borders, as far as it is on screen.
    rect: Rect,
    /// The texts in it, those of the cells in it included.
    texts: Range<usize>,
    /// Where the cells in it end.
    cells_end: usize,
}

/// Heights of the rows, with the sum of any number of them at hand.
#[derive(Default)]
struct Heights {
    width: f32,
    /// Gap and height of each row; 0 for a hidden one.
    extents: Vec<f32>,
    known: Vec<bool>,
    /// When each known row was laid out, as the images count time.
    stamps: Vec<u64>,
    sums: Vec<f64>,
}

impl Heights {
    fn rebuild_sums(&mut self) {
        let len = self.extents.len();
        self.sums.clear();
        self.sums.resize(len + 1, 0.0);
        for index in 1..=len {
            self.sums[index] += f64::from(self.extents[index - 1]);
            let parent = index + (1 << index.trailing_zeros());
            if parent <= len {
                self.sums[parent] += self.sums[index];
            }
        }
    }

    fn set(&mut self, row: usize, extent: f32, stamp: u64) {
        self.known[row] = true;
        self.stamps[row] = stamp;
        let delta = f64::from(extent) - f64::from(self.extents[row]);
        if delta == 0.0 {
            return;
        }
        self.extents[row] = extent;
        let mut index = row + 1;
        while index < self.sums.len() {
            self.sums[index] += delta;
            index += 1 << index.trailing_zeros();
        }
    }

    /// Where `row` starts.
    fn top(&self, row: usize) -> f64 {
        let mut sum = 0.0;
        let mut index = row;
        while index > 0 {
            sum += self.sums[index];
            index &= index - 1;
        }
        sum
    }

    fn total(&self) -> f64 {
        self.top(self.extents.len())
    }

    /// The row at `y`.
    fn row_at(&self, y: f64) -> usize {
        let len = self.extents.len();
        let mut index = 0;
        let mut left = y.max(0.0);
        let mut step = len.checked_ilog2().map_or(0, |log| 1 << log);
        while step > 0 {
            let next = index + step;
            if next <= len && self.sums[next] <= left {
                index = next;
                left -= self.sums[next];
            }
            step >>= 1;
        }
        index.min(len.saturating_sub(1))
    }
}

/// A font of the document and its metrics.
#[derive(Clone)]
struct Face {
    id: FontId,
    ascent: f32,
    height: f32,
    slant: bool,
}

/// What a row looks like once laid out.
enum Laid {
    Text(Arc<egui::Galley>),
    /// Slots from `.0` up to `.1` of the row in a line `.2` tall.
    Images(Vec<(u32, u32, f32)>),
    Code,
    Rule,
    /// Its cells, and where the columns start and the last one ends.
    Table(Vec<LaidCell>, Arc<[f32]>),
}

struct LaidCell {
    index: u32,
    x: f32,
    /// Top of its content in its row.
    y: f32,
    width: f32,
    /// Height of its content.
    height: f32,
    rows: Vec<Placed>,
}

/// What a column of a table needs.
#[derive(Debug, Clone, Copy)]
struct Need {
    /// When nothing in it wraps.
    natural: f32,
    /// When only what cannot wrap does not.
    least: f32,
}

/// How wide the ASCII characters are in a font of some text, as far as they
/// were asked for.
struct Advances {
    /// The style, weight and scale of the text in it.
    key: (Style, bool, u32),
    font: FontId,
    ascii: [f32; 128],
}

/// The columns of a table.
struct Columns {
    needs: Arc<[Need]>,
    /// The width they were placed in, and where each of them starts and the
    /// last one ends.
    placed: Option<(f32, Arc<[f32]>)>,
}

/// A row laid out and placed.
struct Placed {
    row: Row,
    /// The main row it belongs to.
    main: u32,
    /// Top of its content, below its gap, relative to its area.
    y: f32,
    height: f32,
    /// Room for a scroll bar at its end, in its height.
    lane: f32,
    laid: Laid,
}

/// Where rows are painted: positions are relative to its top left corner.
#[derive(Debug, Clone, Copy)]
struct Area {
    left: f32,
    top: f32,
    width: f32,
}

/// Something that scrolls horizontally on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Region {
    Table(u32),
    Code(u32),
}

/// One document in the file view, rendered.
pub struct RenderedView {
    kind: MarkupKind,
    serial: u64,
    id: egui::Id,
    source: String,
    has_source: bool,
    generation: RootGeneration,
    revision: u64,
    key: ParseKey,
    debounce: Duration,
    due: Option<Instant>,
    job: Option<ParseJob>,
    failed: bool,
    content: Option<Arc<Content>>,
    /// Whether each `details` is open.
    open: Vec<bool>,
    /// The `details` the user toggled, by name.
    toggled: HashMap<(Arc<str>, u32), bool>,
    heights: Heights,
    pixels_per_point: f32,
    /// Text of a row that was laid out for a second time.
    laid_again: usize,
    faces: HashMap<(u16, u32), Face>,
    table_widths: HashMap<u32, Columns>,
    /// When an image last changed the columns of a table.
    table_changes: HashMap<u32, u64>,
    code_advance: f32,
    /// Where each piece of a long code line that is not ASCII ends, as far as
    /// its pieces were laid out, by code block and line.
    line_widths: HashMap<(u32, u32), Vec<PieceEnd>>,
    /// The widest line of each code block among those measured.
    code_widths: HashMap<u32, f32>,
    /// Code blocks whose widest line was measured.
    measured_codes: HashSet<u32>,
    highlights: HashMap<u64, Arc<CodeLines>>,
    highlight_job: Option<HighlightJob>,
    /// Time spent on highlighting this document.
    highlight_spent: Duration,
    /// Code blocks on screen that wait for their colors.
    highlight_wanted: Vec<u32>,
    hits: Vec<Hit>,
    next_hits: Vec<Hit>,
    /// What was shown when the document was replaced, until it is painted.
    replaced_hits: Vec<Hit>,
    /// What the primary button was pressed on, as it was shown then.
    pressed: Option<(HitKind, Arc<str>)>,
    texts: Vec<PaintedText>,
    cells: Vec<PaintedCell>,
    /// How many cells what is painted is in.
    cell_depth: usize,
    selection: Option<Selection>,
    dragging_selection: bool,
    copy_hovered: bool,
    focus: Option<u32>,
    keyboard_nav: bool,
    /// The view was focused by a press, which shows no focus ring.
    pointer_focus: bool,
    scroll_y: f32,
    scroll_override: Option<f32>,
    jump: Option<Jump>,
    reveal: Option<(u32, u8)>,
    region_offsets: HashMap<Region, f32>,
    region_scroll: Option<(Region, f32)>,
    column: Rect,
    viewport_height: f32,
    activation: Option<u32>,
    /// Code block currently showing the brief "Copied" check confirmation.
    copied_code: Option<(u32, u64, Instant)>,
    /// Raw code block text to write to the clipboard this frame.
    pending_copy: Option<String>,
    stats: RenderStats,
    /// Rows laid out in the last frame.
    laid_rows: HashSet<u32>,
    images: Option<DocumentImages>,
    painted_images: Vec<PaintedImage>,
}

impl std::fmt::Debug for RenderedView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedView")
            .field("kind", &self.kind)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl Drop for RenderedView {
    fn drop(&mut self) {
        PARSER_POOL.cancel(self.serial);
        if let Some(content) = self.job.take().and_then(|job| job.receiver.try_recv().ok()) {
            retire(Some(content));
        }
        retire(self.content.take());
    }
}

/// Drops `content`, away from this thread when it is large.
fn retire(content: Option<Arc<Content>>) {
    let Some(content) = content else { return };
    let flow = &content.flow;
    let parts = flow.spans.len() + flow.rows.len() + flow.slots.len() + flow.targets.len();
    if parts > RETIRE_PARTS {
        // Without a thread the content is dropped here, with the closure.
        let spawned = std::thread::Builder::new()
            .name("made-markup-drop".to_owned())
            .spawn(move || drop(content));
        drop(spawned);
    }
}

// ── Model and parsing ───────────────────────────────────────────────────────

impl RenderedView {
    /// A view with nothing to show until [`Self::set_source`] is called.
    #[must_use]
    pub fn new(kind: MarkupKind) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            kind,
            serial,
            id: egui::Id::unique(("made-rendered-view", serial)),
            source: String::new(),
            has_source: false,
            generation: RootGeneration::INITIAL,
            revision: 0,
            key: ParseKey::new(RootGeneration::INITIAL, 0),
            debounce: EDIT_DEBOUNCE,
            due: None,
            job: None,
            failed: false,
            content: None,
            open: Vec::new(),
            toggled: HashMap::new(),
            heights: Heights::default(),
            pixels_per_point: 0.0,
            laid_again: 0,
            faces: HashMap::new(),
            table_widths: HashMap::new(),
            table_changes: HashMap::new(),
            code_advance: 0.0,
            line_widths: HashMap::new(),
            code_widths: HashMap::new(),
            measured_codes: HashSet::new(),
            highlights: HashMap::new(),
            highlight_job: None,
            highlight_spent: Duration::ZERO,
            highlight_wanted: Vec::new(),
            hits: Vec::new(),
            next_hits: Vec::new(),
            replaced_hits: Vec::new(),
            pressed: None,
            texts: Vec::new(),
            cells: Vec::new(),
            cell_depth: 0,
            selection: None,
            dragging_selection: false,
            copy_hovered: false,
            focus: None,
            keyboard_nav: false,
            pointer_focus: false,
            scroll_y: 0.0,
            scroll_override: None,
            jump: None,
            reveal: None,
            region_offsets: HashMap::new(),
            region_scroll: None,
            column: Rect::NOTHING,
            viewport_height: 0.0,
            activation: None,
            copied_code: None,
            pending_copy: None,
            stats: RenderStats::default(),
            laid_rows: HashSet::new(),
            images: None,
            painted_images: Vec::new(),
        }
    }

    /// Gives the view the images of its document. Without them every image
    /// shows its alternative text, and nothing is read or fetched.
    pub fn set_images(&mut self, mut images: DocumentImages) {
        if let Some(content) = &self.content {
            images.set_sources(&content.flow.images, content.flow.images_withheld);
        }
        self.images = Some(images);
    }

    /// Asks for the local images again, as after a document of a server moved.
    pub fn read_images_again(&mut self) {
        if let Some(images) = &mut self.images {
            images.read_again();
        }
    }

    /// Reads local images with `reader` from now on, as after the document
    /// moved.
    pub fn set_image_reader(&mut self, reader: LocalReader) {
        if let Some(images) = &mut self.images {
            images.set_reader(reader);
        }
    }

    /// Tries the images that failed again. Returns `true` when there are some.
    pub fn refresh_images(&mut self) -> bool {
        self.images.as_mut().is_some_and(DocumentImages::refresh)
    }

    /// The images of the document.
    #[must_use]
    pub const fn images(&self) -> Option<&DocumentImages> {
        self.images.as_ref()
    }

    /// The image places painted in the last frame, in document order.
    #[must_use]
    pub fn painted_images(&self) -> &[PaintedImage] {
        &self.painted_images
    }

    /// Changes how long an edit waits before the source is parsed again.
    pub fn set_debounce(&mut self, debounce: Duration) {
        self.debounce = debounce;
    }

    /// The parser this view uses.
    #[must_use]
    pub const fn kind(&self) -> MarkupKind {
        self.kind
    }

    /// The widget id that holds keyboard focus for the view.
    #[must_use]
    pub fn focus_id(&self) -> egui::Id {
        self.id.with("focus")
    }

    /// The widget id exposing the accessible name of a code block copy button.
    #[must_use]
    pub fn code_copy_widget_id(&self, code: u32) -> egui::Id {
        self.id.with(("code-copy", code))
    }

    /// The key of the newest source: a parse result is applied only if it
    /// carries this key.
    #[must_use]
    pub const fn current_key(&self) -> ParseKey {
        self.key
    }

    /// The newest parsed document, without its blocks and footnotes, which are
    /// kept as rows only. It can be older than the source while a parse is
    /// pending.
    #[must_use]
    pub fn document(&self) -> Option<&Document> {
        self.content.as_ref().map(|content| &content.document)
    }

    /// `true` while a parse is running or waiting for its debounce.
    #[must_use]
    pub fn is_parsing(&self) -> bool {
        self.job.is_some() || self.due.is_some()
    }

    /// `true` while code on screen waits for its colors.
    #[must_use]
    pub fn is_highlighting(&self) -> bool {
        self.highlight_job.is_some() || !self.highlight_wanted.is_empty()
    }

    /// Counters of the last frame.
    #[must_use]
    pub const fn stats(&self) -> RenderStats {
        self.stats
    }

    /// The clickable areas painted in the last frame.
    #[must_use]
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }

    /// What Tab reaches, in order: the kind and the target as written of each
    /// link, footnote reference and summary that is not hidden.
    #[must_use]
    pub fn focusables(&self) -> Vec<(HitKind, Arc<str>)> {
        let Some(content) = self.content.as_ref() else {
            return Vec::new();
        };
        (0..content.flow.targets.len() as u32)
            .filter(|target| self.target_shown(&content.flow, *target))
            .map(|target| {
                let target = &content.flow.targets[target as usize];
                (target.kind, Arc::clone(&target.raw))
            })
            .collect()
    }

    /// The rectangles of the focused link or summary, if any.
    #[must_use]
    pub fn focused_rects(&self) -> Vec<Rect> {
        let Some(focus) = self.focus else {
            return Vec::new();
        };
        self.hits
            .iter()
            .filter(|hit| hit.target == focus)
            .map(|hit| hit.rect)
            .collect()
    }

    /// The text column of the last frame.
    #[must_use]
    pub const fn content_rect(&self) -> Rect {
        self.column
    }

    /// The vertical scroll position.
    #[must_use]
    pub const fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }

    /// Tells the view the text it shows. Nothing is parsed on this thread:
    /// the parse runs on a worker, the first one at once and later ones after
    /// the debounce, and only the newest result is ever applied.
    pub fn set_source(&mut self, text: &str, generation: RootGeneration) {
        if self.has_source && self.generation == generation && self.source == text {
            return;
        }
        let first = !self.has_source;
        self.has_source = true;
        self.source.clear();
        self.source.push_str(text);
        self.generation = generation;
        self.revision += 1;
        self.key = ParseKey::new(generation, self.revision);
        let wait = if first { Duration::ZERO } else { self.debounce };
        self.due = Some(Instant::now() + wait);
        self.failed = false;
    }

    /// Applies a finished parse and starts the next one. Returns `true` when
    /// the shown document changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(job) = &self.job {
            match job.receiver.try_recv() {
                Ok(content) => {
                    let key = job.key;
                    self.job = None;
                    if content.document.is_current(self.key) && key == self.key {
                        self.accept(content);
                        changed = true;
                    } else {
                        retire(Some(content));
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.job = None;
                    self.failed = true;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.due.is_some_and(|due| Instant::now() >= due) {
            // A parse of an older text is not waited for.
            self.due = None;
            self.start_parse();
        }
        if let Some(job) = &self.highlight_job {
            match job.result.try_recv() {
                Ok((done, spent)) => {
                    self.highlight_spent += spent;
                    if self.highlights.len() > HIGHLIGHTS_KEPT {
                        self.highlights.clear();
                    }
                    self.highlights.extend(done);
                    self.highlight_job = None;
                }
                Err(TryRecvError::Disconnected) => self.highlight_job = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        changed
    }

    fn start_parse(&mut self) {
        let (sender, receiver) = mpsc::channel();
        let text = self.source.clone();
        let key = self.key;
        let kind = self.kind;
        let wake = crate::wake::ambient();
        let started = Pool::submit(&PARSER_POOL, self.serial, move || {
            let mut document = match kind {
                MarkupKind::Markdown => parse_markdown(&text, key),
                MarkupKind::Html => parse_html(&text, key),
            };
            let flow = Flow::build(&document);
            // The rows hold all of it: what is kept of an open document is
            // those, and the targets of fragments.
            document.blocks = Vec::new();
            document.footnotes = Vec::new();
            // A result nobody waits for any more is dropped here.
            drop(sender.send(Arc::new(Content { document, flow })));
            wake.wake();
        });
        if started {
            self.job = Some(ParseJob { key, receiver });
        } else {
            self.failed = true;
        }
    }

    fn accept(&mut self, content: Arc<Content>) {
        self.open.clear();
        self.open
            .extend(content.flow.details.iter().map(|details| details.open));
        for (name, open) in &self.toggled {
            if let Some(index) = content.flow.details_named(name) {
                self.open[index as usize] = *open;
            }
        }
        let top = self.top_row();
        let old = self.content.replace(Arc::clone(&content));
        self.jump = match (old.as_ref(), top) {
            (Some(old), Some((row, at))) if !content.flow.rows.is_empty() => {
                Some(Jump::At(content.flow.row_of(&old.flow, row), at))
            }
            _ => None,
        };
        // What is selected stays so while that and all above it is the same.
        self.selection = self.selection.filter(|selection| {
            let rows = ..=selection.range().1.row as usize;
            let before = old.as_ref().and_then(|old| old.flow.prints.get(rows));
            before.is_some() && before == content.flow.prints.get(rows)
        });
        if let Some(images) = &mut self.images {
            images.set_sources(&content.flow.images, content.flow.images_withheld);
        }
        self.highlights
            .retain(|hash, _| content.flow.code_hashes.contains(hash));
        retire(old);
        self.heights = Heights::default();
        self.table_widths.clear();
        self.table_changes.clear();
        self.line_widths.clear();
        self.code_widths.clear();
        self.measured_codes.clear();
        self.region_offsets.clear();
        self.highlight_wanted.clear();
        self.highlight_spent = Duration::ZERO;
        if self.replaced_hits.is_empty() {
            self.replaced_hits = std::mem::take(&mut self.hits);
        }
        self.hits.clear();
        self.texts.clear();
        self.cells.clear();
        self.laid_rows.clear();
        self.focus = None;
        self.reveal = None;
        self.dragging_selection = false;
        self.copy_hovered = false;
    }

    /// The row at the top of the viewport and where it starts in it, unless
    /// the document is at its top.
    fn top_row(&self) -> Option<(u32, f32)> {
        let offset = f64::from(self.scroll_y - TOP_PADDING);
        if offset <= 0.0 || self.heights.extents.is_empty() {
            return None;
        }
        let row = self.heights.row_at(offset);
        Some((row as u32, (self.heights.top(row) - offset) as f32))
    }

    /// Scrolls to the heading or element named `name` (a fragment, without
    /// `#`). Returns `false` when the document has no such anchor.
    pub fn scroll_to_anchor(&mut self, name: &str) -> bool {
        let Some(content) = self.content.clone() else {
            return false;
        };
        let Some(row) = content.flow.anchor_row(&content.document, name) else {
            return false;
        };
        self.scroll_to_row(&content.flow, row);
        true
    }

    /// Brings `row` to the top, opening what hides it.
    fn scroll_to_row(&mut self, flow: &Flow, row: u32) {
        let Some(shown) = flow.rows.get(row as usize) else {
            return;
        };
        self.open_to(flow, shown.details);
        self.jump = Some(Jump::Row(row));
    }

    fn open_to(&mut self, flow: &Flow, innermost: u32) {
        let mut details = innermost;
        while details != NONE {
            if !self.open[details as usize] {
                self.set_open(flow, details, true);
            }
            details = flow.details[details as usize].parent;
        }
    }

    fn set_open(&mut self, flow: &Flow, details: u32, open: bool) {
        let info = &flow.details[details as usize];
        self.open[details as usize] = open;
        self.toggled.insert(info.name.clone(), open);
        self.selection = None;
        self.table_widths.clear();
        if self.heights.extents.len() != flow.rows.len() {
            return;
        }
        let width = self.heights.width;
        for row in std::iter::once(info.row).chain(info.rows.clone()) {
            let extent = self.estimate(flow, row as usize, width);
            self.heights.extents[row as usize] = extent;
            self.heights.known[row as usize] = false;
        }
        self.heights.rebuild_sums();
    }

    // ── What is hidden ──────────────────────────────────────────────────────

    /// Whether every `details` from `innermost` up is open.
    fn shown(&self, flow: &Flow, innermost: u32) -> bool {
        self.outermost_closed(flow, innermost).is_none()
    }

    fn outermost_closed<'a>(&self, flow: &'a Flow, innermost: u32) -> Option<&'a DetailsInfo> {
        let mut closed = None;
        let mut details = innermost;
        while details != NONE {
            let info = &flow.details[details as usize];
            if !self.open[details as usize] {
                closed = Some(info);
            }
            details = info.parent;
        }
        closed
    }

    fn next_row(&self, flow: &Flow, row: u32) -> Option<u32> {
        let mut next = row + 1;
        loop {
            let shown = flow.rows.get(next as usize)?;
            match self.outermost_closed(flow, shown.details) {
                Some(closed) if closed.rows.end > next => next = closed.rows.end,
                Some(_) => next += 1,
                None => return Some(next),
            }
        }
    }

    fn previous_row(&self, flow: &Flow, row: u32) -> Option<u32> {
        let mut previous = row.checked_sub(1)?;
        loop {
            let shown = flow.rows.get(previous as usize)?;
            match self.outermost_closed(flow, shown.details) {
                Some(closed) if closed.rows.start <= previous => {
                    previous = closed.rows.start.checked_sub(1)?;
                }
                Some(_) => previous = previous.checked_sub(1)?,
                None => return Some(previous),
            }
        }
    }

    /// The nearest row at or after `row` that is shown, or else before it.
    fn shown_row(&self, flow: &Flow, row: u32) -> Option<u32> {
        let found = flow.rows.get(row as usize)?;
        if self.shown(flow, found.details) {
            return Some(row);
        }
        self.next_row(flow, row)
            .or_else(|| self.previous_row(flow, row))
    }

    fn target_shown(&self, flow: &Flow, target: u32) -> bool {
        let target = &flow.targets[target as usize];
        !target.empty && self.shown(flow, target.details)
    }

    /// The target after (`forward`) or before the focused one.
    fn step_focus(&self, flow: &Flow, forward: bool) -> Option<u32> {
        let len = flow.targets.len() as u32;
        let mut next = match (self.focus, forward) {
            (None, true) => 0,
            (None, false) => len.checked_sub(1)?,
            (Some(focus), true) => focus + 1,
            (Some(focus), false) => focus.checked_sub(1)?,
        };
        loop {
            let target = flow.targets.get(next as usize)?;
            let closed = self.outermost_closed(flow, target.details);
            if !target.empty && closed.is_none() {
                return Some(next);
            }
            // Skip everything in a closed section at once.
            let section = closed.filter(|closed| closed.rows.contains(&target.row));
            next = match (section, forward) {
                (Some(closed), true) => flow
                    .targets
                    .partition_point(|target| target.row < closed.rows.end)
                    .max(next as usize + 1) as u32,
                (Some(closed), false) => (flow
                    .targets
                    .partition_point(|target| target.row < closed.rows.start)
                    as u32)
                    .min(next)
                    .checked_sub(1)?,
                (None, true) => next + 1,
                (None, false) => next.checked_sub(1)?,
            };
        }
    }
}

// ── The frame ───────────────────────────────────────────────────────────────

impl RenderedView {
    /// Paints the view in the whole of `ui` and reports what the user did.
    pub fn ui(&mut self, ui: &mut Ui, params: &RenderedParams) -> RenderedOutput {
        let mut output = RenderedOutput::default();
        self.poll();
        // A parse and the colors of the code wake the window when they are
        // done; an edit's debounce ends at a deadline.
        if let Some(due) = self.due {
            ui.ctx()
                .request_repaint_after(due.saturating_duration_since(Instant::now()));
        }
        if let Some((_, _, at)) = self.copied_code {
            if at.elapsed() >= CODE_COPY_FEEDBACK {
                self.copied_code = None;
            }
        }
        let mut outer = ui.available_rect_before_wrap();
        ui.painter().rect_filled(outer, 0.0, theme::BG_CARD);
        self.poll_images(ui);
        let limited = self.images.as_ref().is_some_and(DocumentImages::is_limited);
        let helper = self
            .images
            .as_ref()
            .is_some_and(DocumentImages::needs_helper);
        if (limited || helper) && outer.height() > 4.0 * NOTE_HEIGHT {
            outer.max.y -= NOTE_HEIGHT;
            ui.set_max_height(outer.height());
            let note = if helper {
                format!("{IMAGES_NOTE} {NEEDS_UPDATED_HELPER}")
            } else {
                IMAGES_NOTE.to_owned()
            };
            paint_images_note(ui, outer, note);
        }
        let focus_id = self.focus_id();
        let surface = ui.interact(outer, focus_id, Sense::click_and_drag());
        let pressed = ui.input(|input| input.pointer.any_pressed()) && surface.contains_pointer();
        if pressed && params.interactive {
            ui.memory_mut(|memory| memory.request_focus(focus_id));
            self.pointer_focus = true;
            self.keyboard_nav = false;
        }
        self.note_press(ui, surface.contains_pointer() && params.interactive);
        let popup_id = focus_id.with("made-rendered-menu");
        let menu_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        if menu_open && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            egui::Popup::close_id(ui.ctx(), popup_id);
        }
        let focused = ui.memory(|memory| memory.has_focus(focus_id));
        // While something over the view owns the keyboard, focus left on it is
        // not held there.
        if focused {
            let held = params.interactive && !menu_open;
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    focus_id,
                    EventFilter {
                        horizontal_arrows: false,
                        vertical_arrows: held,
                        tab: held,
                        escape: params.interactive,
                    },
                );
            });
        } else {
            self.focus = None;
            self.keyboard_nav = false;
            self.pointer_focus = false;
        }
        self.viewport_height = outer.height();
        let Some(content) = self.content.clone() else {
            let message = if self.failed {
                "This document could not be rendered. Switch to Source."
            } else {
                "Rendering\u{2026}"
            };
            ui.put(
                Rect::from_min_size(
                    outer.min + egui::vec2(SIDE_PADDING, TOP_PADDING),
                    outer.size(),
                ),
                egui::Label::new(theme::micro(message)),
            );
            return output;
        };
        self.activation = None;
        if focused && params.interactive && !menu_open {
            self.keyboard(ui, &content.flow, &mut output);
        }
        self.stats = RenderStats::default();
        self.next_hits.clear();
        self.texts.clear();
        self.cells.clear();
        self.painted_images.clear();
        self.highlight_wanted.clear();
        self.copy_hovered = false;
        self.paint_document(ui, &content.flow, outer);
        if let Some(images) = &mut self.images {
            images.reconcile(ui.ctx());
        }
        self.hits = std::mem::take(&mut self.next_hits);
        self.start_highlights(&content);
        if focused && !self.pointer_focus && self.focus.is_none() {
            theme::paint_inside_focus_ring(ui.painter(), outer, CornerRadius::ZERO);
        }
        if params.interactive {
            self.context_menu(ui, &surface, &content.flow);
            self.pointer(ui, outer, surface);
        }
        if let Some(target) = self.activation.take() {
            if params.interactive {
                self.activate(&content, target, &mut output);
                ui.ctx().request_repaint();
            }
        }
        if let Some(text) = self.pending_copy.take() {
            ui.ctx().copy_text(text);
        }
        output
    }

    /// Takes the images that arrived. Nothing is laid out here: what their
    /// sizes change is found out of date when it is placed.
    fn poll_images(&mut self, ui: &Ui) {
        let (Some(images), Some(content)) = (&mut self.images, &self.content) else {
            return;
        };
        let changed = images.frame(ui.ctx());
        if changed.is_empty() {
            return;
        }
        let epoch = images.epoch();
        let tables = &content.flow.tables;
        let changes = &mut self.table_changes;
        self.table_widths.retain(|table, _| {
            let sampled = &tables[*table as usize].images;
            let same = changed.iter().all(|image| !sampled.contains(image));
            if !same {
                changes.insert(*table, epoch);
            }
            same
        });
    }

    /// Whether the height of main row `row` is known and no image changed it
    /// since.
    fn settled(&self, flow: &Flow, row: usize) -> bool {
        if !self.heights.known[row] {
            return false;
        }
        let Some(images) = &self.images else {
            return true;
        };
        let stamp = self.heights.stamps[row];
        let shown = &flow.rows[row];
        let columns = match shown.kind {
            Kind::Table { table, .. } => self.table_changes.get(&table).copied().unwrap_or(0),
            _ => 0,
        };
        columns <= stamp
            && flow
                .row_slots(shown)
                .iter()
                .all(|slot| images.changed(slot.image) <= stamp)
    }

    /// The size of the place of `slot` in `width`, and its image when that is
    /// loaded.
    fn slot_size(&self, slot: &Slot, width: f32) -> Vec2 {
        let room = slot_room(slot, width);
        match &self.images {
            Some(images) => match images.natural(slot.image) {
                Some(natural) => shown_size(natural, room),
                None => place_size(slot, room, images.look(slot.image) == Look::Broken),
            },
            None => place_size(slot, room, false),
        }
    }

    fn activate(&mut self, content: &Content, target: u32, output: &mut RenderedOutput) {
        let flow = &content.flow;
        let Some(target) = flow.targets.get(target as usize) else {
            return;
        };
        match &target.action {
            Action::Toggle(details) => {
                let open = self.open[*details as usize];
                self.set_open(flow, *details, !open);
            }
            Action::Footnote(number) => {
                if let Some(row) = flow.note_row(*number) {
                    self.scroll_to_row(flow, row);
                }
            }
            Action::FootnoteBack(number, occurrence) => {
                if let Some(reference) = flow.reference(*number, *occurrence) {
                    let reference = &flow.targets[reference as usize];
                    self.open_to(flow, reference.details);
                    self.scroll_to_row(flow, reference.row);
                }
            }
            Action::CopyCode(code) => {
                if let Some(info) = flow.codes.get(*code as usize) {
                    self.pending_copy = Some(flow.code_text(info).to_owned());
                    self.copied_code = Some((*code, info.hash, Instant::now()));
                }
            }
            Action::Link(target) => match &target.kind {
                TargetKind::Fragment(name) => {
                    self.scroll_to_anchor(name);
                }
                TargetKind::Web { url } => output.link = Some(LinkActivation::Web(url.clone())),
                TargetKind::File(file) => output.link = Some(LinkActivation::File(file.clone())),
                TargetKind::Data { .. } => {
                    output.link = Some(LinkActivation::Notice(
                        "Links to data are never opened.".to_owned(),
                    ));
                }
                TargetKind::Other { scheme } => {
                    let message = if scheme.is_empty() {
                        "Links to other sites without a scheme are never opened.".to_owned()
                    } else {
                        format!("Links that start with {scheme}: are never opened.")
                    };
                    output.link = Some(LinkActivation::Notice(message));
                }
                TargetKind::Empty => {
                    output.link = Some(LinkActivation::Notice(
                        "This link has no target.".to_owned(),
                    ));
                }
                TargetKind::Invalid => {
                    output.link = Some(LinkActivation::Notice(
                        "This link target is not valid.".to_owned(),
                    ));
                }
            },
        }
        output.raw = output.link.is_some().then(|| Arc::clone(&target.raw));
    }

    // ── Keyboard ────────────────────────────────────────────────────────────

    fn keyboard(&mut self, ui: &mut Ui, flow: &Flow, output: &mut RenderedOutput) {
        let (back, forward, escape, up, down, page_up, page_down, home, end) =
            ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::SHIFT, Key::Tab),
                    input.consume_key(Modifiers::NONE, Key::Tab),
                    input.consume_key(Modifiers::NONE, Key::Escape),
                    input.consume_key(Modifiers::NONE, Key::ArrowUp),
                    input.consume_key(Modifiers::NONE, Key::ArrowDown),
                    input.consume_key(Modifiers::NONE, Key::PageUp),
                    input.consume_key(Modifiers::NONE, Key::PageDown),
                    input.consume_key(Modifiers::NONE, Key::Home),
                    input.consume_key(Modifiers::NONE, Key::End),
                )
            });
        let activate = consume_activation(ui);
        if escape {
            self.focus = None;
            self.keyboard_nav = false;
            output.escape = true;
        }
        if forward || back {
            self.keyboard_nav = true;
            self.pointer_focus = false;
            match self.step_focus(flow, forward) {
                Some(next) => {
                    self.focus = Some(next);
                    self.reveal = Some((next, 0));
                }
                None => {
                    // Past either end: focus leaves the view.
                    self.focus = None;
                    self.keyboard_nav = false;
                    let id = self.focus_id();
                    ui.memory_mut(|memory| memory.surrender_focus(id));
                }
            }
        }
        if activate {
            self.activation = self.focus;
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::A)) {
            self.select_all();
        }
        if self.selection.is_some() {
            let copy = ui.input_mut(|input| {
                let before = input.events.len();
                input
                    .events
                    .retain(|event| !matches!(event, egui::Event::Copy));
                input.events.len() != before
            });
            if copy {
                if let Some(text) = self.selected_text() {
                    ui.ctx().copy_text(text);
                }
            }
        }
        let page = (self.viewport_height * 0.9).max(40.0);
        let limit = self.scroll_limit();
        for (pressed, delta) in [
            (up, -40.0),
            (down, 40.0),
            (page_up, -page),
            (page_down, page),
        ] {
            if pressed {
                self.scroll_override = Some((self.scroll_y + delta).clamp(0.0, limit));
            }
        }
        if home {
            self.scroll_override = Some(0.0);
        }
        if end && limit > 0.0 {
            self.jump = Some(Jump::End);
        }
    }

    /// The largest scroll position, by the heights known so far.
    fn scroll_limit(&self) -> f32 {
        (self.document_height() - self.viewport_height).max(0.0)
    }

    fn document_height(&self) -> f32 {
        self.heights.total() as f32 + TOP_PADDING + BOTTOM_PADDING
    }

    // ── Pointer ─────────────────────────────────────────────────────────────

    /// Remembers what the primary button is pressed on: what the last frame
    /// showed there, as that is what the user saw. Nothing when the press is
    /// not `taken`.
    fn note_press(&mut self, ui: &Ui, taken: bool) {
        let shown = if self.replaced_hits.is_empty() {
            &self.hits
        } else {
            &self.replaced_hits
        };
        let pressed = ui.input(|input| {
            input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                } => Some(*pos),
                _ => None,
            })
        });
        if let Some(pos) = pressed {
            let hit = shown.iter().rfind(|hit| hit.visible.contains(pos));
            self.pressed = hit
                .filter(|_| taken)
                .map(|hit| (hit.kind, Arc::clone(&hit.raw)));
        }
        self.replaced_hits.clear();
    }

    fn pointer(&mut self, ui: &Ui, outer: Rect, surface: egui::Response) {
        let pointer = ui.input(|input| input.pointer.interact_pos());
        let surface_hovered = surface.hovered() || self.copy_hovered;
        let under = pointer
            .filter(|_| surface_hovered)
            .and_then(|pos| self.hits.iter().rposition(|hit| hit.visible.contains(pos)));
        if surface.drag_started_by(egui::PointerButton::Primary) {
            let origin = ui.input(|input| input.pointer.press_origin());
            let on_copy = origin.is_some_and(|pos| {
                self.hits
                    .iter()
                    .any(|hit| hit.kind == HitKind::CopyCode && hit.visible.contains(pos))
            });
            self.dragging_selection = !on_copy;
            if self.dragging_selection {
                self.selection = origin
                    .and_then(|pos| self.text_at(pos))
                    .map(|at| Selection {
                        anchor: at,
                        head: at,
                    });
            }
        }
        if surface.dragged_by(egui::PointerButton::Primary) {
            if !self.dragging_selection {
                return;
            }
            if let (Some(pos), true) = (pointer, self.selection.is_some()) {
                if let (Some(head), Some(selection)) = (self.text_at(pos), &mut self.selection) {
                    selection.head = head;
                }
                let beyond = if pos.y < outer.top() {
                    pos.y - outer.top()
                } else {
                    (pos.y - outer.bottom()).max(0.0)
                };
                if beyond != 0.0 {
                    let limit = self.scroll_limit();
                    let step = (beyond * 0.5).clamp(-60.0, 60.0);
                    self.scroll_override = Some((self.scroll_y + step).clamp(0.0, limit));
                }
                ui.ctx().request_repaint();
            }
            ui.ctx().set_cursor_icon(CursorIcon::Text);
            return;
        }
        self.dragging_selection = false;
        // Not `clicked`, which Enter and Space set too while the view is focused.
        if surface.clicked_by(egui::PointerButton::Primary) {
            // The document may have changed since the press: what is there now
            // is not what was meant, unless it is the same.
            let pressed = self.pressed.take();
            let same = |hit: &usize| {
                let hit = &self.hits[*hit];
                let pressed = pressed.as_ref();
                pressed.is_some_and(|(kind, raw)| (*kind, raw) == (hit.kind, &hit.raw))
            };
            if let Some(hit) = under.filter(same) {
                let hit = &self.hits[hit];
                if hit.kind != HitKind::CopyCode {
                    self.selection = None;
                }
                let target = hit.target;
                self.activation = Some(target);
                self.focus = Some(target);
                self.keyboard_nav = false;
            } else {
                self.selection = None;
            }
        }
        if let Some(hit) = under {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let tooltip = Arc::clone(&self.hits[hit].tooltip);
            if self.hits[hit].kind != HitKind::Summary {
                surface.on_hover_text_at_pointer(tooltip.to_string());
            }
        } else if surface.hovered()
            && pointer.is_some_and(|pos| self.texts.iter().any(|text| text.rect.contains(pos)))
        {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
    }

    /// The place in the text nearest to `pos`. In a table that is in the cell
    /// nearest to it, wherever the text of that cell is.
    fn text_at(&self, pos: Pos2) -> Option<TextPos> {
        let (mut texts, mut cells) = (0..self.texts.len(), 0..self.cells.len());
        loop {
            match self.nearest(pos, texts, cells)? {
                Painted::Text(text) => {
                    let text = &self.texts[text];
                    return Some(TextPos {
                        row: text.row,
                        part: text.part,
                        at: text.start + char_at(&text.galley, pos - text.origin),
                    });
                }
                Painted::Cell(cell) => {
                    let inner = &self.cells[cell];
                    texts = inner.texts.clone();
                    cells = cell + 1..inner.cells_end;
                }
            }
        }
    }

    /// What is nearest to `pos` among `texts`, those of a cell or of the whole
    /// document, and `cells`, which are the cells there. A text in one of them
    /// is not looked at.
    fn nearest(&self, pos: Pos2, texts: Range<usize>, cells: Range<usize>) -> Option<Painted> {
        let mut best: Option<((f32, f32), Painted)> = None;
        let mut offer = |rect: Rect, painted: Painted| {
            let y = (rect.top() - pos.y).max(pos.y - rect.bottom()).max(0.0);
            let x = (rect.left() - pos.x).max(pos.x - rect.right()).max(0.0);
            if best.is_none_or(|(nearest, _)| (y, x) < nearest) {
                best = Some(((y, x), painted));
            }
        };
        let (mut text, mut cell) = (texts.start, cells.start);
        loop {
            let inner = self.cells.get(cell).filter(|_| cell < cells.end);
            let end = inner.map_or(texts.end, |inner| inner.texts.start);
            for (index, painted) in self.texts.iter().enumerate().take(end).skip(text) {
                offer(painted.rect, Painted::Text(index));
            }
            let Some(inner) = inner else {
                return best.map(|(_, painted)| painted);
            };
            if !inner.texts.is_empty() {
                offer(inner.rect, Painted::Cell(cell));
            }
            (text, cell) = (inner.texts.end, inner.cells_end);
        }
    }

    fn visible_text_bounds(&self, flow: &Flow) -> Option<(TextPos, TextPos)> {
        let mut first: Option<TextPos> = None;
        let mut last: Option<TextPos> = None;
        let mut row = (!flow.rows.is_empty()).then_some(0_u32);
        while let Some(index) = row {
            let shown = &flow.rows[index as usize];
            let mut part = 0;
            self.row_texts(flow, shown, &mut part, "", &mut |part, _, text| {
                let len = text.chars().count();
                if len > 0 {
                    if first.is_none() {
                        first = Some(TextPos {
                            row: index,
                            part,
                            at: 0,
                        });
                    }
                    last = Some(TextPos {
                        row: index,
                        part,
                        at: len,
                    });
                }
            });
            row = self.next_row(flow, index);
        }
        match (first, last) {
            (Some(anchor), Some(head)) if anchor != head => Some((anchor, head)),
            _ => None,
        }
    }

    /// Selects all visible text in the rendered document.
    pub fn select_all(&mut self) {
        let Some(content) = self.content.as_ref() else {
            return;
        };
        if let Some((anchor, head)) = self.visible_text_bounds(&content.flow) {
            self.selection = Some(Selection { anchor, head });
        }
    }

    fn context_menu(&mut self, ui: &Ui, surface: &egui::Response, flow: &Flow) {
        let keyboard = surface.has_focus()
            && ui.ctx().input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: Key::Menu,
                            pressed: true,
                            ..
                        } | egui::Event::Key {
                            key: Key::F10,
                            pressed: true,
                            modifiers: Modifiers { shift: true, .. },
                            ..
                        }
                    )
                })
            });
        let pointer = surface.secondary_clicked();
        let popup_id = surface.id.with("made-rendered-menu");
        let from_keyboard_id = popup_id.with("keyboard");
        if keyboard || pointer {
            ui.ctx()
                .data_mut(|data| data.insert_temp(from_keyboard_id, keyboard && !pointer));
        }
        let anchored_to_widget = ui
            .ctx()
            .data(|data| data.get_temp::<bool>(from_keyboard_id))
            .unwrap_or(false);
        let popup = egui::Popup::menu(surface)
            .id(popup_id)
            .open_memory((keyboard || pointer).then_some(egui::SetOpenCommand::Bool(true)));
        let popup = if anchored_to_widget {
            popup.anchor(surface.rect)
        } else {
            popup.at_pointer_fixed()
        };
        popup.show(|ui| {
            let menu_width = theme::context_menu_width(ui, &["Copy", "Select All"]);
            ui.set_width(menu_width);
            let selected = self.selected_text();
            let copy = theme::context_menu_action(
                ui,
                popup_id.with("copy"),
                "Copy",
                selected.is_some(),
                menu_width,
            );
            if copy.activated {
                if let Some(text) = selected {
                    ui.ctx().copy_text(text);
                }
                ui.ctx()
                    .memory_mut(|memory| memory.request_focus(surface.id));
                ui.close();
            }
            let has_selectable = self.visible_text_bounds(flow).is_some();
            let select_all = theme::context_menu_action(
                ui,
                popup_id.with("select-all"),
                "Select All",
                has_selectable,
                menu_width,
            );
            if select_all.activated {
                self.select_all();
                ui.ctx()
                    .memory_mut(|memory| memory.request_focus(surface.id));
                ui.close();
            }
        });
    }

    /// The selected text, as copied.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection.filter(|s| s.anchor != s.head)?;
        let content = self.content.as_ref()?;
        let flow = &content.flow;
        let (from, to) = selection.range();
        let mut out = String::new();
        let mut started = false;
        let mut row = Some(from.row);
        while let Some(index) = row.filter(|row| *row <= to.row) {
            let shown = &flow.rows[index as usize];
            let lead = match shown.kind {
                Kind::Text { .. } if shown.has(flag::CONTINUES) => "",
                Kind::Code { .. } if shown.has(flag::CONTINUES) => "\n",
                _ if shown.gap >= LIST_BLOCK_GAP => "\n\n",
                _ => "\n",
            };
            let mut part = 0;
            self.row_texts(flow, shown, &mut part, lead, &mut |part, lead, text| {
                let len = text.chars().count();
                if let Some((begin, end)) = selection.within(index, part, 0, len) {
                    if started {
                        out.push_str(lead);
                    }
                    started = true;
                    out.extend(text.chars().skip(begin).take(end - begin));
                }
            });
            row = self.next_row(flow, index);
        }
        (!out.is_empty()).then_some(out)
    }

    /// Calls `each` with every text of `row`, in reading order, empty ones
    /// included: its part, what separates it from the text before it and the
    /// text. The first one is separated by `lead`.
    fn row_texts(
        &self,
        flow: &Flow,
        row: &Row,
        part: &mut u64,
        lead: &'static str,
        each: &mut dyn FnMut(u64, &'static str, &str),
    ) {
        match row.kind {
            Kind::Text { start, end } => {
                each(*part, lead, flow.span_text(start, end));
                *part += 1;
            }
            Kind::Code { code, first, lines } => {
                let code = &flow.codes[code as usize];
                for line in first..first + lines {
                    let lead = if line == first { lead } else { "\n" };
                    each(*part, lead, flow.code_line(code, line));
                    *part += 1;
                }
            }
            Kind::Images { .. } | Kind::Rule => {}
            Kind::Table { row, .. } => {
                let cells = flow.table_rows[row as usize].cells.clone();
                let outer = *part;
                let cells = &flow.cells[cells.start as usize..cells.end as usize];
                for (index, cell) in cells.iter().enumerate() {
                    *part = cell_part(*part, outer, index as u32);
                    let first = *part;
                    let mut lead = if index == 0 { lead } else { "\t" };
                    for row in &flow.cell_rows[cell.rows.start as usize..cell.rows.end as usize] {
                        if self.shown(flow, row.details) {
                            let before = *part;
                            let cut =
                                row.has(flag::CONTINUES) && matches!(row.kind, Kind::Text { .. });
                            let own = if cut { "" } else { lead };
                            self.row_texts(flow, row, part, own, each);
                            if *part != before {
                                lead = "\n";
                            }
                        }
                    }
                    // A cell without text still has its place in the row.
                    if *part == first {
                        each(first, lead, "");
                    }
                }
            }
        }
    }
}

/// Consumes Enter and Space. Returns `true` when one of them was pressed
/// anew: a key held down repeats, and a repeat activates nothing.
pub(crate) fn consume_activation(ui: &Ui) -> bool {
    ui.input_mut(|input| {
        let pressed = input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: Key::Enter | Key::Space,
                    pressed: true,
                    repeat: false,
                    ..
                }
            )
        });
        let enter = input.consume_key(Modifiers::NONE, Key::Enter);
        let space = input.consume_key(Modifiers::NONE, Key::Space);
        pressed && (enter || space)
    })
}

/// The first part of cell `index` of a table row whose own first part is
/// `outer`, after `part`. A row of the flow starts at 0 and keeps room for any
/// cell, so a cell that is not laid out does not move the next ones.
const fn cell_part(part: u64, outer: u64, index: u32) -> u64 {
    if outer == 0 {
        (index as u64 + 1) << 40
    } else {
        ((part >> 16) + 1) << 16
    }
}

// ── Placing the rows of a frame ─────────────────────────────────────────────

impl RenderedView {
    fn paint_document(&mut self, ui: &mut Ui, flow: &Flow, outer: Rect) {
        let available = outer.width();
        let width = (available - 2.0 * SIDE_PADDING)
            .clamp(40.0, COLUMN_MAX_WIDTH)
            .min(available.max(1.0));
        let left = outer.left() + (available - width) / 2.0;
        self.column = Rect::from_min_size(
            Pos2::new(left, outer.top()),
            egui::vec2(width, outer.height()),
        );
        self.prepare(ui, flow, width);

        // The height of the document changes as its rows are laid out: an edge
        // that moves must not spring.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        let mut area = ScrollArea::vertical()
            .id_salt(self.id.with("scroll"))
            .auto_shrink([false, false]);
        if let Some(offset) = self.scroll_override.take() {
            area = area.vertical_scroll_offset(offset.max(0.0));
        }
        let output = area.show_viewport(ui, |ui, viewport| {
            // The rows come first: the area is as tall as their heights, so a
            // scroll position they give is inside it at once.
            let placed = self.place_rows(ui, flow, width, viewport);
            let height = self.document_height().max(viewport.height());
            let (rect, _) = ui.allocate_exact_size(egui::vec2(available, height), Sense::hover());
            // Rows are placed from the top of the viewport, so a position far
            // down a long document keeps its precision.
            let area = Area {
                left,
                top: rect.top() + viewport.top(),
                width,
            };
            self.stats.blocks_painted = placed.len();
            let mut painted = HashSet::with_capacity(placed.len());
            painted.extend(placed.iter().map(|placed| placed.main));
            self.paint_list(ui, flow, &placed, area, &mut 0);
            self.laid_rows = painted;
        });
        self.scroll_y = self
            .scroll_override
            .unwrap_or(output.state.clamped_offset().y);
        if let Some((target, tries)) = self.reveal.take() {
            self.reveal_target(flow, target, tries, outer);
            ui.ctx().request_repaint();
        }
        if self.scroll_override.is_some() || self.jump.is_some() {
            ui.ctx().request_repaint();
        }
    }

    /// Resets what depends on the width of the column and on the scale of the
    /// screen. The row at the top of the viewport stays there.
    fn prepare(&mut self, ui: &Ui, flow: &Flow, width: f32) {
        let scale = ui.ctx().pixels_per_point();
        if (scale - self.pixels_per_point).abs() > f32::EPSILON {
            self.pixels_per_point = scale;
            self.faces.clear();
            self.table_widths.clear();
            self.line_widths.clear();
            self.code_widths.clear();
            self.measured_codes.clear();
            self.code_advance =
                ui.fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(CODE_SIZE), 'm'));
            self.heights.width = 0.0;
        }
        let fresh = self.heights.extents.len() != flow.rows.len();
        if !fresh && (self.heights.width - width).abs() <= 0.5 {
            return;
        }
        if !fresh && self.jump.is_none() {
            self.jump = self.top_row().map(|(row, at)| Jump::At(row, at));
        }
        self.heights.width = width;
        self.heights.extents.clear();
        for row in 0..flow.rows.len() {
            let extent = self.estimate(flow, row, width);
            self.heights.extents.push(extent);
        }
        self.heights.known.clear();
        self.heights.known.resize(flow.rows.len(), false);
        self.heights.stamps.clear();
        self.heights.stamps.resize(flow.rows.len(), 0);
        self.heights.rebuild_sums();
    }

    /// The gap and height of `row` before it is laid out.
    fn estimate(&self, flow: &Flow, row: usize, width: f32) -> f32 {
        let row = &flow.rows[row];
        if row.details != NONE && !self.shown(flow, row.details) {
            return 0.0;
        }
        let width = (width - row.left).max(20.0);
        let height = match row.kind {
            Kind::Text { .. } => {
                let lines = (row.width * row.scale / width).ceil().max(1.0);
                lines * line_height(row.scale)
                    + if row.has(flag::RULE) {
                        HEADING_RULE
                    } else {
                        0.0
                    }
            }
            Kind::Images { start, end } => {
                ((end - start) as f32 * 72.0 / width).ceil().max(1.0) * 27.0
            }
            Kind::Code { code, first, lines } => {
                code_height(&flow.codes[code as usize], first, lines)
            }
            Kind::Rule => RULE_HEIGHT,
            Kind::Table { row, .. } => {
                let row = &flow.table_rows[row as usize];
                row.lines * line_height(1.0) + 2.0 * TABLE_CELL_PAD_Y + row_borders(row.last)
            }
        };
        row.gap + height
    }

    /// Lays out the rows in the viewport.
    ///
    /// The rows are laid out from one whose place is certain, forward and then
    /// backward, until they fill the viewport or the frame's share of new text
    /// is used up. The scroll position of the next frame then follows from the
    /// heights found, so that nothing on screen moves.
    fn place_rows(&mut self, ui: &mut Ui, flow: &Flow, width: f32, viewport: Rect) -> Vec<Placed> {
        if flow.rows.is_empty() {
            return Vec::new();
        }
        let height = viewport.height();
        let offset = f64::from(viewport.top() - TOP_PADDING);
        let jump = self.jump.take();
        let start = match jump {
            Some(Jump::Row(row)) => self
                .shown_row(flow, row)
                .map(|shown| (shown, -flow.rows[shown as usize].gap)),
            Some(Jump::At(row, at)) => self.shown_row(flow, row).map(|shown| (shown, at)),
            Some(Jump::End) => self
                .shown_row(flow, flow.rows.len() as u32 - 1)
                .map(|row| (row, height - BOTTOM_PADDING)),
            None => {
                let first = self.heights.row_at(offset);
                let at = |row: usize| (self.heights.top(row) - offset) as f32;
                let next = (!self.settled(flow, first) && at(first) < -0.5)
                    .then(|| self.next_row(flow, first as u32))
                    .flatten()
                    .filter(|next| at(*next as usize) < height);
                let row = next.unwrap_or(first as u32);
                Some((row, at(row as usize)))
            }
        };
        let Some((anchor, mut anchor_y)) = start else {
            return Vec::new();
        };
        let mut left = FRAME_TEXT;
        let mut forward = Vec::new();
        let mut full = true;
        let mut y = anchor_y;
        let mut row = Some(anchor);
        while let Some(index) = row.filter(|_| y < height) {
            let Some(placed) = self.place_row(ui, flow, width, index, &mut left) else {
                full = false;
                break;
            };
            if matches!(jump, Some(Jump::End)) {
                y -= placed.row.gap + placed.height;
                anchor_y = y;
            }
            y += placed.row.gap + placed.height;
            forward.push(placed);
            row = self.next_row(flow, index);
        }
        if full && row.is_none() {
            // The last row is on screen: it ends at the bottom.
            anchor_y += (height - BOTTOM_PADDING - y).max(0.0);
        }
        let mut backward = Vec::new();
        let mut first_y = anchor_y;
        let mut row = self.previous_row(flow, anchor);
        while let Some(index) = row.filter(|_| full && first_y > 0.0) {
            let Some(placed) = self.place_row(ui, flow, width, index, &mut left) else {
                full = false;
                break;
            };
            first_y -= placed.row.gap + placed.height;
            backward.push(placed);
            row = self.previous_row(flow, index);
        }
        if !full {
            ui.ctx().request_repaint();
        }
        if row.is_none() && first_y > TOP_PADDING {
            // The rows above were lower than estimated: the document starts
            // at its top.
            anchor_y -= first_y - TOP_PADDING;
            first_y = TOP_PADDING;
        }
        let target = self.heights.top(anchor as usize) + f64::from(TOP_PADDING - anchor_y);
        let limit = f64::from(self.scroll_limit());
        let target = target.clamp(0.0, limit.max(0.0)) as f32;
        if (target - viewport.top()).abs() > 0.5 {
            self.scroll_override = Some(target);
        }
        backward.reverse();
        backward.append(&mut forward);
        let mut y = first_y;
        for placed in &mut backward {
            placed.y = y + placed.row.gap;
            y += placed.row.gap + placed.height;
        }
        backward
    }

    /// Lays out main row `index`, unless the text of the frame is used up.
    fn place_row(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        width: f32,
        index: u32,
        left: &mut usize,
    ) -> Option<Placed> {
        let row = flow.rows[index as usize];
        let new = !self.laid_rows.contains(&index);
        let mut settled = self.settled(flow, index as usize);
        let mut stamp = self.images.as_ref().map_or(0, DocumentImages::epoch);
        let outdated = self.heights.known[index as usize] && !settled;
        let mut charged = false;
        if new || outdated {
            let cost = flow.cost(&row);
            if cost > *left && self.stats.blocks_measured_last_frame > 0 {
                if new {
                    return None;
                }
                // An image changed a row on screen: it keeps its height until
                // there is room for it.
                settled = true;
                stamp = self.heights.stamps[index as usize];
                ui.ctx().request_repaint();
            } else {
                charged = true;
                *left = left.saturating_sub(cost);
                self.stats.blocks_measured_last_frame += 1;
                self.stats.text_laid_out += cost;
            }
        }
        let known = settled.then(|| self.heights.extents[index as usize] - row.gap);
        self.laid_again = 0;
        let placed = self.lay(ui, flow, &row, index, width, known);
        if charged {
            *left = left.saturating_sub(self.laid_again);
            self.stats.text_laid_out += self.laid_again;
        }
        self.heights
            .set(index as usize, placed.row.gap + placed.height, stamp);
        Some(placed)
    }

    /// Brings the focused target on screen, up, down and sideways.
    fn reveal_target(&mut self, flow: &Flow, target: u32, tries: u8, outer: Rect) {
        let rect = self
            .next_hits
            .iter()
            .filter(|hit| hit.target == target)
            .map(|hit| hit.rect)
            .reduce(Rect::union);
        let info = &flow.targets[target as usize];
        let region = match flow.rows[info.row as usize].kind {
            Kind::Table { table, .. } => Some(Region::Table(table)),
            _ => None,
        };
        let again = match rect {
            Some(rect) => {
                let mut again = false;
                if rect.top() < outer.top() + 8.0 {
                    let by = outer.top() + 24.0 - rect.top();
                    self.scroll_override = Some((self.scroll_y - by).max(0.0));
                } else if rect.bottom() > outer.bottom() - 8.0 {
                    let by = rect.bottom() - outer.bottom() + 24.0;
                    self.scroll_override = Some(self.scroll_y + by);
                    again = true;
                }
                if let Some(region) = region {
                    let left = self.column.left() + flow.rows[info.row as usize].left;
                    let right = self.column.right();
                    let offset = self.region_offsets.get(&region).copied().unwrap_or(0.0);
                    if rect.left() < left {
                        let to = offset - (left - rect.left()) - TABLE_CELL_PAD_X;
                        self.region_scroll = Some((region, to.max(0.0)));
                    } else if rect.right() > right {
                        let to = offset + (rect.right() - right) + TABLE_CELL_PAD_X;
                        self.region_scroll = Some((region, to));
                    }
                }
                again
            }
            None => {
                if let (Some(Region::Table(table)), Some(offsets)) = (
                    region,
                    region.and_then(|region| match region {
                        Region::Table(table) => self.placed_columns(table),
                        Region::Code(_) => None,
                    }),
                ) {
                    let x = offsets.get(info.column as usize).copied().unwrap_or(0.0);
                    self.region_scroll = Some((Region::Table(table), x));
                }
                if !self.laid_rows.contains(&info.row) {
                    self.jump = Some(Jump::Row(info.row));
                }
                true
            }
        };
        if again && tries < 6 {
            self.reveal = Some((target, tries + 1));
        }
    }
}

/// Height of a line of text at `scale`.
fn line_height(scale: f32) -> f32 {
    BODY_SIZE * LINE_HEIGHT * scale.max(1.0)
}

/// Height of `lines` lines of a code block from line `first`.
fn code_height(code: &Code, first: u32, lines: u32) -> f32 {
    let total = code.lines.end - code.lines.start;
    let mut height = lines as f32 * CODE_LINE;
    if first == 0 {
        height += CODE_PAD;
    }
    if first + lines >= total {
        height += CODE_PAD;
    }
    height
}

// ── Laying out a row ────────────────────────────────────────────────────────

impl RenderedView {
    /// Lays out `row` in `width`. With its height `known`, a table lays out
    /// only the columns on screen.
    fn lay(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        row: &Row,
        main: u32,
        width: f32,
        known: Option<f32>,
    ) -> Placed {
        let inner = (width - row.left).max(20.0);
        let mut lane = 0.0;
        let (laid, height) = match row.kind {
            Kind::Text { start, end } => {
                let galley = self.text_galley(ui, flow, row, (start, end), inner);
                let mut height = if start == end { 0.0 } else { galley.size().y };
                if row.has(flag::LINE) {
                    height = height.max(line_height(1.0));
                }
                if row.has(flag::RULE) {
                    height += HEADING_RULE;
                }
                (Laid::Text(galley), height)
            }
            Kind::Images { start, end } => {
                let slots = &flow.slots[start as usize..end as usize];
                if let Some(images) = &mut self.images {
                    for slot in slots {
                        images.want(ui.ctx(), slot.image, slot_room(slot, inner));
                    }
                }
                let sizes: Vec<Vec2> = slots
                    .iter()
                    .map(|slot| self.slot_size(slot, inner))
                    .collect();
                let lines = image_lines(&sizes, inner);
                let height = lines.iter().map(|line| line.2 + IMAGE_GAP / 2.0).sum();
                (Laid::Images(lines), height)
            }
            Kind::Code { code, first, lines } => (
                Laid::Code,
                code_height(&flow.codes[code as usize], first, lines),
            ),
            Kind::Rule => (Laid::Rule, RULE_HEIGHT),
            Kind::Table { table, row: index } => {
                let offsets = self.column_offsets(ui, flow, table, inner);
                let last = flow.table_rows[index as usize].last;
                if last && offsets.last().is_some_and(|end| *end > inner + 0.5) {
                    lane = SCROLL_LANE;
                }
                let many = flow.tables[table as usize].columns > TABLE_COLUMNS_ALL;
                let visible = known.filter(|_| many).map(|_| {
                    let region = Region::Table(table);
                    let from = match self.region_scroll {
                        Some((scrolled, to)) if scrolled == region => to,
                        _ => self.region_offsets.get(&region).copied().unwrap_or(0.0),
                    };
                    (from - inner, from + 2.0 * inner)
                });
                let mut cells = self.lay_cells(ui, flow, &offsets, index, main, visible);
                let tallest = cells.iter().map(|cell| cell.height).fold(0.0, f32::max);
                let borders = row_borders(last);
                let height = known.unwrap_or_else(|| {
                    (tallest + 2.0 * TABLE_CELL_PAD_Y).max(line_height(1.0)) + borders + lane
                });
                for cell in &mut cells {
                    let room = height - lane - borders - cell.height;
                    cell.y = TABLE_BORDER + (room / 2.0).max(0.0);
                }
                (Laid::Table(cells, offsets), height)
            }
        };
        Placed {
            row: *row,
            main,
            y: 0.0,
            height,
            lane,
            laid,
        }
    }

    fn lay_cells(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        offsets: &[f32],
        row: u32,
        main: u32,
        visible: Option<(f32, f32)>,
    ) -> Vec<LaidCell> {
        let info = &flow.table_rows[row as usize];
        let cells = info.cells.clone();
        let align = info.header.then_some(ModelAlign::Center);
        let mut laid = Vec::new();
        for (index, id) in cells.enumerate() {
            let (x, end) = (offsets[index], offsets[index + 1]);
            if visible.is_some_and(|(from, to)| end < from || x > to) {
                continue;
            }
            let closed = index + 2 == offsets.len();
            let end = if closed { end - TABLE_BORDER } else { end };
            let x = x + TABLE_BORDER + TABLE_CELL_PAD_X;
            let width = (end - TABLE_CELL_PAD_X - x).max(20.0);
            let range = flow.cells[id as usize].rows.clone();
            let rows = self.lay_rows(ui, flow, range, main, width, align);
            laid.push(LaidCell {
                index: index as u32,
                x,
                y: 0.0,
                width,
                height: rows.last().map_or(0.0, |last| last.y + last.height),
                rows,
            });
        }
        laid
    }

    /// Lays out the rows of a cell one below the other. Text without an
    /// alignment or indent of its own has that of the cell, `align`.
    fn lay_rows(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        range: Range<u32>,
        main: u32,
        width: f32,
        align: Option<ModelAlign>,
    ) -> Vec<Placed> {
        let mut rows = Vec::with_capacity(range.len());
        let mut y = 0.0;
        for index in range {
            let mut row = flow.cell_rows[index as usize];
            if row.left == 0.0 {
                row.align = row.align.or(align);
            }
            if !self.shown(flow, row.details) {
                continue;
            }
            let mut placed = self.lay(ui, flow, &row, main, width, None);
            y += row.gap;
            placed.y = y;
            y += placed.height;
            rows.push(placed);
        }
        rows
    }

    /// Where each column of `table`, in a place `inner` wide, starts, and where
    /// the last one ends.
    fn column_offsets(&mut self, ui: &mut Ui, flow: &Flow, table: u32, inner: f32) -> Arc<[f32]> {
        if let Some(Columns {
            placed: Some((width, offsets)),
            ..
        }) = self.table_widths.get(&table)
        {
            if *width == inner {
                return Arc::clone(offsets);
            }
        }
        let needs = self.column_needs(ui, flow, table);
        let offsets = place_columns(&needs, inner);
        let placed = Some((inner, Arc::clone(&offsets)));
        self.table_widths.insert(table, Columns { needs, placed });
        offsets
    }

    /// Where the columns of `table` were placed.
    fn placed_columns(&self, table: u32) -> Option<Arc<[f32]>> {
        let (_, offsets) = self.table_widths.get(&table)?.placed.as_ref()?;
        Some(Arc::clone(offsets))
    }

    /// What each column of `table` needs, its left border included. The parts of
    /// a table need the same.
    fn column_needs(&mut self, ui: &mut Ui, flow: &Flow, table: u32) -> Arc<[Need]> {
        if let Some(columns) = self.table_widths.get(&table) {
            return Arc::clone(&columns.needs);
        }
        let info = &flow.tables[table as usize];
        if info.whole != table {
            let needs = self.column_needs(ui, flow, info.whole);
            let columns = Columns {
                needs: Arc::clone(&needs),
                placed: None,
            };
            self.table_widths.insert(table, columns);
            return needs;
        }
        let samples = if info.columns > 64 {
            1
        } else {
            flow::COLUMN_SAMPLES
        };
        let measured = if info.columns > TABLE_COLUMNS_ALL {
            TABLE_SAMPLE_MANY
        } else {
            TABLE_SAMPLE_MAX
        };
        let around = TABLE_BORDER + 2.0 * TABLE_CELL_PAD_X + 1.0;
        let mut advances = Vec::new();
        let mut needs = Vec::with_capacity(info.columns as usize);
        for cells in &info.samples {
            let mut need = Need {
                natural: TABLE_COLUMN_MIN,
                least: TABLE_COLUMN_LEAST,
            };
            for cell in cells.iter().take(samples).filter(|cell| **cell != NONE) {
                let rows = flow.cells[*cell as usize].rows.clone();
                for index in rows {
                    let own = self.cell_row_need(ui, flow, index, measured, &mut advances);
                    need.natural = need.natural.max((own.natural + around).ceil());
                    need.least = need.least.max((own.least + around).ceil());
                }
            }
            needs.push(need);
        }
        for (column, word) in self.table_words(ui, flow, info, &mut advances) {
            let need: &mut Need = &mut needs[column];
            let least = (word + around).ceil();
            need.natural = need.natural.max(least);
            need.least = need.least.max(least);
        }
        for need in &mut needs {
            need.least = need.least.min(need.natural).min(TABLE_COLUMN_MAX);
        }
        let needs: Arc<[Need]> = needs.into();
        let columns = Columns {
            needs: Arc::clone(&needs),
            placed: None,
        };
        self.table_widths.insert(table, columns);
        needs
    }

    /// The longest word of each cell of `table`, with its column, as far as they
    /// are looked at: those of all parts of the table, from its start.
    fn table_words(
        &mut self,
        ui: &Ui,
        flow: &Flow,
        table: &FlowTable,
        advances: &mut Vec<Advances>,
    ) -> Vec<(usize, f32)> {
        let rows = table.rows.start as usize..table.rows.end as usize;
        let mut words = Vec::new();
        let mut left = TABLE_WORDS;
        for row in &flow.rows[rows] {
            if left == 0 {
                break;
            }
            left = left.saturating_sub(TABLE_WORDS_CELL);
            // Between its parts are the rows that do not fit in one, and they
            // may hold tables of their own.
            let Kind::Table { table: part, row } = row.kind else {
                continue;
            };
            if flow.tables[part as usize].whole != table.whole {
                continue;
            }
            let cells = flow.table_rows[row as usize].cells.clone();
            for (column, cell) in cells.enumerate() {
                left = left.saturating_sub(TABLE_WORDS_CELL);
                for index in flow.cells[cell as usize].rows.clone() {
                    let row = flow.cell_rows[index as usize];
                    if let Kind::Text { start, end } = row.kind {
                        left = left.saturating_sub(flow.span_text(start, end).len());
                        let word = self.longest_word(ui, flow, &row, (start, end), advances);
                        words.push((column, row.left + word));
                    }
                }
            }
        }
        words
    }

    /// The width of the longest part of spans `range` of `row` that no line is
    /// to be broken in, chips included.
    fn longest_word(
        &mut self,
        ui: &Ui,
        flow: &Flow,
        row: &Row,
        range: (u32, u32),
        advances: &mut Vec<Advances>,
    ) -> f32 {
        self.stats.column_text += flow.span_text(range.0, range.1).len();
        let bold = row.has(flag::BOLD);
        let mut longest = 0.0_f32;
        let mut word = 0.0;
        for span in &flow.spans[range.0 as usize..range.1 as usize] {
            let key = (span.style, bold, row.scale.to_bits());
            let known = advances.iter().position(|known| known.key == key);
            let known = known.unwrap_or_else(|| {
                let font = self.face(ui, span.style, bold, row.scale).id;
                let ascii = [f32::NAN; 128];
                advances.push(Advances { key, font, ascii });
                advances.len() - 1
            });
            let Advances { font, ascii, .. } = &mut advances[known];
            let mut advance = |c: char| {
                let measure = || ui.fonts_mut(|fonts| fonts.glyph_width(font, c));
                match ascii.get_mut(c as usize) {
                    Some(advance) => {
                        if advance.is_nan() {
                            *advance = measure();
                        }
                        *advance
                    }
                    None => measure(),
                }
            };
            let chip = if is_chip(span.style) {
                2.0 * CHIP_PAD * row.scale
            } else {
                0.0
            };
            // What the chip of this span adds to the word.
            let mut around = chip;
            for c in flow.text[span.start as usize..span.end as usize].chars() {
                let space = c.is_whitespace() && c != '\u{a0}';
                if space || flow::wide(c) {
                    longest = longest.max(word);
                    (word, around) = (0.0, chip);
                }
                if space {
                    continue;
                }
                word += advance(c) + std::mem::take(&mut around);
                if c == '-' || flow::wide(c) {
                    longest = longest.max(word);
                    (word, around) = (0.0, chip);
                }
            }
        }
        longest.max(word)
    }

    /// What cell row `index` needs. Text estimated wider than `measured` is
    /// not laid out for that.
    fn cell_row_need(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        index: u32,
        measured: f32,
        advances: &mut Vec<Advances>,
    ) -> Need {
        let row = flow.cell_rows[index as usize];
        let estimate = row.width * row.scale;
        let whole = |width: f32| Need {
            natural: width,
            least: width,
        };
        let need = match row.kind {
            Kind::Text { start, end } => Need {
                natural: if estimate > measured {
                    estimate
                } else {
                    let row = Row { align: None, ..row };
                    let galley = self.text_galley(ui, flow, &row, (start, end), f32::INFINITY);
                    let chips = chip_ranges(flow, (start, end));
                    chip_lines(&galley, &chips, CHIP_PAD * row.scale)
                        .iter()
                        .map(|line| line.right)
                        .fold(galley.size().x, f32::max)
                },
                least: self.longest_word(ui, flow, &row, (start, end), advances),
            },
            Kind::Images { start, end } => Need {
                natural: flow.slots[start as usize..end as usize]
                    .iter()
                    .map(|slot| {
                        let room = match slot.width {
                            Some(Dimension::Percent(_)) => TABLE_COLUMN_MAX,
                            _ => COLUMN_MAX_WIDTH,
                        };
                        self.slot_size(slot, room).x + IMAGE_GAP
                    })
                    .sum(),
                least: 0.0,
            },
            Kind::Code { code, .. } => whole(self.code_width(ui, flow, code)),
            Kind::Rule => whole(0.0),
            Kind::Table { table, .. } => {
                let needs = self.column_needs(ui, flow, table);
                whole(needs.iter().map(|need| need.natural).sum::<f32>() + TABLE_BORDER)
            }
        };
        Need {
            natural: row.left + need.natural,
            least: row.left + need.least,
        }
    }

    /// The font of text in `style`, with its metrics.
    fn face(&mut self, ui: &Ui, style: Style, bold: bool, scale: f32) -> Face {
        let mut key = style.bits()
            & (Style::ITALIC.bits()
                | Style::CODE.bits()
                | Style::KBD.bits()
                | Style::SUB.bits()
                | Style::SUP.bits());
        let bold = bold || style.has(Style::BOLD);
        if bold {
            key |= Style::BOLD.bits();
        }
        if let Some(face) = self.faces.get(&(key, scale.to_bits())) {
            return face.clone();
        }
        let mut size = BODY_SIZE * scale;
        let mono = style.has(Style::CODE) || style.has(Style::KBD);
        if style.has(Style::KBD) {
            size *= KEY_CAP_SCALE;
        } else if style.has(Style::CODE) {
            size *= INLINE_CODE_SCALE;
        }
        if style.has(Style::SUB) || style.has(Style::SUP) {
            size *= 0.75;
        }
        let size = size.max(MIN_TEXT_SIZE);
        let italic = style.has(Style::ITALIC);
        let id = if mono {
            FontId::monospace(size)
        } else {
            document_font(size, bold, italic)
        };
        let probe = ui
            .painter()
            .layout_no_wrap("x".to_owned(), id.clone(), theme::TEXT_PRIMARY);
        let (ascent, height) = probe
            .rows
            .first()
            .and_then(|row| row.glyphs.first())
            .map_or((size, size * 1.2), |glyph| {
                (glyph.font_ascent, glyph.font_height)
            });
        let face = Face {
            id,
            ascent,
            height,
            slant: italic && !mono && document_font_needs_synthetic_slant(bold, italic),
        };
        self.faces.insert((key, scale.to_bits()), face.clone());
        face
    }

    /// Lays out spans `range` of `row`. A chip at either end of a line is in
    /// `width` with the space inside it.
    fn text_galley(
        &mut self,
        ui: &Ui,
        flow: &Flow,
        row: &Row,
        range: (u32, u32),
        width: f32,
    ) -> Arc<egui::Galley> {
        let chips = chip_ranges(flow, range);
        if chips.is_empty() {
            return self.line_galley(ui, flow, row, range, width);
        }
        // The layout knows that space only within a line. Text with a line that
        // is too long with it is laid out again, in a width any line fits in.
        // Text of many lines has one such line anyway.
        let pad = CHIP_PAD * row.scale;
        let narrower = (width - 2.0 * pad - 0.5).max(1.0);
        if row.width * row.scale > CHIP_LINES * width {
            let galley = self.line_galley(ui, flow, row, range, narrower);
            let lines = chip_lines(&galley, &chips, pad);
            return shift_chip_lines(galley, &lines, to_align(row.align));
        }
        let mut galley = self.line_galley(ui, flow, row, range, width);
        let mut lines = chip_lines(&galley, &chips, pad);
        let reach = |line: &ChipLine| line.right - line.left.min(0.0);
        if lines.iter().any(|line| reach(line) > width + 0.5) {
            galley = self.line_galley(ui, flow, row, range, narrower);
            lines = chip_lines(&galley, &chips, pad);
            self.laid_again += flow.cost(row);
        }
        shift_chip_lines(galley, &lines, to_align(row.align))
    }

    /// Lays out spans `range` of `row`, and nothing but their fonts counts.
    fn line_galley(
        &mut self,
        ui: &Ui,
        flow: &Flow,
        row: &Row,
        range: (u32, u32),
        width: f32,
    ) -> Arc<egui::Galley> {
        let job = self.text_job(ui, flow, row, range, width, false);
        let galley = ui.painter().layout_job(job);
        // A line of nothing but inline code is lower than the others, as a
        // font that shares their baseline takes less than a line: the code is
        // then centered in its lines instead.
        let line = line_height(row.scale);
        if galley
            .rows
            .iter()
            .any(|row| row.row.size.y + 0.5 < line && !row.row.glyphs.is_empty())
        {
            self.laid_again += flow.cost(row);
            let job = self.text_job(ui, flow, row, range, width, true);
            return ui.painter().layout_job(job);
        }
        galley
    }

    fn text_job(
        &mut self,
        ui: &Ui,
        flow: &Flow,
        row: &Row,
        range: (u32, u32),
        width: f32,
        centered: bool,
    ) -> LayoutJob {
        let spans = &flow.spans[range.0 as usize..range.1 as usize];
        let base = spans.first().map_or(0, |span| span.start as usize);
        let bold = row.has(flag::BOLD);
        let line = line_height(row.scale);
        let body = self.face(ui, Style::default(), bold, row.scale);
        // Every font of a line shares one baseline, that of its body text.
        let baseline = body.ascent + 0.5 * (line - body.height);
        let mut job = LayoutJob {
            text: flow.span_text(range.0, range.1).to_owned(),
            wrap: TextWrapping {
                max_width: width,
                ..Default::default()
            },
            halign: to_align(row.align),
            ..Default::default()
        };
        job.sections.reserve(spans.len());
        let mut formats: Vec<(Style, TextFormat)> = Vec::new();
        let mut pad = 0.0;
        for span in spans {
            let chip = is_chip(span.style);
            let before = pad;
            pad = if chip { CHIP_PAD * row.scale } else { 0.0 };
            let known = formats.iter().position(|(style, _)| *style == span.style);
            let format = match known {
                Some(index) => formats[index].1.clone(),
                None => {
                    let face = self.face(ui, span.style, bold, row.scale);
                    let (line_height, valign) = if span.style.has(Style::SUP) {
                        line_box(&face, line, baseline - 0.5 * face.id.size)
                    } else if span.style.has(Style::SUB) {
                        line_box(&face, line, baseline + 0.25 * face.id.size)
                    } else if chip && centered {
                        (line, Align::Center)
                    } else {
                        line_box(&face, line, baseline)
                    };
                    let color = if span.style.has(Style::LINK) {
                        theme::ACCENT
                    } else {
                        text_color(row)
                    };
                    let format = TextFormat {
                        font_id: face.id,
                        color,
                        italics: face.slant,
                        strikethrough: if span.style.has(Style::STRIKE) {
                            Stroke::new(1.0, color)
                        } else {
                            Stroke::NONE
                        },
                        line_height: Some(line_height),
                        valign,
                        ..Default::default()
                    };
                    formats.push((span.style, format.clone()));
                    format
                }
            };
            // The layout takes space before the first text of a paragraph for
            // room of its first line alone, and even gives that line up.
            let at = span.start as usize - base;
            let first = job.text[..at].chars().next_back().is_none_or(|c| c == '\n');
            job.sections.push(egui::text::LayoutSection {
                leading_space: if first { 0.0 } else { before + pad },
                byte_range: egui::text::ByteIndex(at)
                    ..egui::text::ByteIndex(span.end as usize - base),
                format,
            });
        }
        job
    }
}

/// The line height and alignment that put the baseline of `face` at `baseline`
/// in a line `line` tall. A font's own line is centered around it, so a
/// smaller one held against the top or the bottom of the line moves it.
fn line_box(face: &Face, line: f32, baseline: f32) -> (f32, Align) {
    let centered = face.ascent + 0.5 * (line - face.height);
    if (baseline - centered).abs() < 0.05 {
        (line, Align::Center)
    } else if baseline < centered {
        let own = 2.0 * (baseline - face.ascent) + face.height;
        (own.clamp(1.0, line), Align::Min)
    } else {
        let own = 2.0 * (face.ascent + line - baseline) - face.height;
        (own.clamp(1.0, line), Align::Max)
    }
}

/// Whether text in `style` is on a chip.
fn is_chip(style: Style) -> bool {
    style.has(Style::CODE) || style.has(Style::KBD)
}

/// The characters on chips among those of spans `range`.
fn chip_ranges(flow: &Flow, range: (u32, u32)) -> Vec<(usize, usize, ())> {
    let spans = &flow.spans[range.0 as usize..range.1 as usize];
    if !spans.iter().any(|span| is_chip(span.style)) {
        return Vec::new();
    }
    let mut chars = 0;
    let mut chips = Vec::new();
    for span in spans {
        let from = chars;
        chars += flow.text[span.start as usize..span.end as usize]
            .chars()
            .count();
        if is_chip(span.style) {
            chips.push((from, chars, ()));
        }
    }
    chips
}

/// A line of a galley with a chip at an end of it.
struct ChipLine {
    row: usize,
    /// Where it starts and ends, the space inside the chip included.
    left: f32,
    right: f32,
}

/// Where the visible text of a line starts and ends. A space at its end is
/// beyond it.
fn line_ends(line: &egui::epaint::text::PlacedRow) -> Option<(f32, f32)> {
    let glyphs = &line.row.glyphs;
    let first = glyphs.first()?;
    let last = glyphs
        .iter()
        .rfind(|glyph| !glyph.chr.is_whitespace())
        .or(glyphs.last())?;
    Some((line.pos.x + first.pos.x, line.pos.x + last.max_x()))
}

/// The line of `galley` with text whose top is `top`.
fn line_at(galley: &egui::Galley, top: f32) -> Option<usize> {
    let from = galley.rows.partition_point(|row| row.pos.y < top - 0.01);
    (from..galley.rows.len()).find(|row| !galley.rows[*row].row.glyphs.is_empty())
}

/// The lines of `galley` that start or end with one of `chips`, which have
/// `pad` inside them.
fn chip_lines(galley: &egui::Galley, chips: &[(usize, usize, ())], pad: f32) -> Vec<ChipLine> {
    let mut lines: Vec<ChipLine> = Vec::new();
    for_ranges(galley, chips, &mut |(), part| {
        let Some(row) = line_at(galley, part.rect.top()) else {
            return;
        };
        let Some((left, right)) = line_ends(&galley.rows[row]) else {
            return;
        };
        let starts = part.room < left - galley.rows[row].pos.x + 0.5;
        let ends = part.rect.right() > right - 0.5 && part.rect.left() < right;
        if !starts && !ends {
            return;
        }
        let index = match lines.iter().rposition(|line| line.row == row) {
            Some(index) => index,
            None => {
                lines.push(ChipLine { row, left, right });
                lines.len() - 1
            }
        };
        let line = &mut lines[index];
        if starts {
            line.left = left - pad;
        }
        if ends {
            line.right = right + pad;
        }
    });
    lines
}

/// Moves `lines` of `galley` to where they are aligned with the space inside
/// their chips.
fn shift_chip_lines(
    galley: Arc<egui::Galley>,
    lines: &[ChipLine],
    align: Align,
) -> Arc<egui::Galley> {
    let pixels = galley.pixels_per_point;
    let shift = |line: &ChipLine| match align {
        Align::Min => (-line.left * pixels).ceil().max(0.0) / pixels,
        Align::Center => (-0.5 * (line.left + line.right) * pixels).round() / pixels,
        Align::Max => (-line.right * pixels).floor() / pixels,
    };
    if lines.iter().all(|line| shift(line) == 0.0) {
        return galley;
    }
    let mut galley = Arc::unwrap_or_clone(galley);
    for line in lines {
        galley.rows[line.row].pos.x += shift(line);
    }
    galley.rect = Rect::ZERO;
    galley.mesh_bounds = Rect::NOTHING;
    for row in &galley.rows {
        galley.rect |= row.rect();
        galley.mesh_bounds |= row.row.visuals.mesh_bounds.translate(row.pos.to_vec2());
    }
    Arc::new(galley)
}

/// The height of the borders of a table row, the `last` one or another.
fn row_borders(last: bool) -> f32 {
    if last {
        2.0 * TABLE_BORDER
    } else {
        TABLE_BORDER
    }
}

/// Where columns that need `needs` start in a place `inner` wide, and where the
/// last one ends, its right border included.
///
/// Columns are as wide as their content while that fits. Else they share the
/// place, as they do on a web page: each has what it needs at least, and the
/// rest goes to those that would need more. Where even that least does not fit,
/// the table is wider than its place.
fn place_columns(needs: &[Need], inner: f32) -> Arc<[f32]> {
    let sum = |width: &dyn Fn(&Need) -> f32| needs.iter().map(width).sum::<f32>();
    let room = inner - TABLE_BORDER;
    let mut offsets = Vec::with_capacity(needs.len() + 1);
    let mut x = 0.0;
    offsets.push(x);
    if sum(&|need| need.natural) <= room {
        for need in needs {
            x += need.natural;
            offsets.push(x);
        }
    } else if sum(&|need| need.least) <= room {
        let more = sum(&|need| need.natural - need.least);
        let share = (room - sum(&|need| need.least)) / more;
        for need in needs {
            x += need.least + (need.natural - need.least) * share;
            offsets.push(x.round());
        }
        if let Some(end) = offsets.last_mut() {
            *end = room;
        }
    } else {
        for need in needs {
            x += need.least;
            offsets.push(x);
        }
    }
    if let Some(end) = offsets.last_mut() {
        *end += TABLE_BORDER;
    }
    offsets.into()
}

fn to_align(align: Option<ModelAlign>) -> Align {
    match align {
        Some(ModelAlign::Center) => Align::Center,
        Some(ModelAlign::Right) => Align::Max,
        _ => Align::Min,
    }
}

fn text_color(row: &Row) -> Color32 {
    if row.has(flag::MUTED) {
        theme::TEXT_TERTIARY
    } else {
        theme::TEXT_PRIMARY
    }
}

/// Packs images of `sizes` into lines of at most `width`: from, to and height
/// of each.
fn image_lines(sizes: &[Vec2], width: f32) -> Vec<(u32, u32, f32)> {
    let mut lines = Vec::new();
    let (mut start, mut x, mut tallest) = (0, 0.0_f32, 0.0_f32);
    for (index, size) in sizes.iter().enumerate() {
        if index > start && x + size.x > width {
            lines.push((start as u32, index as u32, tallest));
            start = index;
            x = 0.0;
            tallest = 0.0;
        }
        x += size.x + IMAGE_GAP;
        tallest = tallest.max(size.y);
    }
    lines.push((start as u32, sizes.len() as u32, tallest));
    lines
}

// ── Painting ────────────────────────────────────────────────────────────────

/// A span of a text row that is drawn with something of its own.
struct Mark {
    style: Style,
    target: u32,
}

/// A line of a code block and where it is painted.
struct CodeLine<'a> {
    text: &'a str,
    /// Its block and its line there.
    key: (u32, u32),
    origin: Pos2,
    row: u32,
    part: u64,
}

/// Where a piece of a code line ends.
#[derive(Debug, Clone, Copy, Default)]
struct PieceEnd {
    bytes: usize,
    chars: usize,
    /// From the start of the line.
    x: f32,
}

impl RenderedView {
    /// Paints `list`, rows one below the other, in `area`.
    /// Neighboring rows of one table or code block scroll sideways together.
    fn paint_list(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        list: &[Placed],
        area: Area,
        part: &mut u64,
    ) {
        paint_quote_bars(ui, flow, list, area);
        let mut index = 0;
        while index < list.len() {
            let first = &list[index];
            let region = region_of(&first.row);
            let mut end = index + 1;
            while region.is_some() && end < list.len() && region_of(&list[end].row) == region {
                end += 1;
            }
            let group = &list[index..end];
            for placed in group {
                self.paint_frame(ui, flow, placed, area);
            }
            let inner = Area {
                left: area.left + first.row.left,
                top: area.top,
                width: (area.width - first.row.left).max(20.0),
            };
            let content = match (&first.laid, first.row.kind) {
                (Laid::Table(_, offsets), _) => offsets.last().copied().unwrap_or(0.0),
                (_, Kind::Code { code, .. }) => {
                    paint_code_background(ui, flow, group, inner);
                    self.code_width(ui, flow, code)
                }
                _ => 0.0,
            };
            match region.filter(|_| content > inner.width + 0.5) {
                Some(region) => {
                    self.paint_region(ui, flow, group, region, (inner, content), part);
                }
                None => {
                    for placed in group {
                        self.paint_row(ui, flow, placed, inner.at(placed), part);
                    }
                }
            }
            if let Kind::Code { code, .. } = first.row.kind {
                self.paint_code_copy_button(ui, flow, group, inner, code);
            }
            index = end;
        }
    }

    /// Paints the rows of a region that is wider than its place: they scroll
    /// sideways under one bar.
    fn paint_region(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        group: &[Placed],
        region: Region,
        (area, content): (Area, f32),
        part: &mut u64,
    ) {
        self.stats.hscroll_regions += 1;
        let clip = ui.clip_rect();
        let top = area.top + group.first().map_or(0.0, |placed| placed.y);
        let bottom = area.top + group.last().map_or(0.0, |placed| placed.y + placed.height);
        let top = top.max(clip.top());
        let viewport = Rect::from_min_max(
            Pos2::new(area.left, top),
            Pos2::new(area.left + area.width, bottom.min(clip.bottom()).max(top)),
        );
        let salt = self.id.with(region);
        let mut child = ui.new_child(UiBuilder::new().max_rect(viewport).id_salt(salt));
        child.set_clip_rect(viewport.intersect(clip));
        // The bar has room of its own below the last row. While that is out of
        // sight there is none, as it would cover text and links.
        let ends = group.last().is_some_and(|placed| match placed.row.kind {
            Kind::Table { row, .. } => flow.table_rows[row as usize].last,
            Kind::Code { code, first, lines } => {
                let code = &flow.codes[code as usize];
                first + lines >= code.lines.end - code.lines.start
            }
            _ => false,
        });
        let bar = if ends && bottom <= clip.bottom() + 0.5 {
            ScrollBarVisibility::VisibleWhenNeeded
        } else {
            ScrollBarVisibility::AlwaysHidden
        };
        let mut scroll = ScrollArea::horizontal()
            .scroll_bar_visibility(bar)
            .id_salt(salt.with("area"))
            .auto_shrink([false, false]);
        if let Some((scrolled, to)) = self.region_scroll {
            if scrolled == region {
                scroll = scroll.horizontal_scroll_offset(to);
                self.region_scroll = None;
            }
        }
        let output = scroll.show(&mut child, |ui| {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(content, viewport.height()), Sense::hover());
            let area = Area {
                left: rect.left(),
                top: area.top,
                width: content,
            };
            for placed in group {
                self.paint_row(ui, flow, placed, area.at(placed), part);
            }
        });
        self.region_offsets
            .insert(region, output.state.clamped_offset().x);
    }

    /// What is drawn beside a row: its markers and the rule above footnotes.
    fn paint_frame(&mut self, ui: &mut Ui, flow: &Flow, placed: &Placed, area: Area) {
        let row = &placed.row;
        let (left, width) = (area.left, area.width);
        let top = area.top + placed.y;
        if row.has(flag::FOOTNOTES) {
            ui.painter().rect_filled(
                Rect::from_min_size(Pos2::new(left, top - 14.0), egui::vec2(width, 1.0)),
                0.0,
                theme::BORDER,
            );
        }
        let line = match row.kind {
            Kind::Text { .. } => line_height(row.scale),
            _ => line_height(1.0),
        };
        let markers = row.markers as usize..row.markers as usize + usize::from(row.marker_count);
        for marker in &flow.markers[markers] {
            let rect = Rect::from_min_size(
                Pos2::new(left + marker.left, top),
                egui::vec2(marker.width, line),
            );
            self.paint_marker(ui, marker.kind, rect);
        }
        if row.summary != NONE && row.marker_count > 0 {
            self.hit_summary(ui, flow, placed, area);
        }
    }

    /// The clickable row of a summary; links in it come after and win.
    fn hit_summary(&mut self, ui: &Ui, flow: &Flow, placed: &Placed, area: Area) {
        let top = area.top + placed.y;
        let rect = Rect::from_min_max(
            Pos2::new(area.left + placed.row.left - DISCLOSURE_INDENT, top),
            Pos2::new(area.left + area.width, top + placed.height),
        );
        let target = flow.details[placed.row.summary as usize].target;
        self.hit(ui, flow, rect, target);
    }

    /// Paints the icon-only copy control pinned to the visible top-right of
    /// a non-empty code block.
    fn paint_code_copy_button(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        group: &[Placed],
        inner: Area,
        code: u32,
    ) {
        let info = &flow.codes[code as usize];
        if info.copy_target == NONE {
            return;
        }
        let (Some(head), Some(tail)) = (group.first(), group.last()) else {
            return;
        };
        let clip = ui.clip_rect();
        let block_top = inner.top + head.y;
        let block_bottom = inner.top + tail.y + tail.height - tail.lane;
        let size = CODE_COPY_SIZE.min((inner.width - 4.0).max(16.0));
        let min_y = block_top + CODE_COPY_INSET;
        let max_y = (block_bottom - CODE_COPY_INSET - size).max(min_y);
        let y = (clip.top() + CODE_COPY_INSET).clamp(min_y, max_y);
        let x = inner.left + inner.width - CODE_COPY_INSET - size;
        let rect = Rect::from_min_size(Pos2::new(x, y), egui::vec2(size, size));
        if !rect.intersects(clip) {
            return;
        }
        let hovered = ui
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|pos| rect.contains(pos) && clip.contains(pos));
        let copied = match self.copied_code {
            Some((copied_index, copied_hash, at))
                if copied_index == code && copied_hash == info.hash =>
            {
                let elapsed = at.elapsed();
                if elapsed < CODE_COPY_FEEDBACK {
                    ui.ctx().request_repaint_after(
                        CODE_COPY_FEEDBACK
                            .saturating_sub(elapsed)
                            .max(Duration::from_millis(16)),
                    );
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        let fill = if hovered {
            theme::BG_HOVER
        } else {
            theme::BG_ELEVATED
        };
        let stroke_color = if hovered {
            theme::BORDER_CONTROL
        } else {
            theme::BORDER
        };
        let icon_color = if copied {
            theme::ACCENT
        } else if hovered {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(4),
            fill,
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
        let glyph = if copied {
            theme::IconGlyph::Check
        } else {
            theme::IconGlyph::Copy
        };
        theme::paint_icon(painter, rect, glyph, icon_color);
        let label = if copied { "Copied" } else { "Copy code" };
        let a11y = ui.interact(rect, self.code_copy_widget_id(code), Sense::hover());
        a11y.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if a11y.hovered() {
            self.copy_hovered = true;
        }
        self.hit(ui, flow, rect, info.copy_target);
        if copied {
            if let Some(hit) = self.next_hits.last_mut() {
                hit.tooltip = "Copied".into();
            }
        }
    }

    /// Registers a clickable area and draws its focus ring.
    fn hit(&mut self, ui: &Ui, flow: &Flow, rect: Rect, target: u32) {
        let info = &flow.targets[target as usize];
        if self.keyboard_nav && self.focus == Some(target) {
            theme::paint_focus_ring(ui, rect, CornerRadius::same(3), theme::BG_CARD);
        }
        self.next_hits.push(Hit {
            rect,
            kind: info.kind,
            raw: Arc::clone(&info.raw),
            tooltip: Arc::clone(&info.tooltip),
            visible: rect.intersect(ui.clip_rect()),
            target,
        });
    }

    fn paint_marker(&self, ui: &Ui, kind: MarkerKind, rect: Rect) {
        let painter = ui.painter();
        let center = Pos2::new(rect.right() - 12.0, rect.center().y);
        let color = theme::TEXT_SECONDARY;
        match kind {
            MarkerKind::Task { checked } => {
                let rect = Rect::from_center_size(center, egui::vec2(12.0, 12.0));
                if checked {
                    painter.rect_filled(rect, CornerRadius::same(3), theme::ACCENT);
                    let stroke = Stroke::new(1.6, theme::ACCENT_TEXT);
                    let corner = Pos2::new(rect.left() + 5.0, rect.bottom() - 3.0);
                    let start = Pos2::new(rect.left() + 2.5, rect.center().y);
                    let end = Pos2::new(rect.right() - 2.5, rect.top() + 3.0);
                    painter.line_segment([start, corner], stroke);
                    painter.line_segment([corner, end], stroke);
                } else {
                    painter.rect_stroke(
                        rect,
                        CornerRadius::same(3),
                        Stroke::new(1.0, theme::BORDER_CONTROL),
                        StrokeKind::Inside,
                    );
                }
            }
            MarkerKind::Number(number) => {
                let galley = painter.layout_no_wrap(
                    format!("{number}."),
                    document_font(BODY_SIZE, false, false),
                    color,
                );
                let pos = Pos2::new(
                    rect.right() - 8.0 - galley.size().x,
                    rect.center().y - galley.size().y / 2.0,
                );
                painter.galley(pos, galley, color);
            }
            MarkerKind::Bullet { depth: 0 } => {
                painter.circle_filled(center, 2.6, color);
            }
            MarkerKind::Bullet { depth: 1 } => {
                painter.circle_stroke(center, 2.6, Stroke::new(1.2, color));
            }
            MarkerKind::Bullet { .. } => {
                let square = Rect::from_center_size(center, egui::vec2(5.0, 5.0));
                painter.rect_filled(square, 0.0, color);
            }
            MarkerKind::Disclosure(details) => {
                let center = Pos2::new(rect.left() + 7.0, rect.center().y);
                let points = if self.open[details as usize] {
                    [(-4.5, -2.5), (4.5, -2.5), (0.0, 3.5)]
                } else {
                    [(-2.5, -4.5), (3.5, 0.0), (-2.5, 4.5)]
                };
                painter.add(Shape::convex_polygon(
                    points
                        .iter()
                        .map(|(x, y)| center + egui::vec2(*x, *y))
                        .collect(),
                    color,
                    Stroke::NONE,
                ));
            }
        }
    }

    fn paint_row(&mut self, ui: &mut Ui, flow: &Flow, placed: &Placed, area: Area, part: &mut u64) {
        // Parts count within a main row.
        let mut own = 0;
        let part = if *part == 0 { &mut own } else { part };
        match &placed.laid {
            Laid::Text(galley) => {
                self.paint_text(ui, flow, placed, galley, area, *part);
                *part += 1;
            }
            Laid::Images(lines) => self.paint_images(ui, flow, placed, lines, area),
            Laid::Code => self.paint_code(ui, flow, placed, area, part),
            Laid::Rule => {
                ui.painter().rect_filled(
                    Rect::from_min_size(
                        Pos2::new(area.left, area.top + 4.0),
                        egui::vec2(area.width, 2.0),
                    ),
                    0.0,
                    theme::BORDER,
                );
            }
            Laid::Table(cells, offsets) => {
                self.paint_cells(ui, flow, placed, (cells, offsets), area, part);
            }
        }
    }

    fn paint_cells(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        placed: &Placed,
        (cells, offsets): (&[LaidCell], &[f32]),
        area: Area,
        part: &mut u64,
    ) {
        let Kind::Table { row, .. } = placed.row.kind else {
            return;
        };
        let info = &flow.table_rows[row as usize];
        let width = offsets.last().copied().unwrap_or(0.0);
        let rect = Rect::from_min_size(
            Pos2::new(area.left, area.top),
            egui::vec2(width, placed.height - placed.lane),
        );
        if info.striped && !info.header {
            ui.painter().rect_filled(rect, 0.0, theme::BG_ELEVATED);
        }
        paint_cell_borders(ui, rect, offsets, info);
        let outer = *part;
        for cell in cells {
            *part = cell_part(*part, outer, cell.index);
            let area = Area {
                left: area.left + cell.x,
                top: area.top + cell.y,
                width: cell.width,
            };
            let first = *part;
            let around = Rect::from_min_max(
                Pos2::new(area.left, rect.top()),
                Pos2::new(area.left + area.width, rect.bottom()),
            );
            let reach = egui::vec2(TABLE_CELL_PAD_X, 0.0);
            let on_screen = around.expand2(reach).intersect(ui.clip_rect());
            let index = self.cells.len();
            let texts = self.texts.len();
            self.cells.push(PaintedCell {
                rect: on_screen,
                texts: texts..texts,
                cells_end: index,
            });
            self.cell_depth += 1;
            self.paint_list(ui, flow, &cell.rows, area, part);
            if *part == first {
                self.remember_empty(ui, placed.main, first, around);
            }
            self.cell_depth -= 1;
            if !on_screen.is_positive() {
                self.texts.truncate(texts);
                self.cells.truncate(index);
                continue;
            }
            let (texts_end, cells_end) = (self.texts.len(), self.cells.len());
            let painted = &mut self.cells[index];
            painted.texts.end = texts_end;
            painted.cells_end = cells_end;
        }
    }

    fn paint_text(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        placed: &Placed,
        galley: &Arc<egui::Galley>,
        area: Area,
        part: u64,
    ) {
        let row = &placed.row;
        let Kind::Text { start, end } = row.kind else {
            return;
        };
        let rule_top = area.top + placed.height - 1.0;
        if row.has(flag::RULE) {
            ui.painter().rect_filled(
                Rect::from_min_size(Pos2::new(area.left, rule_top), egui::vec2(area.width, 1.0)),
                0.0,
                theme::BORDER,
            );
        }
        let anchor = match to_align(row.align) {
            Align::Min => area.left,
            Align::Center => area.left + area.width / 2.0,
            Align::Max => area.left + area.width,
        };
        let origin = Pos2::new(anchor, area.top);
        self.paint_selection(ui, galley, origin, placed.main, part, 0);
        let spans = &flow.spans[start as usize..end as usize];
        let mut marks = Vec::new();
        let mut chars = 0;
        for span in spans {
            let text = &flow.text[span.start as usize..span.end as usize];
            let from = chars;
            chars += text.chars().count();
            let chip = is_chip(span.style);
            let underline = span.style.has(Style::LINK) || span.style.has(Style::UNDERLINE);
            if chip || underline {
                let mark = Mark {
                    style: span.style,
                    target: span.target,
                };
                marks.push((from, chars, mark));
            }
        }
        let color = text_color(row);
        let mut lines = Vec::new();
        let mut pending: Option<(u32, Rect)> = None;
        let mut hits = Vec::new();
        let clip = ui.clip_rect();
        // Spans of one link that touch are one area, with the space a chip has.
        let reach = egui::vec2(2.0 * CHIP_PAD * row.scale + 1.0, -1.0);
        for_ranges(galley, &marks, &mut |mark, part| {
            let rect = part.rect.translate(origin.to_vec2());
            let baseline = part.baseline + origin.y;
            let link = mark.style.has(Style::LINK);
            if link && mark.target != NONE {
                match &mut pending {
                    Some((target, area))
                        if *target == mark.target && area.expand2(reach).intersects(rect) =>
                    {
                        *area = area.union(rect);
                    }
                    _ => hits.extend(pending.replace((mark.target, rect))),
                }
            }
            if rect.bottom() < clip.top() || rect.top() > clip.bottom() {
                return;
            }
            let painter = ui.painter();
            // A space where a line was broken is not on the chip.
            let end = line_at(galley, part.rect.top())
                .and_then(|line| line_ends(&galley.rows[line]))
                .map_or(rect.right(), |(_, end)| end + origin.x);
            let text = rect.with_max_x(rect.right().min(end));
            let chip = text
                .is_positive()
                .then(|| chip_rect(text, baseline, &part, row.scale, area));
            if mark.style.has(Style::KBD) {
                if let Some(cap) = chip {
                    paint_key_cap(painter, cap);
                }
            } else if mark.style.has(Style::CODE) {
                if let Some(chip) = chip {
                    painter.rect_filled(chip, CornerRadius::same(4), theme::BG_SELECTED);
                }
            }
            if link || mark.style.has(Style::UNDERLINE) {
                let y = baseline + (part.height * 0.12).max(1.5);
                let color = if link { theme::ACCENT } else { color };
                lines.push((
                    [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                    color,
                ));
            }
        });
        hits.extend(pending);
        for (target, rect) in hits {
            self.hit(ui, flow, rect, target);
        }
        ui.painter().galley(origin, Arc::clone(galley), color);
        for (points, color) in lines {
            ui.painter().line_segment(points, Stroke::new(1.0, color));
        }
        let mut rect = galley.rect.translate(origin.to_vec2());
        if start == end {
            // Nothing to select, but a place a selection can begin or end at.
            rect = Rect::from_min_size(
                Pos2::new(area.left, area.top),
                egui::vec2(EMPTY_WIDTH, placed.height),
            );
        }
        self.remember_text(
            ui,
            PaintedText {
                row: placed.main,
                part,
                start: 0,
                origin,
                rect,
                galley: Arc::clone(galley),
            },
        );
    }

    /// Text that is off screen counts in a cell only, whose blank may be on it.
    fn remember_text(&mut self, ui: &Ui, mut text: PaintedText) {
        text.rect = text.rect.intersect(ui.clip_rect());
        if text.rect.is_positive() || self.cell_depth > 0 {
            self.texts.push(text);
        }
    }

    /// Remembers a place without text in `rect`.
    fn remember_empty(&mut self, ui: &Ui, row: u32, part: u64, rect: Rect) {
        let galley = ui.painter().layout_job(LayoutJob::default());
        self.remember_text(
            ui,
            PaintedText {
                row,
                part,
                start: 0,
                origin: rect.min,
                rect,
                galley,
            },
        );
    }

    fn paint_selection(
        &self,
        ui: &Ui,
        galley: &egui::Galley,
        origin: Pos2,
        row: u32,
        part: u64,
        start: usize,
    ) {
        let Some(selection) = self.selection else {
            return;
        };
        let len = char_count(galley);
        let Some((begin, end)) = selection.within(row, part, start, len) else {
            return;
        };
        if begin == end {
            return;
        }
        let [r, g, b] = theme::TERMINAL_SELECTION_BACKGROUND;
        let color = Color32::from_rgb(r, g, b);
        for_ranges(galley, &[(begin, end, ())], &mut |(), part| {
            ui.painter()
                .rect_filled(part.rect.translate(origin.to_vec2()), 0.0, color);
        });
    }

    fn paint_images(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        placed: &Placed,
        lines: &[(u32, u32, f32)],
        area: Area,
    ) {
        let Kind::Images { start, .. } = placed.row.kind else {
            return;
        };
        let slots = &flow.slots[start as usize..];
        let (x, width) = (area.left, area.width);
        let mut y = area.top;
        for (from, to, height) in lines {
            let line = &slots[*from as usize..*to as usize];
            let total = line
                .iter()
                .map(|slot| self.slot_size(slot, width).x + IMAGE_GAP)
                .sum::<f32>()
                - IMAGE_GAP;
            let align = placed
                .row
                .align
                .or(line.first().and_then(|slot| slot.align));
            let mut at = match to_align(align) {
                Align::Min => x,
                Align::Center => x + (width - total) / 2.0,
                Align::Max => x + width - total,
            };
            for slot in line {
                let rect = Rect::from_min_size(Pos2::new(at, y), self.slot_size(slot, width));
                if rect.intersects(ui.clip_rect()) {
                    self.paint_slot(ui, rect, slot);
                }
                if slot.target != NONE {
                    self.hit(ui, flow, rect, slot.target);
                }
                at += rect.width() + IMAGE_GAP;
            }
            y += height + IMAGE_GAP / 2.0;
        }
    }

    fn paint_slot(&mut self, ui: &Ui, rect: Rect, slot: &Slot) {
        let look = match &mut self.images {
            Some(images) => match images.paint_look(ui.ctx(), slot.image, Instant::now()) {
                Look::Ready(texture) => ImageLook::Shown(texture),
                Look::Broken => ImageLook::Broken,
                Look::Waiting => ImageLook::Waiting,
            },
            None => ImageLook::Waiting,
        };
        self.painted_images.push(PaintedImage { rect, look });
        let painter = ui.painter();
        if let ImageLook::Shown(texture) = look {
            painter.image(
                texture,
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            return;
        }
        painter.rect(
            rect,
            CornerRadius::same(6),
            theme::BG_ELEVATED,
            Stroke::new(1.0, theme::BORDER),
            StrokeKind::Inside,
        );
        let clipped = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        let broken = look == ImageLook::Broken;
        let mark = if broken { BROKEN_MARK + 6.0 } else { 0.0 };
        let label = match (slot.alt.as_str(), broken) {
            ("", false) => "image",
            (alt, _) => alt,
        };
        let galley = painter.layout(
            label.to_owned(),
            FontId::proportional(11.5),
            theme::TEXT_TERTIARY,
            (rect.width() - 8.0 - mark).max(8.0),
        );
        let mark = if label.is_empty() { BROKEN_MARK } else { mark };
        let left = rect.center().x - (mark + galley.size().x) / 2.0;
        if broken {
            let center = Pos2::new(left + BROKEN_MARK / 2.0, rect.center().y);
            paint_broken_mark(&clipped, center);
        }
        clipped.galley(
            Pos2::new(left + mark, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::TEXT_TERTIARY,
        );
    }

    // ── Code ────────────────────────────────────────────────────────────────

    /// Paints the visible part of the visible lines of a code row.
    fn paint_code(
        &mut self,
        ui: &mut Ui,
        flow: &Flow,
        placed: &Placed,
        area: Area,
        part: &mut u64,
    ) {
        let Kind::Code {
            code: index,
            first,
            lines,
        } = placed.row.kind
        else {
            return;
        };
        let code = &flow.codes[index as usize];
        let colors = self.code_colors(flow, index);
        let clip = ui.clip_rect();
        let mut y = area.top + if first == 0 { CODE_PAD } else { 0.0 };
        for line in first..first + lines {
            let own = *part;
            *part += 1;
            if y + CODE_LINE >= clip.top() && y <= clip.bottom() {
                let text = flow.code_line(code, line);
                let runs = colors
                    .as_ref()
                    .and_then(|colors| colors.get(line as usize))
                    .map_or(&[][..], Vec::as_slice);
                let line = CodeLine {
                    text,
                    key: (index, line),
                    origin: Pos2::new(area.left + CODE_PAD, y),
                    row: placed.main,
                    part: own,
                };
                self.paint_code_line(ui, &line, runs);
            }
            y += CODE_LINE;
        }
    }

    /// The width code block `code` takes, its padding included.
    fn code_width(&mut self, ui: &Ui, flow: &Flow, code: u32) -> f32 {
        let info = &flow.codes[code as usize];
        let mut width = info.columns as f32 * self.code_advance;
        if let Some((line, columns)) = info.rough {
            // Its other lines are as wide as what they are drawn with: the
            // widest one by estimate is laid out, and the estimate serves
            // until that is done.
            let line = CodeLine {
                text: flow.code_line(info, line),
                key: (code, line),
                origin: Pos2::ZERO,
                row: 0,
                part: 0,
            };
            if !self.measured_codes.contains(&code) {
                self.measure_line(ui, &line, &[], f32::INFINITY);
                let end = self.line_widths.get(&line.key).and_then(|ends| ends.last());
                if end.is_some_and(|end| end.bytes == line.text.len()) {
                    self.measured_codes.insert(code);
                } else {
                    width = width.max(columns as f32 * self.code_advance);
                }
            }
            width = width.max(self.code_widths.get(&code).copied().unwrap_or(0.0));
        }
        width + 2.0 * CODE_PAD
    }

    /// Paints the pieces of a code line that are on screen. `runs` are its
    /// colors, when they are known.
    fn paint_code_line(&mut self, ui: &Ui, line: &CodeLine<'_>, runs: &[(u32, Color32)]) {
        let clip = ui.clip_rect();
        if line.text.is_empty() {
            let rect = Rect::from_min_size(line.origin, egui::vec2(EMPTY_WIDTH, CODE_LINE));
            self.remember_empty(ui, line.row, line.part, rect);
            return;
        }
        let (left, right) = (clip.left() - line.origin.x, clip.right() - line.origin.x);
        let mut at = if line.text.len() <= CODE_PIECE {
            PieceEnd::default()
        } else if line.text.is_ascii() && !line.text.contains('\t') {
            let piece = CODE_PIECE as f32 * self.code_advance;
            let first = (left.max(0.0) / piece) as usize;
            PieceEnd {
                bytes: first * CODE_PIECE,
                chars: first * CODE_PIECE,
                x: first as f32 * piece,
            }
        } else {
            self.measure_line(ui, line, runs, right);
            let known = self
                .line_widths
                .get(&line.key)
                .map_or(&[][..], Vec::as_slice);
            let before = known.partition_point(|end| end.x < left);
            before
                .checked_sub(1)
                .map_or_else(PieceEnd::default, |index| known[index])
        };
        // Pieces without any width are no reason to go through all of a line.
        for _ in 0..PIECES_PAINTED {
            if at.bytes >= line.text.len() || at.x > right {
                break;
            }
            let rest = &line.text[at.bytes..];
            let piece = &rest[..piece_len(rest)];
            let estimate = piece.chars().map(columns).sum::<u32>() as f32 * self.code_advance;
            let known = self
                .line_widths
                .get(&line.key)
                .and_then(|ends| {
                    let end = at.bytes + piece.len();
                    let index = ends.partition_point(|known| known.bytes < end);
                    ends.get(index).filter(|known| known.bytes == end)
                })
                .map(|end| end.x - at.x);
            let mut width = known.unwrap_or(estimate);
            if at.x + width >= left {
                let galley = ui.painter().layout_job(code_job(piece, at.bytes, runs));
                // What is laid out is exact, whatever font a character is in.
                width = galley.size().x;
                let origin = Pos2::new(line.origin.x + at.x, line.origin.y);
                self.paint_selection(ui, &galley, origin, line.row, line.part, at.chars);
                ui.painter()
                    .galley(origin, Arc::clone(&galley), theme::TEXT_PRIMARY);
                let rect = galley.rect.translate(origin.to_vec2());
                let text = PaintedText {
                    row: line.row,
                    part: line.part,
                    start: at.chars,
                    origin,
                    rect,
                    galley,
                };
                self.remember_text(ui, text);
            }
            at = PieceEnd {
                bytes: at.bytes + piece.len(),
                chars: at.chars + piece.chars().count(),
                x: at.x + width,
            };
        }
        if !line.text.is_ascii() {
            self.note_code_width(line.key.0, at.x);
        }
    }

    /// Lays out the pieces of a line whose characters are not all one width,
    /// from its start to `right`, as far as the share of a frame goes.
    fn measure_line(&mut self, ui: &Ui, line: &CodeLine<'_>, runs: &[(u32, Color32)], right: f32) {
        if self.line_widths.len() > LINE_WIDTHS_KEPT {
            self.line_widths.clear();
        }
        let mut ends = self.line_widths.remove(&line.key).unwrap_or_default();
        let mut at = ends.last().copied().unwrap_or_default();
        while at.bytes < line.text.len() && at.x <= right {
            let rest = &line.text[at.bytes..];
            let piece = &rest[..piece_len(rest)];
            if self.stats.text_laid_out + piece.len() > FRAME_TEXT {
                ui.ctx().request_repaint();
                break;
            }
            self.stats.text_laid_out += piece.len();
            let galley = ui.painter().layout_job(code_job(piece, at.bytes, runs));
            at = PieceEnd {
                bytes: at.bytes + piece.len(),
                chars: at.chars + piece.chars().count(),
                x: at.x + galley.size().x,
            };
            ends.push(at);
        }
        self.note_code_width(line.key.0, at.x);
        self.line_widths.insert(line.key, ends);
    }

    fn note_code_width(&mut self, code: u32, width: f32) {
        let widest = self.code_widths.entry(code).or_insert(0.0);
        *widest = widest.max(width);
    }

    /// The colors of a code block, when its language has any and they are
    /// ready. Asks for them otherwise.
    fn code_colors(&mut self, flow: &Flow, index: u32) -> Option<Arc<CodeLines>> {
        let code = &flow.codes[index as usize];
        if let Some(colors) = self.highlights.get(&code.hash) {
            return Some(Arc::clone(colors));
        }
        code.language.as_deref().and_then(language_extension)?;
        if u64::from(code.text.end - code.text.start)
            <= made_explorer::highlight::HIGHLIGHT_SIZE_LIMIT
            && self.highlight_spent < HIGHLIGHT_TOTAL
            && !self.highlight_wanted.contains(&index)
        {
            self.highlight_wanted.push(index);
        }
        None
    }

    /// Highlights the code blocks that wait for it on a worker.
    fn start_highlights(&mut self, content: &Arc<Content>) {
        if self.highlight_job.is_some() || self.highlight_wanted.is_empty() {
            return;
        }
        let wanted: Vec<u32> = self
            .highlight_wanted
            .iter()
            .copied()
            .take(HIGHLIGHT_BATCH)
            .collect();
        let content = Arc::clone(content);
        let (sender, result) = mpsc::channel();
        let wanted_until = Arc::new(());
        let alive = Arc::downgrade(&wanted_until);
        let left = HIGHLIGHT_TOTAL.saturating_sub(self.highlight_spent);
        let limit = HIGHLIGHT_TIME_LIMIT.min(left);
        let wake = crate::wake::ambient();
        let spawned = std::thread::Builder::new()
            .name("made-markup-highlight".to_owned())
            .spawn(move || {
                let began = Instant::now();
                let alive = || alive.strong_count() > 0;
                let mut elapsed = || began.elapsed();
                let done = highlight_batch(&content.flow, &wanted, limit, &mut elapsed, &alive);
                // The view may be gone already.
                drop(sender.send((done, began.elapsed())));
                wake.wake();
            });
        if spawned.is_ok() {
            self.highlight_job = Some(HighlightJob {
                result,
                _wanted: wanted_until,
            });
        }
    }
}

impl Area {
    /// The area of the content of `placed` itself.
    fn at(&self, placed: &Placed) -> Self {
        Self {
            top: self.top + placed.y,
            ..*self
        }
    }
}

const fn region_of(row: &Row) -> Option<Region> {
    match row.kind {
        Kind::Table { table, .. } => Some(Region::Table(table)),
        Kind::Code { code, .. } => Some(Region::Code(code)),
        _ => None,
    }
}

/// Paints the bar of every quote the rows of `list` are in, each in one piece.
fn paint_quote_bars(ui: &Ui, flow: &Flow, list: &[Placed], area: Area) {
    let mut bars: Vec<(u32, f32, f32)> = Vec::new();
    for placed in list {
        let bottom = placed.y + placed.height;
        let mut quote = placed.row.quote;
        let mut level = 0;
        while quote != NONE {
            let top = if level < placed.row.quote_starts {
                placed.y
            } else {
                placed.y - placed.row.gap
            };
            // The innermost quotes are the last ones started.
            match bars.iter_mut().rev().find(|bar| bar.0 == quote) {
                Some(bar) => bar.2 = bottom,
                None => bars.push((quote, top, bottom)),
            }
            quote = flow.quotes[quote as usize].parent;
            level = level.saturating_add(1);
        }
    }
    for (quote, top, bottom) in bars {
        let left = area.left + flow.quotes[quote as usize].left;
        ui.painter().rect_filled(
            Rect::from_min_max(
                Pos2::new(left, area.top + top),
                Pos2::new(left + 3.0, area.top + bottom),
            ),
            0.0,
            theme::BORDER_CONTROL,
        );
    }
}

/// Paints the borders of the cells of a table row, as far as they are on
/// screen. `rect` is the row and `offsets` are its columns.
fn paint_cell_borders(ui: &Ui, rect: Rect, offsets: &[f32], row: &flow::TableRow) {
    let painter = ui.painter();
    let across = |top: f32| {
        let line = Rect::from_min_size(
            Pos2::new(rect.left(), top),
            egui::vec2(rect.width(), TABLE_BORDER),
        );
        painter.rect_filled(line, 0.0, theme::BORDER);
    };
    across(rect.top());
    if row.last {
        across(rect.bottom() - TABLE_BORDER);
    }
    let down = |x: f32| {
        let line = Rect::from_min_size(
            Pos2::new(rect.left() + x, rect.top()),
            egui::vec2(TABLE_BORDER, rect.height()),
        );
        painter.rect_filled(line, 0.0, theme::BORDER);
    };
    // A row may have fewer cells than the table has columns.
    let Some((end, starts)) = offsets.split_last() else {
        return;
    };
    let starts = &starts[..starts.len().min(row.cells.len() + 1)];
    let clip = painter.clip_rect();
    let from = starts.partition_point(|x| rect.left() + x + TABLE_BORDER < clip.left());
    let to = starts.partition_point(|x| rect.left() + x <= clip.right());
    for x in starts.iter().take(to).skip(from) {
        down(*x);
    }
    down(end - TABLE_BORDER);
}

/// Paints the background of the rows `group` of one code block.
fn paint_code_background(ui: &Ui, flow: &Flow, group: &[Placed], area: Area) {
    let (Some(head), Some(tail)) = (group.first(), group.last()) else {
        return;
    };
    let rounding = |round: bool| if round { 6 } else { 0 };
    let starts = rounding(matches!(head.row.kind, Kind::Code { first: 0, .. }));
    let ends = rounding(match tail.row.kind {
        Kind::Code { code, first, lines } => {
            let code = &flow.codes[code as usize];
            first + lines >= code.lines.end - code.lines.start
        }
        _ => false,
    });
    let radius = CornerRadius {
        nw: starts,
        ne: starts,
        sw: ends,
        se: ends,
    };
    ui.painter().rect_filled(
        Rect::from_min_max(
            Pos2::new(area.left, area.top + head.y),
            Pos2::new(area.left + area.width, area.top + tail.y + tail.height),
        ),
        radius,
        theme::BG_ELEVATED,
    );
}

/// The chip around inline code or a key cap, in the place its text has.
fn chip_rect(text: Rect, baseline: f32, part: &Part, scale: f32, area: Area) -> Rect {
    let top = baseline - part.ascent;
    let pad = CHIP_PAD * scale;
    let left = (text.left() - pad).max(area.left.min(text.left()));
    let right = (text.right() + pad).min((area.left + area.width).max(text.right()));
    Rect::from_min_max(
        Pos2::new(left, top - 1.5),
        Pos2::new(right, top + part.height + 1.5),
    )
}

fn paint_key_cap(painter: &egui::Painter, cap: Rect) {
    painter.rect(
        cap,
        CornerRadius::same(5),
        theme::BG_DEEP,
        Stroke::new(1.0, theme::BORDER_CONTROL),
        StrokeKind::Inside,
    );
    // The thicker lower edge of a key.
    painter.line_segment(
        [
            Pos2::new(cap.left() + 4.0, cap.bottom() - 1.5),
            Pos2::new(cap.right() - 4.0, cap.bottom() - 1.5),
        ],
        Stroke::new(1.0, theme::BORDER_CONTROL),
    );
}

/// How much of a code line is laid out as one piece: never a part of a
/// grapheme, unless it is longer than a piece.
fn piece_len(rest: &str) -> usize {
    if rest.len() <= CODE_PIECE {
        return rest.len();
    }
    let end = rest
        .char_indices()
        .nth(CODE_PIECE)
        .map_or(rest.len(), |(at, _)| at);
    match grapheme_floor(rest, end) {
        0 => end,
        end => end,
    }
}

fn code_job(piece: &str, start: usize, runs: &[(u32, Color32)]) -> LayoutJob {
    let mut job = LayoutJob {
        wrap: TextWrapping {
            max_width: f32::INFINITY,
            ..Default::default()
        },
        ..Default::default()
    };
    let font = FontId::monospace(CODE_SIZE);
    let format = |color: Color32| TextFormat {
        font_id: font.clone(),
        color,
        line_height: Some(CODE_LINE),
        ..Default::default()
    };
    let end = start + piece.len();
    let mut at = 0;
    let mut done = start;
    for (len, color) in runs {
        let (from, to) = (at.max(start), (at + *len as usize).min(end));
        at += *len as usize;
        if from < to {
            job.append(&piece[from - start..to - start], 0.0, format(*color));
            done = to;
        }
        if at >= end {
            break;
        }
    }
    if done < end {
        job.append(&piece[done - start..], 0.0, format(theme::TEXT_PRIMARY));
    }
    job
}

/// The colors of `codes`, one after the other, with `limit` for all of them
/// together by the time `elapsed` gives. What it cuts off is plain, and nothing
/// is done any more once nobody waits.
fn highlight_batch(
    flow: &Flow,
    codes: &[u32],
    limit: Duration,
    elapsed: &mut dyn FnMut() -> Duration,
    alive: &dyn Fn() -> bool,
) -> Highlighted {
    let mut done = Vec::with_capacity(codes.len());
    for index in codes {
        if !alive() {
            break;
        }
        let code = &flow.codes[*index as usize];
        // The highlighter stops at its own limit: less is given as a later
        // time.
        let ahead = HIGHLIGHT_TIME_LIMIT.saturating_sub(limit);
        let clock = || {
            if alive() {
                elapsed().saturating_add(ahead)
            } else {
                Duration::MAX
            }
        };
        done.push((code.hash, Arc::new(highlight(flow, code, clock))));
    }
    done
}

/// The colors of `code`, per line, by the time `clock` gives.
fn highlight(flow: &Flow, code: &Code, clock: impl FnMut() -> Duration) -> CodeLines {
    let Some(extension) = code.language.as_deref().and_then(language_extension) else {
        return Vec::new();
    };
    let path = PathBuf::from(format!("code.{extension}"));
    let highlighter = crate::editor_view::shared_highlighter();
    let document = highlighter.highlight_with_clock(&path, flow.code_text(code), clock);
    let background = [theme::BG_CARD.r(), theme::BG_CARD.g(), theme::BG_CARD.b()];
    let total = code.lines.end - code.lines.start;
    document
        .lines
        .iter()
        .zip(0..total)
        .map(|(line, index)| {
            let length: usize = line.spans.iter().map(|span| span.text.len()).sum();
            // A line that does not match its source keeps the plain color.
            if length != flow.code_line(code, index).len() {
                return Vec::new();
            }
            line.spans
                .iter()
                .map(|span| {
                    let color = span.style.foreground;
                    let [r, g, b] =
                        ensure_preview_contrast([color.r, color.g, color.b], background);
                    (span.text.len() as u32, Color32::from_rgb(r, g, b))
                })
                .collect()
        })
        .collect()
}

/// The file extension whose grammar a fenced code block's language names.
fn language_extension(language: &str) -> Option<String> {
    let name = language
        .split([',', ' ', '{', '\t'])
        .next()?
        .to_ascii_lowercase();
    let mapped = match name.as_str() {
        "rust" => "rs",
        "typescript" => "ts",
        "javascript" | "node" => "js",
        "python" | "python3" => "py",
        "shell" | "bash" | "zsh" | "console" => "sh",
        "yaml" => "yml",
        "markdown" => "md",
        "golang" => "go",
        "csharp" => "cs",
        "c++" | "cplusplus" => "cpp",
        "objective-c" => "m",
        "ruby" => "rb",
        "kotlin" => "kt",
        "powershell" => "ps1",
        "dockerfile" => "dockerfile",
        other => other,
    };
    (!mapped.is_empty()
        && mapped
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+'))
    .then(|| mapped.to_owned())
}

fn dimension(dimension: Dimension, width: f32) -> f32 {
    match dimension {
        Dimension::Pixels(pixels) => pixels as f32,
        Dimension::Percent(percent) => width * percent as f32 / 100.0,
    }
}

/// The room `slot` has in `width`.
fn slot_room(slot: &Slot, width: f32) -> Room {
    Room {
        width: slot.width.map(|d| dimension(d, width)),
        height: slot.height.map(|d| dimension(d, width)),
        available: width,
    }
}

/// The size of the place of `slot` without its image: the declared size, or a
/// square when only one side is declared (the aspect of the image is not known
/// until it loads), or a chip as wide as its alternative text. The place of a
/// `broken` image is no taller than declared.
fn place_size(slot: &Slot, room: Room, broken: bool) -> Vec2 {
    let width = room.available;
    let (w, h) = match (room.width, room.height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) if broken => (w, IMAGE_CHIP),
        (Some(w), None) => (w, w),
        (None, Some(h)) if !broken => (h, h),
        (None, height) => {
            let label = if slot.alt.is_empty() {
                5
            } else {
                slot.alt.chars().count()
            };
            let mark = if broken { BROKEN_MARK + 6.0 } else { 0.0 };
            (
                (label as f32 * 6.5 + 18.0 + mark).clamp(48.0, width.max(48.0)),
                height.unwrap_or(IMAGE_CHIP),
            )
        }
    };
    let (w, h) = (w.max(8.0), h.max(8.0));
    if w > width && width > 0.0 {
        let scale = width / w;
        Vec2::new(width, (h * scale).max(8.0))
    } else {
        Vec2::new(w, h)
    }
}

/// A picture frame with a crack through it.
fn paint_broken_mark(painter: &egui::Painter, center: Pos2) {
    let frame = Rect::from_center_size(center, Vec2::splat(BROKEN_MARK));
    let stroke = Stroke::new(1.2, theme::TEXT_TERTIARY);
    painter.rect_stroke(frame, CornerRadius::same(2), stroke, StrokeKind::Inside);
    let at = |x: f32, y: f32| frame.min + Vec2::new(x, y) * BROKEN_MARK;
    let crack = [at(0.65, 0.0), at(0.4, 0.4), at(0.65, 0.6), at(0.35, 1.0)];
    for ends in crack.windows(2) {
        painter.line_segment([ends[0], ends[1]], stroke);
    }
}

/// The quiet note below the document at `outer`.
fn paint_images_note(ui: &Ui, outer: Rect, note: String) {
    let painter = ui.painter();
    painter.hline(
        outer.x_range(),
        outer.bottom(),
        Stroke::new(1.0, theme::BORDER),
    );
    painter.text(
        Pos2::new(
            outer.left() + SIDE_PADDING,
            outer.bottom() + NOTE_HEIGHT / 2.0,
        ),
        egui::Align2::LEFT_CENTER,
        note,
        FontId::proportional(11.5),
        theme::TEXT_TERTIARY,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const BLOCKS: usize = 6;
    const LINES: usize = 10;

    fn flow() -> Flow {
        let block = format!("```rust\n{}```\n\n", "let x = 1;\n".repeat(LINES));
        let key = ParseKey::new(RootGeneration::INITIAL, 1);
        let document = parse_markdown(&block.repeat(BLOCKS), key);
        let flow = Flow::build(&document);
        assert_eq!(flow.codes.len(), BLOCKS);
        flow
    }

    /// Lines of `colored` with more than one color.
    fn colored(colored: &Highlighted) -> usize {
        let many = |line: &&Vec<(u32, Color32)>| line.iter().any(|span| span.1 != line[0].1);
        colored
            .iter()
            .flat_map(|(_, lines)| lines.iter())
            .filter(many)
            .count()
    }

    /// Highlights all of them with a clock that moves by `step` per reading.
    fn batch(limit: Duration, step: Duration) -> (Highlighted, u32) {
        let reads = Cell::new(0_u32);
        let mut elapsed = || {
            let now = step * reads.get();
            reads.set(reads.get() + 1);
            now
        };
        let codes: Vec<u32> = (0..BLOCKS as u32).collect();
        let done = highlight_batch(&flow(), &codes, limit, &mut elapsed, &|| true);
        (done, reads.get())
    }

    #[test]
    fn the_blocks_of_a_batch_share_one_deadline() {
        let all = BLOCKS * LINES;
        let (done, reads) = batch(HIGHLIGHT_TIME_LIMIT, Duration::ZERO);
        assert_eq!((colored(&done), reads as usize), (all, all));
        // The deadline is reached in the third block: the rest is plain, and
        // each block after it only looks at the clock.
        let step = HIGHLIGHT_TIME_LIMIT / 24;
        let (done, reads) = batch(HIGHLIGHT_TIME_LIMIT, step);
        assert_eq!(colored(&done), 25);
        assert_eq!(reads as usize, 26 + BLOCKS - 3);
        assert_eq!(done.len(), BLOCKS, "every block is answered, plain or not");
        // And when the document has less time left than a batch may take.
        let (done, _) = batch(step * 4, step);
        assert_eq!(colored(&done), 5);
        let (done, _) = batch(Duration::ZERO, step);
        assert_eq!(colored(&done), 1);
    }

    #[test]
    fn a_batch_stops_when_nobody_waits_for_it() {
        let codes: Vec<u32> = (0..BLOCKS as u32).collect();
        let flow = flow();
        let mut never = || -> Duration { panic!("nothing is done") };
        let limit = HIGHLIGHT_TIME_LIMIT;
        assert!(highlight_batch(&flow, &codes, limit, &mut never, &|| false).is_empty());
        // Gone in the middle of the second block: not another line is colored.
        let looks = Cell::new(0);
        let alive = || {
            looks.set(looks.get() + 1);
            looks.get() <= LINES + 6
        };
        let mut now = || Duration::ZERO;
        let done = highlight_batch(&flow, &codes, limit, &mut now, &alive);
        assert_eq!(done.len(), 2, "and no further block");
        assert_eq!(colored(&done), LINES + 4);
    }
}
