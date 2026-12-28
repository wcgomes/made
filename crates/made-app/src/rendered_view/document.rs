//! A rendered document among others, as an answer in a conversation is.
//!
//! A [`Document`] shows Markdown as the file view does, but has no background,
//! no margins and no scroll area: its owner has those. The owner says which
//! part of it is on screen, and only that is laid out and painted. Text can be
//! added at its end while it is shown ([`Document::append`]), which costs what
//! the unfinished end of the text does and not what is before it.
//!
//! **A frame.** [`Document::lay_out`] takes the text that was added, at most
//! once a frame, and lays out what is on screen. It gives the height of the
//! document and how far what is on screen moved in it, for the owner to scroll
//! by. [`Document::paint`] then paints at the place the owner found. What the
//! user did comes back from it: a link, something to bring on screen, or a
//! selection that reaches for text further on.
//!
//! **What it costs.** An end that is small is parsed at once. A larger one goes
//! to a worker and back, and the next one waits as long as the last one took.
//! All documents of a window share how much text a frame parses and lays out.
//! A document asks for a frame only while it has text to parse or lay out, or
//! shows that code was copied; its workers wake the window when they are done.
//!
//! **What it does not do.** The text may be of any origin. It is limited to
//! what `made_explorer::markup` lets through, and no image is loaded: each
//! shows its alternative text.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, EventFilter, Id, Key, Modifiers, Pos2, Rangef, Rect, Sense, Ui};
use made_explorer::markup::links::{FileRef, TargetKind};
use made_explorer::markup::stream::{Change, MarkdownStream};

use super::coloring::Coloring;
use super::flow::{Action, Growing};
use super::page::{Area, DocumentStyle, Jump, Page, Placed, Selection, TextPos, View};
use super::pool::Pool;
use super::{
    Hit, LinkActivation, RenderStats, RenderedOutput, RenderedParams, BODY_SIZE, FRAME_TEXT,
    PARSER_POOL,
};
use crate::metrics::ACTIVE_REPAINT_INTERVAL;
use crate::rendered_images::ImageSource;
use crate::theme;

/// The most text parsed in the frame itself, by [`MarkdownStream::weight`]: for
/// one document, and for all of a window together.
const PARSE_HERE: usize = 16 * 1024;
const PARSE_FRAME: usize = 64 * 1024;
/// Text whose rows are built in the frame. For more, a worker builds all rows.
const BUILD_HERE: usize = 128 * 1024;
/// Text of a document that is dropped on a thread of its own.
const DROP_HERE: usize = 256 * 1024;
/// Room kept between something brought on screen and the edge.
const REVEAL_MARGIN: f32 = 24.0;
/// Frames in which something is brought on screen, as heights become known.
const REVEAL_TRIES: u8 = 6;

/// The place of a document as laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    /// Its height. The part of it that was never on screen is estimated.
    pub height: f32,
    /// How much further down what is at the top of the screen is now. Scrolling
    /// down by it keeps everything on screen where it was.
    pub shift: f32,
}

/// A part of the document to bring on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reveal {
    /// From the top of the document.
    pub range: Rangef,
    /// It belongs at the top of the screen, as after following a link to it.
    /// Otherwise it only has to be on screen.
    pub to_top: bool,
}

/// What the user did in a document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocumentOutput {
    /// A link was activated.
    pub link: Option<LinkActivation>,
    /// Its target as written.
    pub raw: Option<Arc<str>>,
    /// Escape was pressed.
    pub escape: bool,
    pub reveal: Option<Reveal>,
    /// The pointer is selecting text, this far above (negative) or below the
    /// screen. The owner scrolls, and asks for a frame when it does.
    pub selecting: Option<f32>,
    /// Tab went past the last thing it reaches (`true`) or, with Shift, past
    /// the first one. The document does not have the keyboard any more.
    pub left: Option<bool>,
}

/// What was done for a document since it was made, for tests and diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DocumentWork {
    /// Bytes given to the parser.
    pub parsed: usize,
    /// Bytes of code given to a grammar.
    pub highlighted: usize,
    /// Rows built.
    pub rows: usize,
}

/// What a worker gives back.
struct Parsed {
    stream: MarkdownStream,
    change: Option<Change>,
    /// All rows, when there are many new ones.
    rows: Option<Growing>,
    took: Duration,
}

struct Job {
    result: Receiver<Parsed>,
    /// The text, until a worker takes it.
    waiting: Arc<Mutex<Option<MarkdownStream>>>,
}

