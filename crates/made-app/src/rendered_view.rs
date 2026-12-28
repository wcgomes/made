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
//!
//! The rows and what the user does with them are [`page`]'s; the view adds the
//! frame around them: the source, the scroll area and the background. A
//! document in a conversation has none of these and is a
//! [`document::Document`].

mod coloring;
pub mod document;
#[cfg(test)]
mod document_tests;
mod flow;
mod glyphs;
mod page;
pub(crate) mod pool;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CornerRadius, EventFilter, FontId, Key, Modifiers, Pos2, Rect, ScrollArea,
    Sense, Stroke, Ui,
};
use made_explorer::highlight::{HighlightedLine, HIGHLIGHT_TIME_LIMIT};
use made_explorer::markup::links::FileRef;
use made_explorer::markup::model::{Document, ParseKey};
use made_explorer::markup::{parse_html, parse_markdown};
use made_explorer::root_switch::RootGeneration;

use self::flow::{Code, Flow};
pub(crate) use self::page::consume_activation;
use self::page::{Area, Heights, Jump, Page, View};
use self::pool::Pool;
use crate::explorer_view::ensure_preview_contrast;
use crate::remote_workspace::NEEDS_UPDATED_HELPER;
use crate::rendered_images::{DocumentImages, LocalReader};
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
/// Space between blocks.
const BLOCK_GAP: f32 = 12.0;
const LIST_BLOCK_GAP: f32 = 6.0;
const QUOTE_INDENT: f32 = 16.0;
const BULLET_INDENT: f32 = 22.0;
const DISCLOSURE_INDENT: f32 = 18.0;
const FOOTNOTE_INDENT: f32 = 28.0;
/// Height of the note below a document that shows not all of its images.
const NOTE_HEIGHT: f32 = 24.0;
const IMAGES_NOTE: &str = "Some images were not loaded.";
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