/// What the documents of a window did in one frame.
#[derive(Clone, Copy, Default)]
struct Spent {
    frame: u64,
    parsed: usize,
    laid: usize,
}

fn spent(ui: &Ui, change: impl FnOnce(&mut Spent)) -> Spent {
    let frame = ui.ctx().cumulative_frame_nr();
    ui.ctx().data_mut(|data| {
        let spent = data.get_temp_mut_or_default::<Spent>(Id::unique("made-documents-spent"));
        if spent.frame != frame {
            *spent = Spent {
                frame,
                ..Spent::default()
            };
        }
        change(spent);
        *spent
    })
}

/// A Markdown document that grows, for a place in something that scrolls.
pub struct Document {
    serial: u64,
    /// `None` while a worker has it.
    stream: Option<MarkdownStream>,
    /// Text for `stream` when it is back.
    added: String,
    bytes: usize,
    job: Option<Job>,
    /// When a worker may take the text again.
    next: Option<Instant>,
    failed: bool,
    rows: Growing,
    page: Page,
    coloring: Coloring,
    /// Fragment of a link to go to when the text is back.
    anchor: Option<String>,
    /// The row to bring on screen, and in how many frames that was tried.
    found: Option<(u32, u8)>,
    /// What is laid out, and where the screen starts in the document.
    placed: Vec<Placed>,
    top: f64,
    width: f32,
    /// The frame that last took text, and the last one laid out.
    frame: Option<u64>,
    laid: Option<u64>,
    built: usize,
}

/// Without its text, which may be a conversation.
impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("bytes", &self.bytes)
            .field("rows", &self.rows.flow().rows.len())
            .finish_non_exhaustive()
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        PARSER_POOL.cancel(self.serial);
        if self.bytes > DROP_HERE {
            let stream = self.stream.take();
            retire((stream, std::mem::take(&mut self.rows)));
        }
    }
}

/// `text` in small letters, one for each of its own, so that places in one are
/// places in the other.
pub(crate) fn folded(text: &str) -> String {
    let small = |letter: char| letter.to_lowercase().next().unwrap_or(letter);
    text.chars().map(small).collect()
}

/// Drops `what` away from this thread.
fn retire(what: impl Send + 'static) {
    // Without a thread it is dropped here, with the closure.
    let spawned = std::thread::Builder::new()
        .name("made-markup-drop".to_owned())
        .spawn(move || drop(what));
    drop(spawned);
}

impl Document {
    /// A document without text.
    #[must_use]
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        // The pool also runs the parses of file views, which count from 1.
        let serial = NEXT.fetch_add(1, Ordering::Relaxed) | 1 << 63;
        let mut page = Page::new(Id::unique(("made-document", serial)));
        page.growing = Some(Default::default());
        page.look = DocumentStyle::CHAT;
        Self {
            serial,
            stream: Some(MarkdownStream::new()),
            added: String::new(),
            bytes: 0,
            job: None,
            next: None,
            failed: false,
            rows: Growing::default(),
            page,
            coloring: Coloring::new(serial),
            anchor: None,
            found: None,
            placed: Vec::new(),
            top: 0.0,
            width: 0.0,
            frame: None,
            laid: None,
            built: 0,
        }
    }

    /// The document of a text that is complete, to look into it without showing
    /// it. The whole text is parsed here.
    pub(crate) fn read(text: &str) -> Self {
        let mut document = Self::new();
        document.append(text);
        let change = document.stream.as_mut().and_then(MarkdownStream::update);
        if let Some(change) = change {
            document.build(change, None);
        }
        document
    }

    /// Draws it as the file view draws a file, to compare the two.
    #[cfg(test)]
    pub(super) fn look_as_a_file(&mut self) {
        self.page.look = DocumentStyle::FILE;
    }

    /// Shows it as something beside the answer, before it is laid out.
    pub(crate) fn make_quiet(&mut self) {
        self.page.look = DocumentStyle::QUIET;
    }

    /// Adds `text` at the end. It is only stored: the next
    /// [`Self::lay_out`] parses it.
    pub fn append(&mut self, text: &str) {
        self.bytes += text.len();
        match &mut self.stream {
            Some(stream) => stream.push(text),
            None => self.added.push_str(text),
        }
    }

    /// Length of the text, in bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.bytes
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.bytes == 0
    }

    /// `true` while what is shown is not all of the text, or code on screen
    /// waits for its colors.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        let pending = |stream: &MarkdownStream| !stream.pending().is_empty();
        !self.failed && self.stream.as_ref().is_none_or(pending) || self.coloring.is_running()
    }

    /// `true` when a worker failed: what is shown stays as it is.
    #[must_use]
    pub const fn has_failed(&self) -> bool {
        self.failed
    }

    /// As if a worker had failed.
    #[cfg(test)]
    pub(crate) fn fail(&mut self) {
        self.failed = true;
    }

    /// What was done for it so far. While a worker has the text, its part is as
    /// of before.
    #[must_use]
    pub fn work(&self) -> DocumentWork {
        DocumentWork {
            parsed: self
                .stream
                .as_ref()
                .map_or(0, |stream| stream.work().parsed),
            highlighted: self.coloring.work,
            rows: self.built,
        }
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

    /// The images that the text names, in order, with what it calls them. None
    /// of them is loaded or shown here.
    pub(crate) fn images(&self) -> impl Iterator<Item = (&ImageSource, &str)> {
        let flow = self.rows.flow();
        flow.slots.iter().filter_map(|slot| {
            let source = flow.images.get(slot.image as usize)?;
            Some((source.as_ref(), slot.alt.as_str()))
        })
    }

    /// The files that its links lead to, in order.
    pub(crate) fn files(&self) -> impl Iterator<Item = &FileRef> {
        let targets = self.rows.flow().targets.iter();
        targets.filter_map(|target| match &target.action {
            Action::Link(link) => match &link.kind {
                TargetKind::File(file) => Some(file),
                _ => None,
            },
            _ => None,
        })
    }

    // ── Looking for words ───────────────────────────────────────────────────

    /// Calls `each` with every text that it shows, and where it is.
    fn texts(&self, each: &mut dyn FnMut(TextPos, &str)) {
        let flow = self.rows.flow();
        for (index, row) in flow.rows.iter().enumerate() {
            let mut part = 0;
            self.page
                .row_texts(flow, row, &mut part, "", &mut |part, _, text| {
                    let start = TextPos {
                        row: index as u32,
                        part,
                        at: 0,
                    };
                    each(start, text);
                });
        }
    }

    /// Its text as it is shown, [`folded`], each piece in lines of its own.
    pub(crate) fn words(&self) -> String {
        let mut words = String::new();
        self.texts(&mut |_, text| {
            words.push_str(&folded(text));
            words.push('\n');
        });
        words
    }

    /// Selects the place number `nth` of `what`, which is [`folded`] and one
    /// line, and brings it on screen. Returns whether there is one.
    pub(crate) fn find(&mut self, what: &str, nth: usize) -> bool {
        let mut left = nth;
        let mut found = None;
        self.texts(&mut |start, text| {
            if found.is_some() {
                return;
            }
            let text = folded(text);
            match text.match_indices(what).nth(left) {
                Some((at, _)) => {
                    let from = text[..at].chars().count();
                    found = Some((start, from));
                }
                None => left -= text.matches(what).count(),
            }
        });
        let Some((start, from)) = found else {
            return false;
        };
        let flow = self.rows.flow();
        let details = flow.rows[start.row as usize].details;
        self.page.open_to(flow, details);
        let place = |at| TextPos { at, ..start };
        self.page.selection = Some(Selection {
            anchor: place(from),
            head: place(from + what.chars().count()),
        });
        self.found = Some((start.row, 0));
        true
    }

    // ── Keyboard and selection ──────────────────────────────────────────────

    /// The widget that holds the keyboard for the document.
    #[must_use]
    pub fn focus_id(&self) -> Id {
        self.page.focus_id()
    }

    /// Gives the document the keyboard, at the first thing Tab reaches or, not
    /// `forward`, at the last one. Returns `false`, and does nothing, when
    /// there is nothing to reach.
    pub fn enter(&mut self, ctx: &egui::Context, forward: bool) -> bool {
        self.page.focus = None;
        let Some(target) = self.page.step_focus(self.rows.flow(), forward) else {
            return false;
        };
        ctx.memory_mut(|memory| memory.request_focus(self.page.focus_id()));
        self.page.focus = Some(target);
        self.page.reveal = Some((target, 0));
        self.page.keyboard_nav = true;
        self.page.pointer_focus = false;
        true
    }

    /// Selects all the text.
    pub fn select_all(&mut self) {
        self.page.select_all(self.rows.flow());
    }

    pub fn clear_selection(&mut self) {
        self.page.selection = None;
    }

    /// The selected text, if any, as copying gives it.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        self.page.selected_text(self.rows.flow())
    }

    // ── Text that was added ─────────────────────────────────────────────────

    fn advance(&mut self, ui: &Ui) {
        self.take_parsed();
        let growing = self.page.growing.get_or_insert_default();
        self.coloring.poll(self.rows.flow(), growing);
        let Some(stream) = &mut self.stream else {
            return;
        };
        if stream.pending().is_empty() {
            return;
        }
        let frame = ui.ctx().cumulative_frame_nr();
        if self.frame == Some(frame) {
            ui.ctx().request_repaint();
            return;
        }
        let weight = stream.weight();
        if weight <= PARSE_HERE {
            let mut fits = false;
            spent(ui, |spent| {
                fits = spent.parsed == 0 || spent.parsed + weight <= PARSE_FRAME;
                if fits {
                    spent.parsed += weight;
                }
            });
            if !fits {
                ui.ctx().request_repaint();
                return;
            }
            self.frame = Some(frame);
            if let Some(change) = stream.update() {
                self.build(change, None);
            }
            return;
        }
        if let Some(wait) = self
            .next
            .and_then(|next| next.checked_duration_since(Instant::now()))
            .filter(|wait| !wait.is_zero())
        {
            ui.ctx().request_repaint_after(wait);
            return;
        }
        self.frame = Some(frame);
        self.start();
    }

    /// Lets a worker parse the text.
    fn start(&mut self) {
        let waiting = Arc::new(Mutex::new(self.stream.take()));
        let (sender, result) = mpsc::channel();
        let taken = Arc::clone(&waiting);
        let wake = crate::wake::ambient();
        let started = Pool::submit(&PARSER_POOL, self.serial, move || {
            let began = Instant::now();
            let stream = taken.lock().unwrap_or_else(PoisonError::into_inner).take();
            let Some(mut stream) = stream else { return };
            // A panic while the rows are built drops `sender`.
            let change = stream.update();
            let rows = change
                .filter(|change| new_text(&stream, *change) > BUILD_HERE)
                .map(|_| {
                    let mut rows = Growing::default();
                    rows.update(&stream, 0);
                    rows
                });
            // The document may be gone already.
            drop(sender.send(Parsed {
                stream,
                change,
                rows,
                took: began.elapsed(),
            }));
            wake.wake_paced(ACTIVE_REPAINT_INTERVAL);
        });
        self.job = Some(Job { result, waiting });
        if !started {
            // There is no thread: the text waits for the next frame.
            self.take_back();
            self.next = Some(Instant::now() + Duration::from_secs(1));
        }
    }

    /// Ends the job and takes the text back when no worker took it.
    fn take_back(&mut self) {
        let Some(job) = self.job.take() else { return };
        let mut waiting = job.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        match waiting.take() {
            Some(mut stream) => {
                stream.push(&std::mem::take(&mut self.added));
                self.stream = Some(stream);
            }
            None => self.failed = true,
        }
    }

    fn take_parsed(&mut self) {
        let Some(job) = &self.job else { return };
        match job.result.try_recv() {
            Ok(mut parsed) => {
                self.job = None;
                parsed.stream.push(&std::mem::take(&mut self.added));
                self.stream = Some(parsed.stream);
                self.next = Some(Instant::now() + parsed.took);
                if let Some(change) = parsed.change {
                    self.build(change, parsed.rows);
                }
            }
            Err(TryRecvError::Disconnected) => self.take_back(),
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Builds the rows of what is new, or takes `rows`, which are all of them.
    fn build(&mut self, change: Change, rows: Option<Growing>) {
        let Some(stream) = &self.stream else { return };
        let mark = self.rows.mark(change.from);
        let codes = mark.codes;
        let before = mark.rows;
        let end = self.page.end(self.rows.flow(), mark);
        match rows {
            Some(rows) => {
                self.built += rows.flow().rows.len();
                let old = std::mem::replace(&mut self.rows, rows);
                if self.bytes > DROP_HERE {
                    retire(old);
                }
            }
            None => {
                self.rows.update(stream, change.from);
                self.built += self.rows.flow().rows.len() - before;
            }
        }
        let flow = self.rows.flow();
        self.page.grow(flow, &end);
        let growing = self.page.growing.get_or_insert_default();
        self.coloring.grown(flow, codes, growing);
        if let Some(name) = self.anchor.take() {
            self.go_to(&name);
        }
    }

    /// Scrolls to what fragment `name` names.
    fn go_to(&mut self, name: &str) {
        let Some(stream) = &self.stream else {
            self.anchor = Some(name.to_owned());
            return;
        };
        let flow = self.rows.flow();
        if let Some(row) = stream
            .anchor_leaf(name)
            .and_then(|leaf| flow.leaf_row(leaf))
        {
            self.page.scroll_to_row(flow, row);
        }
    }

    // ── A frame ─────────────────────────────────────────────────────────────

    /// Takes the text that was added and lays out, `width` wide, what is
    /// `visible`: the part on screen, from the top of the document as it was
    /// last laid out. It may be none of it, or reach over its ends. Call it
    /// before [`Self::paint`] in every frame that shows the document; more than
    /// once is fine.
    pub fn lay_out(&mut self, ui: &mut Ui, width: f32, visible: Rangef) -> Extent {
        let frame = ui.ctx().cumulative_frame_nr();
        if self.laid != Some(frame) {
            self.laid = Some(frame);
            self.page.stats = RenderStats::default();
        }
        self.advance(ui);
        self.placed.clear();
        self.width = width.max(1.0);
        let offset = f64::from(visible.min.max(0.0));
        self.top = offset;
        let flow = self.rows.flow();
        if flow.rows.is_empty() {
            // Nothing of it is known yet.
            let waits = self.bytes > 0 && self.is_busy();
            let height = if waits { self.guess() } else { 0.0 };
            return Extent { height, shift: 0.0 };
        }
        let height = visible.max - visible.min.max(0.0);
        let shown = height > 0.0 && offset < self.page.heights.total().max(1.0);
        let known = self.page.heights.extents.len() == flow.rows.len();
        let top = (shown && offset > 0.0 && known).then(|| {
            let row = self.page.heights.row_at(offset);
            (row as u32, (self.page.heights.top(row) - offset) as f32)
        });
        self.page.prepare(ui, flow, self.width, top);
        if !shown {
            self.page.jump = None;
        } else {
            let view = View {
                offset,
                height,
                above: 0.0,
                below: None,
            };
            let given = FRAME_TEXT.saturating_sub(spent(ui, |_| {}).laid);
            let mut left = given;
            let (placed, top) = self.page.place_rows(ui, flow, self.width, &view, &mut left);
            spent(ui, |spent| spent.laid += given - left);
            let mains = placed.iter().map(|placed| placed.main);
            self.page.laid_rows.extend(mains);
            self.placed = placed;
            self.top = top.unwrap_or(offset);
        }
        Extent {
            height: self.page.heights.total() as f32,
            shift: (self.top - offset) as f32,
        }
    }

    /// About how tall the text is.
    fn guess(&self) -> f32 {
        let characters = (self.width / (BODY_SIZE * 0.5)).max(1.0);
        (self.bytes as f32 / characters).ceil() * self.page.look.line_height(1.0)
    }

    /// Paints what was laid out, with the top left corner of the document at
    /// `origin`, inside the clip rectangle of `ui`, and handles the pointer and
    /// the keyboard. Text goes on top of what is there, which has to be
    /// [`theme::BG_CARD`] or as dark for the colors of code to be readable.
    pub fn paint(&mut self, ui: &mut Ui, origin: Pos2, params: &RenderedParams) -> DocumentOutput {
        let mut output = RenderedOutput::default();
        let mut left = None;
        let page = &mut self.page;
        let flow = self.rows.flow();
        let clip = ui.clip_rect();
        let size = egui::vec2(self.width, page.heights.total() as f32);
        let outer = Rect::from_min_size(origin, size).intersect(clip);
        page.age_copied();
        let focus_id = page.focus_id();
        let surface = ui.interact(outer, focus_id, Sense::click_and_drag());
        surface.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Document, true, "Text"));
        let pressed = ui.input(|input| input.pointer.any_pressed()) && surface.contains_pointer();
        if pressed && params.interactive {
            ui.memory_mut(|memory| memory.request_focus(focus_id));
            page.pointer_focus = true;
            page.keyboard_nav = false;
        }
        page.note_press(ui, surface.contains_pointer() && params.interactive);
        let popup_id = focus_id.with("made-rendered-menu");
        let menu_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        if menu_open && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            egui::Popup::close_id(ui.ctx(), popup_id);
        }
        let focused = ui.memory(|memory| memory.has_focus(focus_id));
        if focused {
            // While something over it owns the keyboard, focus is not held here.
            let held = params.interactive && !menu_open;
            let filter = EventFilter {
                horizontal_arrows: false,
                vertical_arrows: false,
                tab: held,
                escape: params.interactive,
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(focus_id, filter));
        } else {
            page.focus = None;
            page.keyboard_nav = false;
            page.pointer_focus = false;
        }
        page.begin();
        if focused && params.interactive && !menu_open {
            left = page.keyboard(ui, flow, &mut output);
        }
        let area = Area {
            left: origin.x,
            top: (f64::from(origin.y) + self.top) as f32,
            width: self.width,
        };
        let placed = std::mem::take(&mut self.placed);
        page.paint_rows(ui, flow, &placed, area);
        page.hits = std::mem::take(&mut page.next_hits);
        self.coloring.start(flow, &page.highlight_wanted);
        if focused && !page.pointer_focus && page.focus.is_none() {
            theme::paint_inside_focus_ring(ui.painter(), outer, egui::CornerRadius::ZERO);
        }
        let mut selecting = None;
        if params.interactive {
            page.context_menu(ui, &surface, flow);
            selecting = page.pointer(ui, clip, surface);
        }
        if let Some(target) = page.activation.take().filter(|_| params.interactive) {
            let name = std::cell::RefCell::new(None);
            page.activate(flow, target, &mut output, &|fragment| {
                *name.borrow_mut() = Some(fragment.to_owned());
                None
            });
            if let Some(name) = name.into_inner() {
                self.go_to(&name);
            }
            ui.ctx().request_repaint();
        }
        if let Some(text) = self.page.pending_copy.take() {
            ui.ctx().copy_text(text);
        }
        DocumentOutput {
            link: output.link,
            raw: output.raw,
            escape: output.escape,
            reveal: self.reveal(ui, origin, clip),
            selecting,
            left,
        }
    }

    /// What the owner has to bring on screen.
    fn reveal(&mut self, ui: &Ui, origin: Pos2, clip: Rect) -> Option<Reveal> {
        let page = &mut self.page;
        let flow = self.rows.flow();
        // Rows above it may be less tall than estimated: it is at the top of
        // the screen in the next frame all the same, as rows are laid out from
        // there.
        if let Some(Jump::Row(row)) = page.jump.take() {
            page.reveal = None;
            let top = page.heights.top(row as usize) as f32;
            let extent = page.heights.extents.get(row as usize)?;
            return Some(Reveal {
                range: Rangef::new(top, top + extent),
                to_top: true,
            });
        }
        if let Some((row, tries)) = self.found.take() {
            let top = page.heights.top(row as usize) as f32;
            let extent = page.heights.extents.get(row as usize)?;
            if tries < REVEAL_TRIES {
                self.found = Some((row, tries + 1));
                ui.ctx().request_repaint();
            }
            return Some(Reveal {
                range: Rangef::new(top - REVEAL_MARGIN, top + extent + REVEAL_MARGIN),
                to_top: false,
            });
        }
        let (target, tries) = page.reveal.take()?;
        // The hits of this frame.
        let hits = page.hits.iter().filter(|hit| hit.target == target);
        let rect = hits.map(|hit| hit.rect).reduce(Rect::union);
        let column = Rect::from_min_size(origin, egui::vec2(self.width, 0.0));
        page.reveal_sideways(flow, target, rect, column);
        let range = match rect {
            Some(rect) if rect.top() >= clip.top() && rect.bottom() <= clip.bottom() => {
                ui.ctx().request_repaint();
                return None;
            }
            Some(rect) => Rangef::new(rect.top() - origin.y, rect.bottom() - origin.y),
            None => {
                let row = flow.targets.get(target as usize)?.row as usize;
                let top = page.heights.top(row) as f32;
                Rangef::new(top, top + page.heights.extents.get(row)?)
            }
        };
        if tries < REVEAL_TRIES {
            page.reveal = Some((target, tries + 1));
        }
        ui.ctx().request_repaint();
        Some(Reveal {
            range: Rangef::new(range.min - REVEAL_MARGIN, range.max + REVEAL_MARGIN),
            to_top: false,
        })
    }
}

/// Text of the parts that `change` made.
fn new_text(stream: &MarkdownStream, change: Change) -> usize {
    let start = stream.parts().get(change.from);
    stream.text().len() - start.map_or(0, |part| part.source().start)
}