/// One document in the file view, rendered.
pub struct RenderedView {
    kind: MarkupKind,
    serial: u64,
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
    scroll_y: f32,
    scroll_override: Option<f32>,
    column: Rect,
    viewport_height: f32,
    page: Page,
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
            scroll_y: 0.0,
            scroll_override: None,
            column: Rect::NOTHING,
            viewport_height: 0.0,
            page: Page::new(egui::Id::unique(("made-rendered-view", serial))),
        }
    }

    /// Gives the view the images of its document. Without them every image
    /// shows its alternative text, and nothing is read or fetched.
    pub fn set_images(&mut self, mut images: DocumentImages) {
        if let Some(content) = &self.content {
            images.set_sources(&content.flow.images, content.flow.images_withheld);
        }
        self.page.images = Some(images);
    }

    /// Asks for the local images again, as after a document of a server moved.
    pub fn read_images_again(&mut self) {
        if let Some(images) = &mut self.page.images {
            images.read_again();
        }
    }

    /// Reads local images with `reader` from now on, as after the document
    /// moved.
    pub fn set_image_reader(&mut self, reader: LocalReader) {
        if let Some(images) = &mut self.page.images {
            images.set_reader(reader);
        }
    }

    /// Tries the images that failed again. Returns `true` when there are some.
    pub fn refresh_images(&mut self) -> bool {
        self.page
            .images
            .as_mut()
            .is_some_and(DocumentImages::refresh)
    }

    /// The images of the document.
    #[must_use]
    pub const fn images(&self) -> Option<&DocumentImages> {
        self.page.images.as_ref()
    }

    /// The image places painted in the last frame, in document order.
    #[must_use]
    pub fn painted_images(&self) -> &[PaintedImage] {
        &self.page.painted_images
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
        self.page.focus_id()
    }

    /// The widget id exposing the accessible name of a code block copy button.
    #[must_use]
    pub fn code_copy_widget_id(&self, code: u32) -> egui::Id {
        self.page.code_copy_widget_id(code)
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
        self.page.highlight_job.is_some() || !self.page.highlight_wanted.is_empty()
    }

    /// Counters of the last frame.
    #[must_use]
    pub const fn stats(&self) -> RenderStats {
        self.page.stats
    }

    /// The clickable areas painted in the last frame.
    #[must_use]
    pub fn hits(&self) -> &[Hit] {
        &self.page.hits
    }

    /// What Tab reaches, in order: the kind and the target as written of each
    /// link, footnote reference and summary that is not hidden.
    #[must_use]
    pub fn focusables(&self) -> Vec<(HitKind, Arc<str>)> {
        let Some(content) = self.content.as_ref() else {
            return Vec::new();
        };
        (0..content.flow.targets.len() as u32)
            .filter(|target| self.page.target_shown(&content.flow, *target))
            .map(|target| {
                let target = &content.flow.targets[target as usize];
                (target.kind, Arc::clone(&target.raw))
            })
            .collect()
    }

    /// The rectangles of the focused link or summary, if any.
    #[must_use]
    pub fn focused_rects(&self) -> Vec<Rect> {
        let Some(focus) = self.page.focus else {
            return Vec::new();
        };
        self.page
            .hits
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
        if let Some(job) = &self.page.highlight_job {
            match job.result.try_recv() {
                Ok((done, spent)) => {
                    self.page.highlight_spent += spent;
                    if self.page.highlights.len() > HIGHLIGHTS_KEPT {
                        self.page.highlights.clear();
                    }
                    self.page.highlights.extend(done);
                    self.page.highlight_job = None;
                }
                Err(TryRecvError::Disconnected) => self.page.highlight_job = None,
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
        self.page.open.clear();
        self.page
            .open
            .extend(content.flow.details.iter().map(|details| details.open));
        for (name, open) in &self.page.toggled {
            if let Some(index) = content.flow.details_named(name) {
                self.page.open[index as usize] = *open;
            }
        }
        let top = self.top_row();
        let old = self.content.replace(Arc::clone(&content));
        self.page.jump = match (old.as_ref(), top) {
            (Some(old), Some((row, at))) if !content.flow.rows.is_empty() => {
                Some(Jump::At(content.flow.row_of(&old.flow, row), at))
            }
            _ => None,
        };
        // What is selected stays so while that and all above it is the same.
        self.page.selection = self.page.selection.filter(|selection| {
            let rows = ..=selection.range().1.row as usize;
            let before = old.as_ref().and_then(|old| old.flow.prints.get(rows));
            before.is_some() && before == content.flow.prints.get(rows)
        });
        if let Some(images) = &mut self.page.images {
            images.set_sources(&content.flow.images, content.flow.images_withheld);
        }
        self.page
            .highlights
            .retain(|hash, _| content.flow.code_hashes.contains(hash));
        retire(old);
        self.page.heights = Heights::default();
        self.page.table_widths.clear();
        self.page.table_changes.clear();
        self.page.line_widths.clear();
        self.page.code_widths.clear();
        self.page.measured_codes.clear();
        self.page.region_offsets.clear();
        self.page.highlight_wanted.clear();
        self.page.highlight_spent = Duration::ZERO;
        if self.page.replaced_hits.is_empty() {
            self.page.replaced_hits = std::mem::take(&mut self.page.hits);
        }
        self.page.hits.clear();
        self.page.texts.clear();
        self.page.cells.clear();
        self.page.laid_rows.clear();
        self.page.focus = None;
        self.page.reveal = None;
        self.page.dragging_selection = false;
        self.page.copy_hovered = false;
    }

    /// The row at the top of the viewport and where it starts in it, unless
    /// the document is at its top.
    fn top_row(&self) -> Option<(u32, f32)> {
        let offset = f64::from(self.scroll_y - TOP_PADDING);
        if offset <= 0.0 || self.page.heights.extents.is_empty() {
            return None;
        }
        let row = self.page.heights.row_at(offset);
        Some((row as u32, (self.page.heights.top(row) - offset) as f32))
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
        self.page.scroll_to_row(&content.flow, row);
        true
    }

    /// Selects all the text.
    pub fn select_all(&mut self) {
        if let Some(content) = &self.content {
            self.page.select_all(&content.flow);
        }
    }

    /// The selected text, if any, as copying gives it.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        self.page.selected_text(&self.content.as_ref()?.flow)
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
        self.page.age_copied();
        let mut outer = ui.available_rect_before_wrap();
        ui.painter().rect_filled(outer, 0.0, theme::BG_CARD);
        if let Some(content) = &self.content {
            self.page.poll_images(ui, &content.flow);
        }
        let limited = self
            .page
            .images
            .as_ref()
            .is_some_and(DocumentImages::is_limited);
        let helper = self
            .page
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
            self.page.pointer_focus = true;
            self.page.keyboard_nav = false;
        }
        self.page
            .note_press(ui, surface.contains_pointer() && params.interactive);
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
            self.page.focus = None;
            self.page.keyboard_nav = false;
            self.page.pointer_focus = false;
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
        self.page.begin();
        self.page.stats = RenderStats::default();
        if focused && params.interactive && !menu_open {
            self.keyboard(ui, &content.flow, &mut output);
        }
        self.paint_document(ui, &content.flow, outer);
        if let Some(images) = &mut self.page.images {
            images.reconcile(ui.ctx());
        }
        self.page.hits = std::mem::take(&mut self.page.next_hits);
        self.start_highlights(&content);
        if focused && !self.page.pointer_focus && self.page.focus.is_none() {
            theme::paint_inside_focus_ring(ui.painter(), outer, CornerRadius::ZERO);
        }
        if params.interactive {
            self.page.context_menu(ui, &surface, &content.flow);
            if let Some(beyond) = self.page.pointer(ui, outer, surface) {
                if beyond != 0.0 {
                    let limit = self.scroll_limit();
                    let step = (beyond * 0.5).clamp(-60.0, 60.0);
                    self.scroll_override = Some((self.scroll_y + step).clamp(0.0, limit));
                }
                ui.ctx().request_repaint();
            }
        }
        if let Some(target) = self.page.activation.take() {
            if params.interactive {
                let anchor = |name: &str| content.flow.anchor_row(&content.document, name);
                self.page
                    .activate(&content.flow, target, &mut output, &anchor);
                ui.ctx().request_repaint();
            }
        }
        if let Some(text) = self.page.pending_copy.take() {
            ui.ctx().copy_text(text);
        }
        output
    }

    // ── Keyboard ────────────────────────────────────────────────────────────

    fn keyboard(&mut self, ui: &mut Ui, flow: &Flow, output: &mut RenderedOutput) {
        let (up, down, page_up, page_down, home, end) = ui.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::PageUp),
                input.consume_key(Modifiers::NONE, Key::PageDown),
                input.consume_key(Modifiers::NONE, Key::Home),
                input.consume_key(Modifiers::NONE, Key::End),
            )
        });
        self.page.keyboard(ui, flow, output);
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
            self.page.jump = Some(Jump::End);
        }
    }

    /// The largest scroll position, by the heights known so far.
    fn scroll_limit(&self) -> f32 {
        (self.document_height() - self.viewport_height).max(0.0)
    }

    fn document_height(&self) -> f32 {
        self.page.heights.total() as f32 + TOP_PADDING + BOTTOM_PADDING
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
        let top = self.top_row();
        self.page.prepare(ui, flow, width, top);

        // The height of the document changes as its rows are laid out: an edge
        // that moves must not spring.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        let mut area = ScrollArea::vertical()
            .id_salt(self.page.id.with("scroll"))
            .auto_shrink([false, false]);
        if let Some(offset) = self.scroll_override.take() {
            area = area.vertical_scroll_offset(offset.max(0.0));
        }
        let output = area.show_viewport(ui, |ui, viewport| {
            // The rows come first: the area is as tall as their heights, so a
            // scroll position they give is inside it at once.
            let view = View {
                offset: f64::from(viewport.top() - TOP_PADDING),
                height: viewport.height(),
                above: TOP_PADDING,
                below: Some(BOTTOM_PADDING),
            };
            let mut left_text = FRAME_TEXT;
            let (placed, offset) = self.page.place_rows(ui, flow, width, &view, &mut left_text);
            if let Some(offset) = offset {
                let target = offset + f64::from(TOP_PADDING);
                let limit = f64::from(self.scroll_limit());
                let target = target.clamp(0.0, limit.max(0.0)) as f32;
                if (target - viewport.top()).abs() > 0.5 {
                    self.scroll_override = Some(target);
                }
            }
            let height = self.document_height().max(viewport.height());
            let (rect, _) = ui.allocate_exact_size(egui::vec2(available, height), Sense::hover());
            // Rows are placed from the top of the viewport, so a position far
            // down a long document keeps its precision.
            let area = Area {
                left,
                top: rect.top() + viewport.top(),
                width,
            };
            self.page.paint_rows(ui, flow, &placed, area);
        });
        self.scroll_y = self
            .scroll_override
            .unwrap_or(output.state.clamped_offset().y);
        if let Some((target, tries)) = self.page.reveal.take() {
            self.reveal_target(flow, target, tries, outer);
            ui.ctx().request_repaint();
        }
        if self.scroll_override.is_some() || self.page.jump.is_some() {
            ui.ctx().request_repaint();
        }
    }

    /// Brings the focused target on screen, up, down and sideways.
    fn reveal_target(&mut self, flow: &Flow, target: u32, tries: u8, outer: Rect) {
        let rect = self.page.target_rect(target);
        self.page.reveal_sideways(flow, target, rect, self.column);
        let again = match rect {
            Some(rect) if rect.top() < outer.top() + 8.0 => {
                let by = outer.top() + 24.0 - rect.top();
                self.scroll_override = Some((self.scroll_y - by).max(0.0));
                false
            }
            Some(rect) if rect.bottom() > outer.bottom() - 8.0 => {
                let by = rect.bottom() - outer.bottom() + 24.0;
                self.scroll_override = Some(self.scroll_y + by);
                true
            }
            Some(_) => false,
            None => {
                let row = flow.targets[target as usize].row;
                if !self.page.laid_rows.contains(&row) {
                    self.page.jump = Some(Jump::Row(row));
                }
                true
            }
        };
        if again && tries < 6 {
            self.page.reveal = Some((target, tries + 1));
        }
    }

    /// Highlights the code blocks that wait for it on a worker.
    fn start_highlights(&mut self, content: &Arc<Content>) {
        if self.page.highlight_job.is_some() || self.page.highlight_wanted.is_empty() {
            return;
        }
        let wanted: Vec<u32> = self
            .page
            .highlight_wanted
            .iter()
            .copied()
            .take(HIGHLIGHT_BATCH)
            .collect();
        let content = Arc::clone(content);
        let (sender, result) = mpsc::channel();
        let wanted_until = Arc::new(());
        let alive = Arc::downgrade(&wanted_until);
        let left = HIGHLIGHT_TOTAL.saturating_sub(self.page.highlight_spent);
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
            self.page.highlight_job = Some(HighlightJob {
                result,
                _wanted: wanted_until,
            });
        }
    }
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
            line_colors(line)
        })
        .collect()
}

/// The runs of a highlighted line, in colors that are readable here.
pub(crate) fn line_colors(line: &HighlightedLine) -> Vec<(u32, Color32)> {
    let background = [theme::BG_CARD.r(), theme::BG_CARD.g(), theme::BG_CARD.b()];
    line.spans
        .iter()
        .map(|span| {
            let color = span.style.foreground;
            let [r, g, b] = ensure_preview_contrast([color.r, color.g, color.b], background);
            (span.text.len() as u32, Color32::from_rgb(r, g, b))
        })
        .collect()
}

/// The file that a fenced code block names, as `rust:src/main.rs` or
/// `src/main.rs`.
fn file_of(language: &str) -> Option<&str> {
    let file = language
        .split_once(':')
        .map_or(language, |(_, file)| file)
        .trim_start_matches(':');
    // Without a folder it may be a language, as `asp.net`.
    let named = file.contains(['/', '\\']) || (language.contains(':') && file.contains('.'));
    named.then_some(file)
}

/// The file extension whose grammar a fenced code block's language names.
fn language_extension(language: &str) -> Option<String> {
    if let Some((_, extension)) = file_of(language).and_then(|file| file.rsplit_once('.')) {
        return language_extension(extension);
    }
    let name = language
        .split([',', ' ', '{', '\t', ':'])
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

    #[test]
    fn a_code_block_may_name_its_file() {
        assert_eq!(file_of("rust:src/Main.rs"), Some("src/Main.rs"));
        assert_eq!(file_of("src/main.rs"), Some("src/main.rs"));
        assert_eq!(file_of("toml:Cargo.toml"), Some("Cargo.toml"));
        for language in ["rust", "asp.net", "c++", "rust:ignore"] {
            assert_eq!(file_of(language), None, "{language}");
        }
        let extension = |language| language_extension(language);
        assert_eq!(extension("rust:src/Main.rs").as_deref(), Some("rs"));
        assert_eq!(extension("web/app.ts").as_deref(), Some("ts"));
    }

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
