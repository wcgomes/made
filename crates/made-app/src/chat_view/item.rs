//! One item of a conversation: its line, what opens below it, and what always
//! shows.
//!
//! An item is a stack of [`Part`]s that is built when the item comes near the
//! visible part and dropped when it is far. While text only grows, its parts
//! grow with it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Id, Key, Pos2, Rangef, Rect, Sense, Shape, Stroke,
    StrokeKind, Ui,
};
use made_chat::{
    Conversation, Diff, Image, ImageSource, Item, ItemKind, ItemState, NoticeKind, Output,
    QuestionRecord, StepState, TaskId, TaskKind, TaskState, ToolUse, Written,
};
use made_explorer::markup::links::{
    classify, drive_path, FileRef, LinkTarget, PathBase, TargetKind,
};

use super::block::{self, Made};
use super::changes::{self, Changed};
use super::code::{self, Piece};
use super::escape::{one_line, path, plain, printed, readable, reveal, Ink, Printed, Shown};
use super::files::{files_of, images_of, FileLook, Files, Thing};
use super::images::{Images, Look};
use super::kit::{self, Button, Kind, Notice};
use super::numbered;
use super::text_block::{Style, TextBlock};
use super::words::{self, Phrase};
use super::{ChatIntent, TEXT_INTERVAL};
use crate::browser::{page_kind, PageKind};
use crate::diff_view::CellKind;
use crate::explorer_view::ensure_preview_contrast;
use crate::rendered_view::document::{Document, DocumentOutput};
use crate::rendered_view::{LinkActivation, RenderedParams};
use crate::theme::{self, paint_line_icon, LineIcon};

pub(super) const HEAD: f32 = 26.0;
/// Where the words of a line begin, and with them what opens below it.
pub(super) const INDENT: f32 = 25.0;
const PAD: egui::Vec2 = egui::vec2(13.0, 11.0);
const BUBBLE: Color32 = Color32::from_rgb(0x24, 0x2A, 0x33);
const BUBBLE_PAD: egui::Vec2 = egui::vec2(15.0, 10.0);
const BUBBLE_WIDTH: f32 = 540.0;
/// Controls this far outside of the screen can be reached with Tab.
pub(super) const REACH: f32 = 160.0;
/// Lines of an error that show without opening the call.
const ERROR_LINES: usize = 6;
/// Largest place of an image.
const IMAGE: egui::Vec2 = egui::vec2(480.0, 320.0);
/// The same for one that the user sent, and for one beside another.
const IMAGE_SENT: egui::Vec2 = egui::vec2(190.0, 150.0);
const IMAGE_BESIDE: f32 = 244.0;
/// And for one below a closed block.
const IMAGE_SMALL: egui::Vec2 = egui::vec2(168.0, 110.0);
/// The control for those that do not show there, and the room between them.
const MORE: f32 = 56.0;
const SMALL_GAP: f32 = 10.0;
const CAPTION: f32 = 26.0;
/// Lines of a card in the conversation.
const CARD_LINE: f32 = 62.0;
/// Widest card of a file that the user sent.
const PAGE_SENT: f32 = 420.0;
/// Side of the control that copies an answer.
const COPY: f32 = 26.0;
/// The size of the text that says when a message was.
const WHEN: f32 = 12.0;
/// Its middle, below the end of the message.
const WHEN_BELOW: f32 = 8.0;
const IMAGE_WAITING: egui::Vec2 = egui::vec2(180.0, 96.0);
/// Text of a change that is compared in the frame; more goes to a thread.
const COMPARE_HERE: usize = 48 * 1024;
/// How often an output that lost its middle is read again while it grows.
const CUT_OUTPUT: f64 = 0.25;
const ROW: f32 = 24.0;
const STEP: f32 = 37.0;
const STEPS_TOP: f32 = 60.0;

/// What the parts of a frame share.
pub(super) struct Cx<'a> {
    pub(super) ctx: &'a egui::Context,
    /// Color of the mark of a call at work.
    pub(super) busy: Color32,
    pub(super) conversation: &'a Conversation,
    pub(super) folder: &'a Path,
    pub(super) browser: bool,
    /// What the agent calls an image, before its number.
    pub(super) form: &'static str,
    pub(super) mark: Option<crate::integrations::Mark>,
    pub(super) images: &'a mut Images,
    pub(super) files: &'a mut Files,
    pub(super) pages: &'a mut HashMap<PathBuf, &'static str>,
    pub(super) intents: &'a mut Vec<ChatIntent>,
    /// Tells the views of a window apart.
    pub(super) serial: u64,
    pub(super) now: f64,
    pub(super) active: bool,
    /// Why nothing reaches the agent now.
    pub(super) away: Option<&'a str>,
    /// New text may be drawn in this frame.
    pub(super) feed: bool,
    /// Some was, or waits for its turn.
    pub(super) fed: bool,
    pub(super) unfed: bool,
    /// What Tab reached before, in order.
    pub(super) stops: Vec<Stop>,
    /// Boxes that scroll by themselves.
    pub(super) boxes: Vec<Rect>,
    /// The part whose text is selected.
    pub(super) owner: Option<Id>,
    /// The height of the visible part.
    pub(super) screen: f32,
    /// The end of the corner of the view that belongs to the tab, and how
    /// wide that is.
    pub(super) corner: f32,
    pub(super) corner_width: f32,
    /// What lies over the conversation.
    pub(super) covered: Option<Rect>,
    /// The artifacts have a place on screen to go to.
    pub(super) places: bool,
    /// When the item that is painted was sent or finished, while it is
    /// pointed at.
    pub(super) when: Option<String>,
    /// What to bring on screen of the item that is painted.
    pub(super) seek: Option<Target>,
    /// Where that was.
    pub(super) sought: Option<Rect>,
    /// A task to show instead of the conversation.
    pub(super) follow: Option<TaskId>,
    /// The block below which this is painted opens.
    pub(super) unfold: bool,
    /// What a text in the message field asked for instead of a message.
    pub(super) wants: Option<super::rewind::Wants>,
    /// Something to say about a link that does not open.
    pub(super) note: Option<String>,
    /// How far the selection reaches out of the screen.
    pub(super) selecting: Option<f32>,
    /// Brings this range of the screen into view, to its top when asked.
    pub(super) reveal: Option<(Rangef, bool)>,
}

/// Something to bring on screen in an item.
#[derive(Clone)]
pub(super) enum Target {
    Thing(Thing),
    /// The place number `nth` of these words, which are in small letters.
    Words {
        words: String,
        nth: usize,
    },
}

/// A place of the Tab order.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Stop(pub(super) Id);

impl Cx<'_> {
    /// The image, or few pixels of it for a place among many. One of a file is
    /// read again when that changed.
    pub(super) fn image(&mut self, source: &ImageSource, small: bool) -> Look {
        if let ImageSource::File(path) = source {
            let found = self.files.look(path, self.now);
            if found != FileLook::Waiting {
                self.images.follow(path, found);
            }
        }
        if small {
            self.images.look_small(self.ctx, source)
        } else {
            self.images.look(self.ctx, source)
        }
    }

    fn may_feed(&mut self) -> bool {
        self.unfed |= !self.feed;
        self.fed |= self.feed;
        self.feed
    }

    pub(super) fn stop(&mut self, id: Id) {
        self.stops.push(Stop(id));
    }
}

/// How tall something is, and how far what is on screen moved in it.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Extent {
    pub(super) height: f32,
    pub(super) shift: f32,
}

/// Markdown that may still grow.
pub(super) struct Doc {
    pub(super) document: Document,
    fed: usize,
    /// The text as it is, when it could not be laid out as a document.
    plain: Option<TextBlock>,
    /// Length of the text whose images were looked for.
    searched: usize,
}

impl Doc {
    fn new() -> Self {
        Self {
            document: Document::new(),
            fed: 0,
            plain: None,
            searched: 0,
        }
    }

    pub(super) fn of(text: &str) -> Self {
        let mut doc = Self::new();
        doc.take(text);
        doc
    }

    fn feed(&mut self, text: &str, cx: &mut Cx<'_>) {
        let failed = self.document.has_failed() && self.plain.is_none();
        if (text.len() != self.fed && cx.may_feed()) || failed {
            self.take(text);
        }
    }

    fn take(&mut self, text: &str) {
        if text.len() < self.fed || !text.is_char_boundary(self.fed) {
            *self = Self::new();
        }
        if self.document.has_failed() {
            let style = Style::reading(theme::TEXT_SECONDARY);
            self.plain = Some(TextBlock::of(style, &readable(text)));
        } else {
            self.document.append(&text[self.fed..]);
        }
        self.fed = text.len();
    }

    pub(super) fn lay_out(&mut self, ui: &mut Ui, width: f32, visible: Rangef) -> Extent {
        if let Some(plain) = &mut self.plain {
            return Extent {
                height: plain.lay_out(ui, width) + PLAIN_NOTE,
                shift: 0.0,
            };
        }
        let extent = self.document.lay_out(ui, width, visible);
        Extent {
            height: extent.height,
            shift: extent.shift,
        }
    }

    /// Paints it. `seen` tells whether any of it is near the screen.
    pub(super) fn paint(&mut self, ui: &mut Ui, at: Pos2, id: Id, seen: bool, cx: &mut Cx<'_>) {
        if let Some(plain) = &mut self.plain {
            if seen {
                let font = crate::render::document_font(12.0, false, false);
                let words = "This text could not be laid out and shows as it is.";
                let color = theme::TEXT_TERTIARY;
                ui.painter()
                    .text(at, egui::Align2::LEFT_TOP, words, font, color);
                paint_block(ui, plain, at + egui::vec2(0.0, PLAIN_NOTE), id, cx);
            }
            return;
        }
        let focus = self.document.focus_id();
        let held = ui.memory(|memory| memory.has_focus(focus));
        // While it is held, a drag or the keyboard may bring it back.
        if !seen && !held {
            return;
        }
        let before = cx.stops.last().copied();
        cx.stop(focus);
        let params = RenderedParams {
            interactive: cx.active,
        };
        let output = self.document.paint(ui, at, &params);
        if let Some(forward) = output.left {
            pass_focus(ui, forward, before);
        }
        if !keep_selection(ui, id, focus, cx) {
            self.document.clear_selection();
        }
        take_output(output, at.y, cx);
    }
}

const PLAIN_NOTE: f32 = 22.0;

enum Content {
    Doc(Box<Doc>),
    Block(TextBlock),
    /// The end of what a failed command said, while the call is closed.
    Tail(TextBlock),
    /// A message of the user, as wide as its text.
    Bubble(TextBlock),
    /// Lines of code in it.
    BubbleCode(TextBlock),
    /// Lines on a dark ground, in a box that scrolls when they are many.
    Lines {
        block: TextBlock,
        name: &'static str,
        /// Stays at its end while it grows.
        follow: bool,
    },
    Images {
        images: Vec<Image>,
        /// At the right, as what the user says.
        right: bool,
    },
    /// The newest images of a closed block, small, and how many more it has.
    Few {
        images: Vec<Image>,
        more: usize,
    },
    /// Words of the interface.
    Label(String, Color32),
    /// The words after what was cut off.
    Ending(&'static str, Color32),
    /// A line between two parts of the conversation.
    Rule(String),
    File {
        path: PathBuf,
        name: String,
        counts: Option<(usize, usize)>,
        note: &'static str,
    },
    /// A page or another file for the browser.
    Page {
        path: PathBuf,
        kind: PageKind,
        /// At the right, as what the user says.
        right: bool,
    },
    /// The control that copies the answer above it.
    CopyAnswer,
    Follow(TaskId),
    Steps(Vec<(StepState, String)>),
    /// What was asked, and what the user chose.
    Answered(Vec<(String, Vec<(bool, String)>)>),
    Told {
        icon: LineIcon,
        tone: Color32,
        /// Said before the words to who does not see the mark.
        kind: &'static str,
        title: String,
        text: Option<TextBlock>,
    },
    /// A subagent that the agent waited for.
    Agent(TaskId),
    Comparing(Receiver<Changed>),
}

struct Part {
    content: Content,
    gap: f32,
    indent: f32,
    /// Below the top of the item, and its height, as last laid out.
    top: f32,
    height: f32,
    known: bool,
    hidden: bool,
    /// The same change with the colors of its code.
    colored: Option<Receiver<Changed>>,
}

fn part(content: Content, gap: f32, indent: f32) -> Part {
    Part {
        content,
        gap,
        indent,
        top: 0.0,
        height: 0.0,
        known: false,
        hidden: false,
        colored: None,
    }
}

fn label(words: impl Into<String>, color: Color32) -> Content {
    Content::Label(words.into(), color)
}

/// The line of an item that opens.
struct Head {
    words: Phrase,
    /// Shows that it opens, also while nobody points at it.
    chevron: bool,
    /// Its steps are all done.
    steps: bool,
    state: ItemState,
    /// Lines added and removed by it.
    counts: Option<(usize, usize)>,
    /// The last line of what a running command says.
    last: String,
}

/// The laid out form of an item.
pub(super) struct Body {
    revision: u64,
    state: ItemState,
    /// Bytes of output that the parts know.
    output: usize,
    /// When an output was last read.
    read: f64,
    head: Option<Head>,
    fold: Vec<Part>,
    /// The fold is built.
    folded: bool,
    rest: Vec<Part>,
    can_open: bool,
    /// The files that the text names are among the parts.
    filed: bool,
    /// The subagent that is shown in place of the call that started it.
    agent: Option<TaskId>,
    fold_height: f32,
    /// How far the fold is open.
    open: f32,
    width: f32,
}

fn output_len(item: &Item) -> usize {
    match &item.kind {
        ItemKind::Tool(tool) => tool.output.len() + tool.output.dropped(),
        _ => 0,
    }
}

/// About how tall an item is that was never laid out, from its size alone.
pub(super) fn estimate(item: &Item, width: f32) -> f32 {
    let lines = |bytes: usize, size: f32, row: f32| {
        let characters = (width / (size * 0.52)).max(1.0);
        (bytes as f32 / characters).ceil().max(1.0) * row
    };
    match &item.kind {
        ItemKind::User(user) => lines(user.text.len(), 15.0, 23.0) + 2.0 * BUBBLE_PAD.y,
        ItemKind::Answer(answer) => lines(answer.text.len(), 15.0, 24.0),
        ItemKind::Thinking(_) | ItemKind::Unknown(_) => HEAD,
        ItemKind::Tool(tool) => HEAD + if tool.error.is_some() { 22.0 } else { 0.0 },
        ItemKind::Plan(plan) if plan.text.is_empty() => HEAD,
        ItemKind::Plan(plan) => {
            lines(plan.text.len(), 15.0, 24.0) + plan.steps.len() as f32 * STEP + STEPS_TOP
        }
        ItemKind::Question(record) if is_open_question(record, item.state) => 0.0,
        ItemKind::Question(record) => record.questions.len() as f32 * 60.0,
        ItemKind::Notice(notice) => lines(notice.text.len(), 12.5, 18.0),
    }
}

/// Whether it is a question without a reply so far: its card stands over the
/// message field, and the conversation shows it once that is decided.
fn is_open_question(record: &QuestionRecord, state: ItemState) -> bool {
    state == ItemState::Running && record.replies.is_empty() && !record.skipped
}

/// Room above `item`, after the one before it.
pub(super) fn gap(before: Option<&Item>, item: &Item) -> f32 {
    let line = |item: &Item| matches!(item.kind, ItemKind::Tool(_) | ItemKind::Thinking(_));
    match before {
        None => 0.0,
        Some(_) if matches!(&item.kind, ItemKind::Question(asked) if is_open_question(asked, item.state)) => {
            0.0
        }
        Some(_) if matches!(item.kind, ItemKind::User(_)) => 28.0,
        Some(before) if matches!(before.kind, ItemKind::User(_)) => 20.0,
        Some(before) if line(before) && line(item) => 3.0,
        Some(before) if line(before) || line(item) => 13.0,
        Some(_) => 16.0,
    }
}

/// The subagent to show in place of the call that started it: one that the
/// agent waits for, or one that is done. One at work in the background stands
/// above the message field.
fn agent_of(item: &Item, conversation: &Conversation) -> Option<TaskId> {
    let ItemKind::Tool(tool) = &item.kind else {
        return None;
    };
    let id = tool.task.as_ref()?;
    let task = conversation.task(id)?;
    let here = !task.background || task.state != TaskState::Running;
    (task.kind == TaskKind::Subagent && here).then(|| id.clone())
}

pub(super) fn part_id(serial: u64, item: &str, place: &str, index: usize) -> Id {
    Id::unique(("made-chat-part", serial, item, place, index))
}

impl Body {
    pub(super) fn new(item: &Item, cx: &mut Cx<'_>) -> Self {
        let mut body = Self {
            revision: item.revision(),
            state: item.state,
            output: output_len(item),
            read: cx.now,
            head: None,
            fold: Vec::new(),
            folded: false,
            rest: Vec::new(),
            can_open: false,
            filed: false,
            agent: agent_of(item, cx.conversation),
            fold_height: 0.0,
            open: 0.0,
            width: 0.0,
        };
        body.build(item, cx);
        body
    }

    /// Takes what changed in the item since the last frame.
    fn update(&mut self, item: &Item, cx: &mut Cx<'_>) {
        let agent = agent_of(item, cx.conversation);
        if agent != self.agent {
            self.agent = agent;
            self.folded = false;
            self.build(item, cx);
        }
        if self.revision != item.revision() {
            if cx.may_feed() {
                self.revision = item.revision();
                self.state = item.state;
                self.output = output_len(item);
                self.folded = false;
                self.build(item, cx);
            }
            return;
        }
        if self.state != item.state {
            self.state = item.state;
            if matches!(item.kind, ItemKind::Tool(_) | ItemKind::Question(_)) {
                // Its end decides about the cards and the output below it, and
                // a question shows only then.
                self.build(item, cx);
            } else {
                // Only words about the item change: what is laid out stays.
                self.head = head(item, cx);
                self.set_ending(item);
            }
        }
        match &item.kind {
            ItemKind::Answer(made_chat::AnswerText { text, .. })
            | ItemKind::Plan(made_chat::Plan { text, .. }) => {
                for part in &mut self.rest {
                    if let Content::Doc(doc) = &mut part.content {
                        doc.feed(text, cx);
                    }
                }
            }
            ItemKind::Thinking(thinking) => {
                self.can_open = !thinking.text.trim().is_empty();
                for part in &mut self.fold {
                    if let Content::Doc(doc) = &mut part.content {
                        doc.feed(&thinking.text, cx);
                    }
                }
            }
            ItemKind::Tool(tool) if output_len(item) != self.output => {
                if tool.output.dropped() > 0 && cx.now - self.read < CUT_OUTPUT {
                    cx.unfed = true;
                } else if cx.may_feed() {
                    self.output = output_len(item);
                    self.read = cx.now;
                    self.head = head(item, cx);
                    self.grow_output(&tool.output);
                }
            }
            _ => {}
        }
    }

    fn grow_output(&mut self, output: &Output) {
        let mut known = false;
        for part in &mut self.fold {
            if let Content::Lines {
                block,
                name: "Output",
                ..
            } = &mut part.content
            {
                fill_output(block, output);
                known = true;
            }
        }
        // The first output of a call that is open.
        self.folded &= known;
    }

    /// The words after an answer that was cut off.
    fn set_ending(&mut self, item: &Item) {
        self.rest
            .retain(|part| !matches!(part.content, Content::Ending(..)));
        let words = match (&item.kind, item.state) {
            (ItemKind::Tool(_) | ItemKind::Thinking(_), _) => None,
            // The marks of its steps tell it.
            (ItemKind::Plan(plan), ItemState::Interrupted) if plan.text.is_empty() => None,
            (_, ItemState::Interrupted) => Some(("Interrupted", theme::TEXT_TERTIARY)),
            (_, ItemState::Failed) => Some(("Failed", theme::ERROR)),
            (ItemKind::Plan(_), ItemState::Refused) => Some(("Not approved", theme::TEXT_TERTIARY)),
            _ => None,
        };
        if let Some((words, color)) = words {
            self.rest
                .push(part(Content::Ending(words, color), 4.0, 0.0));
        }
    }

    fn build(&mut self, item: &Item, cx: &mut Cx<'_>) {
        self.head = head(item, cx);
        self.can_open = matches!(item.kind, ItemKind::Tool(_));
        self.filed = false;
        self.rest.clear();
        if let Some(task) = &self.agent {
            let card = part(Content::Agent(task.clone()), 3.0, 0.0);
            self.rest.push(card);
            self.head = None;
            self.can_open = false;
        }
        match &item.kind {
            ItemKind::User(user) => {
                self.add_images(&user.images, true);
                for mention in &user.mentions {
                    let kind = page_kind(&mention.path).filter(|kind| *kind != PageKind::Page);
                    if let Some(kind) = kind.filter(|_| !mention.folder) {
                        self.add_page(cx.folder.join(mention.path.as_path()), kind, true);
                    }
                }
                let text = user_words(user, cx.conversation);
                for piece in code::pieces(&text) {
                    let content = match piece {
                        Piece::Words(words, code) => {
                            let style = Style::reading(theme::TEXT_PRIMARY);
                            let mut block = TextBlock::of(style, &words);
                            block.set_code(code);
                            if !user.images.is_empty() {
                                block.set_labels(numbered::labels(&words, cx.form));
                            }
                            Content::Bubble(block)
                        }
                        Piece::Lines(lines) => {
                            Content::BubbleCode(TextBlock::of(Style::code(), &lines))
                        }
                    };
                    let gap = if self.rest.is_empty() { 0.0 } else { 7.0 };
                    self.rest.push(part(content, gap, 0.0));
                }
            }
            ItemKind::Answer(answer) => {
                if !answer.text.is_empty() || answer.images.is_empty() {
                    let doc = Box::new(Doc::of(&answer.text));
                    self.rest.push(part(Content::Doc(doc), 0.0, 0.0));
                }
                self.add_images(&answer.images, false);
            }
            ItemKind::Thinking(thinking) => {
                self.can_open = !thinking.text.trim().is_empty();
            }
            ItemKind::Tool(tool) => {
                if let Some(error) = tool.error.as_ref().filter(|text| !text.trim().is_empty()) {
                    let error = plain(error);
                    let mut lines = error.trim().lines();
                    let mut block = TextBlock::new(Style {
                        color: theme::ERROR,
                        ..Style::code()
                    });
                    for line in lines.by_ref().take(ERROR_LINES) {
                        block.push_line(CellKind::Context, [None, None], &one_line(line, 600));
                    }
                    if lines.next().is_some() {
                        block.push_line(CellKind::Context, [None, None], "…");
                    }
                    self.rest.push(part(boxed(block), 4.0, INDENT));
                } else if item.state == ItemState::Failed && !tool.output.is_empty() {
                    let block = tail_of(&tool.output);
                    self.rest.push(part(Content::Tail(block), 4.0, INDENT));
                }
                self.add_images(&tool.images, false);
                for (path, kind) in block::pages(tool, item.state) {
                    self.add_page(cx.folder.join(path), kind, false);
                }
            }
            ItemKind::Plan(plan) => {
                if !plan.text.is_empty() {
                    let color = theme::TEXT_TERTIARY;
                    self.rest.push(part(label("Plan", color), 0.0, 0.0));
                    let doc = Box::new(Doc::of(&plan.text));
                    self.rest.push(part(Content::Doc(doc), 6.0, 0.0));
                }
                self.can_open = self.head.is_some();
                if !plan.steps.is_empty() && self.head.is_none() {
                    let gap = if plan.text.is_empty() { 0.0 } else { 10.0 };
                    self.rest.push(part(steps(plan), gap, 0.0));
                }
            }
            ItemKind::Question(record) => self.build_question(record, item.state),
            ItemKind::Notice(notice) => self.build_notice(notice),
            ItemKind::Unknown(unknown) => {
                let words = format!("Not shown: {}", one_line(&unknown.name, 120));
                self.rest
                    .push(part(label(words, theme::TEXT_TERTIARY), 0.0, 0.0));
            }
        }
        self.set_ending(item);
    }

    fn build_notice(&mut self, notice: &made_chat::Notice) {
        let text = readable(notice.text.trim());
        let (icon, tone, kind) = match notice.kind {
            NoticeKind::Compaction => {
                let words = if text.is_empty() {
                    "Earlier messages were summarized".to_owned()
                } else {
                    one_line(&text, 200)
                };
                self.rest.push(part(Content::Rule(words), 0.0, 0.0));
                return;
            }
            NoticeKind::Information => {
                let block = TextBlock::of(Style::small(theme::TEXT_TERTIARY), &text);
                self.rest.push(part(Content::Block(block), 0.0, 0.0));
                return;
            }
            NoticeKind::Warning => (LineIcon::Warning, theme::WARNING, "Warning"),
            NoticeKind::Limit => (LineIcon::Clock, theme::WARNING, "Limit"),
            NoticeKind::Error => (LineIcon::Warning, theme::ERROR, "Error"),
        };
        // Its first line is its title while it is one.
        let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
        let short = notice.kind != NoticeKind::Error
            && (rest.trim().is_empty() || first.chars().count() <= 60);
        let (title, rest) = if short {
            (first.trim().to_owned(), rest.trim())
        } else {
            (kind.to_owned(), text.as_str())
        };
        let block = (!rest.is_empty()).then(|| {
            let style = Style {
                font: kit::font(13.0),
                row: 19.0,
                ..Style::small(theme::TEXT_SECONDARY)
            };
            TextBlock::of(style, rest)
        });
        let told = Content::Told {
            icon,
            tone,
            kind,
            title,
            text: block,
        };
        self.rest.push(part(told, 0.0, 0.0));
    }

    fn build_question(&mut self, record: &QuestionRecord, state: ItemState) {
        if is_open_question(record, state) {
            return;
        }
        let mut answered = Vec::new();
        for question in &record.questions {
            let mut replies = record.replies.iter();
            let reply = replies.find(|reply| reply.question == question.id);
            let mut chosen: Vec<(bool, String)> = Vec::new();
            if let Some(reply) = reply {
                let options = question.options.iter();
                chosen.extend(
                    options
                        .filter(|option| reply.selected.contains(&option.id))
                        .map(|option| (true, one_line(&option.label, 300))),
                );
                if let Some(written) = reply.written.as_ref().filter(|text| !text.is_empty()) {
                    let words = if question.written == Written::Secret {
                        "Answered, not shown".to_owned()
                    } else {
                        one_line(written, 600)
                    };
                    chosen.push((true, words));
                }
            }
            if chosen.is_empty() {
                chosen.push((false, "Not answered".to_owned()));
            }
            answered.push((readable(question.text.trim()), chosen));
        }
        if !answered.is_empty() {
            let card = part(Content::Answered(answered), 0.0, 0.0);
            self.rest.push(card);
        }
    }

    fn add_page(&mut self, path: PathBuf, kind: PageKind, right: bool) {
        let page = Content::Page { path, kind, right };
        self.rest.push(part(page, 5.0, 0.0));
    }

    fn add_images(&mut self, images: &[Image], right: bool) {
        if !images.is_empty() {
            let indent = if self.head.is_some() { INDENT } else { 0.0 };
            let images = Content::Images {
                images: images.to_vec(),
                // Below the words of the user, which stand there.
                right,
            };
            self.rest.push(part(images, 8.0, indent));
        }
    }

    /// What opens below the line.
    fn build_fold(&mut self, item: &Item, cx: &Cx<'_>) {
        self.folded = true;
        let mut fold = Vec::new();
        match &item.kind {
            ItemKind::Thinking(thinking) => {
                let mut doc = Box::new(Doc::of(&thinking.text));
                doc.document.make_quiet();
                fold.push(part(Content::Doc(doc), 2.0, INDENT));
            }
            ItemKind::Plan(plan) => fold.push(part(steps(plan), 6.0, 0.0)),
            ItemKind::Tool(tool) => self.build_call(tool, item.state, &mut fold, cx),
            _ => {}
        }
        self.fold = fold;
    }

    fn build_call(
        &self,
        tool: &made_chat::Tool,
        state: ItemState,
        fold: &mut Vec<Part>,
        cx: &Cx<'_>,
    ) {
        if let Some(words) = tool.description.as_ref().filter(|text| !text.is_empty()) {
            let style = Style::small(theme::TEXT_TERTIARY);
            let block = TextBlock::of(style, &readable(words.trim()));
            fold.push(part(Content::Block(block), 2.0, INDENT));
        }
        match &tool.what {
            ToolUse::Command { command, directory } => {
                fold.push(lines("Command", reveal(command)));
                if let Some(directory) = directory.as_ref().filter(|at| at.as_path() != cx.folder) {
                    let words = format!("In {}", path(directory, cx.folder));
                    fold.push(part(label(words, theme::TEXT_TERTIARY), 2.0, INDENT));
                }
            }
            ToolUse::Read(file) => fold.push(file_part(file, None, "", cx.folder)),
            _ => {}
        }
        for change in &tool.changes {
            let counts = changes::counts(&change.diff);
            let note = if counts.is_none() {
                "The agent did not say what changed"
            } else {
                ""
            };
            // The line of the call has them already.
            let counts = counts.filter(|_| tool.changes.len() > 1);
            fold.push(file_part(&change.path, counts, note, cx.folder));
            fold.extend(change_part(&change.diff, &change.path));
        }
        if let Some(input) = tool.input.as_ref().filter(|text| !text.trim().is_empty()) {
            fold.push(lines("Input", reveal(input)));
        }
        if !tool.output.is_empty() {
            let mut block = TextBlock::new(Style::code());
            fill_output(&mut block, &tool.output);
            let content = Content::Lines {
                block,
                name: "Output",
                follow: true,
            };
            fold.push(part(content, 6.0, INDENT));
        }
        let long = |text: &&made_chat::Text| text.trim().lines().count() > ERROR_LINES;
        if let Some(error) = tool.error.as_ref().filter(long) {
            let content = Content::Lines {
                block: TextBlock::of(Style::code(), &plain(error)),
                name: "Error",
                follow: false,
            };
            fold.push(part(content, 6.0, INDENT));
        }
        if let Some(task) = &tool.task {
            if cx.conversation.task(task).is_some() {
                fold.push(part(Content::Follow(task.clone()), 6.0, INDENT));
            }
        }
        if fold.is_empty() {
            let words = if state == ItemState::Running {
                "Nothing to show yet"
            } else {
                "Nothing more to show"
            };
            fold.push(part(label(words, theme::TEXT_TERTIARY), 2.0, INDENT));
        }
    }

    /// Lays out `width` wide what is `visible`, measured from the top of the
    /// item. `open` is how far the fold is open; `last` says that nothing more
    /// follows on what the user said; `brief` leaves out what stands below the
    /// line, as its block tells it.
    pub(super) fn lay_out(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        (width, visible): (f32, Rangef),
        open: f32,
        (last, brief): (bool, bool),
        cx: &mut Cx<'_>,
    ) -> Extent {
        self.update(item, cx);
        if open <= 0.0 {
            self.folded = false;
            self.fold.clear();
        } else if !self.folded {
            self.build_fold(item, cx);
        }
        self.search_images(cx);
        self.search_files(item, cx);
        self.set_copy(item, last);
        let same = (self.width - width).abs() < 0.5;
        self.width = width;
        self.open = open;
        let mut stack = Stack {
            y: if self.head.is_some() { HEAD } else { 0.0 },
            shift: 0.0,
            width,
            same,
            visible,
        };
        let fold_top = stack.y;
        stack.lay_out(&mut self.fold, ui, cx);
        self.fold_height = stack.y - fold_top;
        if !self.fold.is_empty() {
            self.fold_height += 6.0;
        }
        stack.y = fold_top + (self.fold_height * open).round();
        for part in &mut self.rest {
            part.hidden = match part.content {
                // What it shows is in the open call as well.
                Content::Tail(_) => brief || open > 0.0,
                Content::Images { .. } | Content::Page { .. } => brief,
                _ => brief && open <= 0.0,
            };
        }
        stack.lay_out(&mut self.rest, ui, cx);
        if self.head.is_some() && self.rest.iter().any(|part| !part.hidden) {
            stack.y += 6.0;
        }
        Extent {
            height: stack.y,
            shift: stack.shift,
        }
    }

    /// Adds the images that the text of an answer names.
    fn search_images(&mut self, cx: &Cx<'_>) {
        let mut found: Vec<Image> = Vec::new();
        for part in &mut self.rest {
            let Content::Doc(doc) = &mut part.content else {
                continue;
            };
            if doc.searched == doc.fed || doc.document.is_busy() {
                return;
            }
            doc.searched = doc.fed;
            found.extend(images_of(&doc.document, cx.folder));
        }
        if found.is_empty() {
            return;
        }
        let known = self
            .rest
            .iter_mut()
            .find_map(|part| match &mut part.content {
                Content::Images { images, .. } => Some(images),
                _ => None,
            });
        match known {
            Some(images) => {
                for image in found {
                    if !images.iter().any(|known| known.source == image.source) {
                        images.push(image);
                    }
                }
            }
            None => {
                let images = Content::Images {
                    images: found,
                    right: false,
                };
                self.rest.push(part(images, 8.0, 0.0));
            }
        }
    }

    /// Adds the videos, sounds and PDFs that the text of a finished answer
    /// leads to.
    fn search_files(&mut self, item: &Item, cx: &Cx<'_>) {
        let ItemKind::Answer(answer) = &item.kind else {
            return;
        };
        if self.filed || item.state == ItemState::Running {
            return;
        }
        let doc = self.rest.iter().find_map(|part| match &part.content {
            Content::Doc(doc) => Some(doc),
            _ => None,
        });
        let Some(doc) = doc else {
            self.filed = true;
            return;
        };
        if doc.searched != answer.text.len() {
            return;
        }
        self.filed = true;
        for (path, kind) in files_of(&doc.document, cx.folder) {
            if kind != PageKind::Page {
                self.add_page(path, kind, false);
            }
        }
    }

    /// The last answer before the user speaks again has a line of its own for
    /// the control that copies it and for its time. Both show while the answer
    /// is pointed at, and the line is kept so that nothing moves then.
    fn set_copy(&mut self, item: &Item, last: bool) {
        let wanted = last && is_answer(item);
        let is_copy = |part: &Part| matches!(part.content, Content::CopyAnswer);
        let at_end = self.rest.last().is_some_and(is_copy);
        if wanted == at_end && (wanted || !self.rest.iter().any(is_copy)) {
            return;
        }
        self.rest.retain(|part| !is_copy(part));
        if wanted {
            self.rest.push(part(Content::CopyAnswer, 4.0, 0.0));
        }
    }

    /// Finds what is sought among the parts and marks it. Returns where it is,
    /// below the top of the item, when that is known.
    fn seek(&mut self, id: &str, cx: &mut Cx<'_>) -> Option<Rangef> {
        let target = cx.seek.clone()?;
        let mut left = match &target {
            Target::Words { nth, .. } => *nth,
            Target::Thing(_) => 0,
        };
        for (index, part) in self.rest.iter_mut().enumerate() {
            let range = Rangef::new(part.top, part.top + part.height);
            let owner = part_id(cx.serial, id, "rest", index);
            match (&target, &mut part.content) {
                (Target::Thing(Thing::File(path, _)), Content::Page { path: known, .. })
                    if path == known =>
                {
                    return Some(range);
                }
                (Target::Thing(Thing::Image(image)), Content::Images { images, .. }) => {
                    let full = |known: &Image| match (&known.source, &image.source) {
                        (ImageSource::File(known), ImageSource::File(path)) => {
                            cx.folder.join(known.as_path()) == path.as_path()
                        }
                        (known, source) => known == source,
                    };
                    if let Some(at) = images.iter().position(full) {
                        let look = cx.image(&images[at].source, false);
                        // Its place is another one when it is here.
                        if look == Look::Waiting {
                            return None;
                        }
                        let width = self.width - part.indent;
                        let (placed, _) = place_images(images, width, Size::Full, cx);
                        let place = placed[at].1.y_range();
                        return Some(Rangef::new(part.top + place.min, part.top + place.max));
                    }
                }
                (Target::Words { words, .. }, Content::Doc(doc)) if doc.plain.is_none() => {
                    if doc.document.find(words, left) {
                        cx.owner = Some(owner);
                        // The document brings its line on screen by itself.
                        return Some(Rangef::NOTHING);
                    }
                }
                (
                    Target::Words { words, .. },
                    Content::Bubble(block)
                    | Content::BubbleCode(block)
                    | Content::Block(block)
                    | Content::Told {
                        text: Some(block), ..
                    },
                ) => match block.find(words, left) {
                    Ok(place) => {
                        cx.owner = Some(owner);
                        let inset = match &part.content {
                            Content::Bubble(_) | Content::BubbleCode(_) => BUBBLE_PAD.y,
                            Content::Told { .. } => TOLD_TEXT,
                            _ => 0.0,
                        };
                        let top = part.top + inset;
                        return Some(Rangef::new(top + place.min, top + place.max));
                    }
                    Err(count) => left -= count,
                },
                _ => {}
            }
        }
        None
    }

    /// Paints with the top left corner at `origin`. Returns whether the line
    /// was activated.
    pub(super) fn paint(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        origin: Pos2,
        open: bool,
        cx: &mut Cx<'_>,
    ) -> bool {
        let id = item.id.as_str();
        let mut toggled = false;
        if let Some(range) = self.seek(id, cx) {
            let known = range.min <= range.max;
            let top = if known {
                origin.y + range.min
            } else {
                origin.y
            };
            let height = if known { range.span() } else { 0.0 };
            let place =
                Rect::from_min_size(egui::pos2(origin.x, top), egui::vec2(self.width, height));
            cx.sought = Some(place);
            if known {
                cx.reveal = Some((place.y_range(), false));
            }
        }
        let mut top = origin.y;
        if let Some(head) = &self.head {
            let rect = Rect::from_min_size(origin, egui::vec2(self.width, HEAD));
            top += HEAD;
            if near(ui, rect) {
                let line = Line {
                    head,
                    id: part_id(cx.serial, id, "head", 0),
                    can_open: self.can_open,
                    open,
                };
                toggled = line.paint(ui, rect, cx);
            }
        }
        if self.open > 0.0 {
            let shown = Rangef::new(top, top + (self.fold_height * self.open).round());
            let old = ui.clip_rect();
            if self.open < 1.0 {
                let shown = Rect::from_x_y_ranges(Rangef::EVERYTHING, shown);
                ui.set_clip_rect(old.intersect(shown));
            }
            for (index, part) in self.fold.iter_mut().enumerate() {
                let part_id = part_id(cx.serial, id, "fold", index);
                part.paint(ui, origin, self.width, part_id, cx);
            }
            ui.set_clip_rect(old);
        }
        for (index, part) in self.rest.iter_mut().enumerate() {
            let part_id = part_id(cx.serial, id, "rest", index);
            if part.hidden {
                continue;
            }
            part.paint(ui, origin, self.width, part_id, cx);
        }
        if let ItemKind::Answer(answer) = &item.kind {
            let copy = self.rest.iter().find(|part| {
                let part = &part.content;
                matches!(part, Content::CopyAnswer)
            });
            let below = |part: &Part| origin.y + part.top + part.height;
            let end = self.rest.last().map_or(origin.y, below);
            let whole = Rect::from_min_max(origin, egui::pos2(origin.x + self.width, end));
            if is_answer(item) && near(ui, whole) {
                let side = egui::Vec2::splat(COPY);
                let place = match copy {
                    Some(copy) => Rect::from_min_size(origin + egui::vec2(-4.0, copy.top), side),
                    None => {
                        Rect::from_min_size(whole.right_bottom() - egui::vec2(COPY, 12.0), side)
                    }
                };
                let id = part_id(cx.serial, id, "copy", 0);
                if let Some(when) = &cx.when {
                    paint_when(ui, when, place, copy.is_some());
                }
                paint_copy_answer(ui, &answer.text, whole, place, copy.is_some(), id, cx);
            }
        }
        if let (ItemKind::User(_), Some(when)) = (&item.kind, &cx.when) {
            let end = self.rest.last().map_or(0.0, |part| part.top + part.height);
            // In the room before the answer.
            let at = origin + egui::vec2(self.width - 2.0, end + WHEN_BELOW + 2.0);
            kit::text_before(ui, at, when, kit::font(WHEN), theme::TEXT_TERTIARY);
        }
        toggled
    }

    #[cfg(test)]
    pub(super) fn fail_documents(&mut self) {
        for part in &mut self.rest {
            if let Content::Doc(doc) = &mut part.content {
                doc.document.fail();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn documents(&self) -> impl Iterator<Item = &Document> {
        let parts = self.fold.iter().chain(&self.rest);
        parts.filter_map(|part| match &part.content {
            Content::Doc(doc) => Some(&doc.document),
            _ => None,
        })
    }
}

/// What the agent made, below its closed block.
pub(super) struct Kept {
    parts: Vec<Part>,
    pub(super) height: f32,
    width: f32,
}

impl Kept {
    pub(super) fn new(made: Made, folder: &Path) -> Self {
        let mut parts = Vec::new();
        let mut height = 0.0;
        if !made.images.is_empty() {
            height += 8.0 + IMAGE_SMALL.y;
            if made.images.iter().any(|image| image_name(image).is_some()) {
                height += CAPTION;
            }
            let (images, more) = (made.images, made.more);
            parts.push(part(Content::Few { images, more }, 8.0, 0.0));
        }
        for (path, kind) in made.pages {
            height += 8.0 + CARD_LINE;
            let (path, right) = (folder.join(path), false);
            parts.push(part(Content::Page { path, kind, right }, 8.0, 0.0));
        }
        Self {
            parts,
            height,
            width: 0.0,
        }
    }

    pub(super) fn lay_out(
        &mut self,
        ui: &mut Ui,
        (width, visible): (f32, Rangef),
        cx: &mut Cx<'_>,
    ) -> Extent {
        let mut stack = Stack {
            y: 0.0,
            shift: 0.0,
            width,
            same: (self.width - width).abs() < 0.5,
            visible,
        };
        self.width = width;
        stack.lay_out(&mut self.parts, ui, cx);
        self.height = stack.y;
        Extent {
            height: stack.y,
            shift: stack.shift,
        }
    }

    /// Paints below the block that begins with `item`. Returns whether that is
    /// to open.
    pub(super) fn paint(&mut self, ui: &mut Ui, item: &str, origin: Pos2, cx: &mut Cx<'_>) -> bool {
        cx.unfold = false;
        for (index, part) in self.parts.iter_mut().enumerate() {
            let id = part_id(cx.serial, item, "kept", index);
            part.paint(ui, origin, self.width, id, cx);
        }
        cx.unfold
    }
}

struct Stack {
    y: f32,
    shift: f32,
    width: f32,
    /// As wide as last time, so that heights compare.
    same: bool,
    visible: Rangef,
}

impl Stack {
    fn lay_out(&mut self, parts: &mut [Part], ui: &mut Ui, cx: &mut Cx<'_>) {
        for part in parts.iter_mut().filter(|part| !part.hidden) {
            self.y += part.gap;
            let before = (part.known && self.same).then_some(part.height);
            part.top = self.y;
            let seen = Rangef::new(self.visible.min - self.y, self.visible.max - self.y);
            let width = (self.width - part.indent).max(40.0);
            let inner = part.lay_out(ui, width, seen, cx);
            part.height = inner.height;
            part.known = true;
            self.shift += match before {
                // What grew in a part above the screen moves what is on it.
                Some(height) if inner.shift == 0.0 && height <= seen.min => inner.height - height,
                _ => inner.shift,
            };
            self.y += inner.height;
        }
    }
}

/// Where a link of an answer leads. Agents name files from the root of the
/// computer or from the folder that they work in.
pub(super) fn target(file: &FileRef, folder: &Path) -> PathBuf {
    let mut at = match file.base {
        PathBase::Document => folder.to_path_buf(),
        PathBase::Root => PathBuf::from("/"),
    };
    for _ in 0..file.up {
        at.pop();
    }
    at.join(&file.path)
}

/// The file that a link of an answer leads to, and the line in it.
pub(super) fn leads_to(link: &LinkTarget, folder: &Path) -> Option<(PathBuf, Option<u32>)> {
    let (mut path, fragment) = match &link.kind {
        TargetKind::File(file) => (target(file, folder), file.fragment.clone()),
        TargetKind::Other { scheme } => match drive_path(&link.raw) {
            Some(drive) => (PathBuf::from(drive.path), drive.fragment),
            // `main.rs:42` reads like a scheme.
            None => {
                let rest = link.raw.trim().get(scheme.len() + 1..)?;
                let numbers = rest.split(':').all(|part| part.parse::<u32>().is_ok());
                if !scheme.contains('.') || !numbers {
                    return None;
                }
                (folder.join(link.raw.trim()), None)
            }
        },
        _ => return None,
    };
    let line = line_of(&mut path, fragment.as_deref());
    Some((path, line))
}

/// The line that `src/main.rs:42` or `#L42` names, taken off the path.
fn line_of(path: &mut PathBuf, fragment: Option<&str>) -> Option<u32> {
    if let Some(line) = fragment.and_then(|fragment| fragment.strip_prefix('L')) {
        return line.split(['-', 'C']).next()?.parse().ok();
    }
    let name = path.file_name()?.to_str()?.to_owned();
    let mut rest = name.as_str();
    let mut line = None;
    // A line, or a line and a column.
    while let Some((before, number)) = rest.rsplit_once(':') {
        let Ok(number) = number.parse() else { break };
        line = Some(number);
        rest = before;
    }
    if line.is_some() {
        path.set_file_name(rest);
    }
    line
}

fn lines(name: &'static str, shown: Shown) -> Part {
    let content = Content::Lines {
        block: TextBlock::revealed(Style::code(), shown),
        name,
        follow: false,
    };
    part(content, 6.0, INDENT)
}

fn file_part(
    file: &Path,
    counts: Option<(usize, usize)>,
    note: &'static str,
    folder: &Path,
) -> Part {
    let content = Content::File {
        path: folder.join(file),
        name: path(file, folder),
        counts,
        note,
    };
    part(content, 4.0, INDENT)
}

fn steps(plan: &made_chat::Plan) -> Content {
    Content::Steps(steps_of(plan))
}

/// The steps of a plan, as they are shown.
fn steps_of(plan: &made_chat::Plan) -> Vec<(StepState, String)> {
    let steps = plan.steps.iter();
    let steps = steps.map(|step| (step.state, one_line(&step.text, 400)));
    steps.collect()
}

/// Lines that show whole, on a ground of their own.
fn boxed(block: TextBlock) -> Content {
    Content::Lines {
        block,
        name: "Error",
        follow: false,
    }
}

/// The end of an output, with the lines that tell of an error in its color.
fn tail_of(output: &Output) -> TextBlock {
    let text = if output.tail().is_empty() {
        output.head()
    } else {
        output.tail()
    };
    let text = plain(end_of(text));
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let mut block = TextBlock::new(Style {
        color: theme::TEXT_TERTIARY,
        ..Style::code()
    });
    if lines.len() > ERROR_LINES {
        block.push_line(CellKind::Context, [None, None], "…");
    }
    for line in &lines[lines.len().saturating_sub(ERROR_LINES)..] {
        block.push_line(CellKind::Context, [None, None], &one_line(line, 600));
    }
    let of_error = |line: &str| {
        let line = line.trim_start();
        line.starts_with("error") || line.starts_with("Error") || line.contains("FAILED")
    };
    let parts: Vec<_> = block.parts().map(|(_, range)| range).collect();
    // What follows an error tells of it.
    let mut told = false;
    let mut colors = Vec::new();
    for range in parts {
        if of_error(&block.text()[range.clone()]) {
            told = true;
            colors.push((range, theme::ERROR));
        } else if told {
            colors.push((range, theme::TEXT_PRIMARY));
        }
    }
    block.color(colors);
    block
}

fn changed(changed: Changed) -> Content {
    Content::Lines {
        block: changed.block,
        name: "Change",
        follow: false,
    }
}

fn change_part(diff: &Diff, path: &Path) -> Option<Part> {
    let size = match diff {
        Diff::Patch(text) => text.len(),
        Diff::Texts { before, after } => before.len() + after.len(),
        Diff::Unknown => return None,
    };
    let (sender, result) = mpsc::channel();
    let wake = crate::wake::ambient();
    let (owned, path) = (diff.clone(), path.to_path_buf());
    let started = std::thread::Builder::new()
        .name("made-chat-diff".to_owned())
        .spawn(move || {
            if let Some(mut changed) = changes::build(&owned) {
                changes::color_here(&mut changed.block, &path);
                // The item may be closed already.
                let _ = sender.send(changed);
            }
            drop(sender);
            wake.wake();
        });
    if started.is_ok() && size > COMPARE_HERE {
        return Some(part(Content::Comparing(result), 2.0, INDENT));
    }
    // A small one shows at once, and in its colors when they are there.
    let mut found = part(changed(changes::build(diff)?), 2.0, INDENT);
    found.colored = started.is_ok().then_some(result);
    Some(found)
}

/// Adds lines in the colors that the program gave them. One that cannot be
/// read on the ground of the block is lifted.
fn push_printed(block: &mut TextBlock, printed: Printed) {
    let [r, g, b, _] = kit::CODE.to_array();
    let own = [r, g, b];
    let [r, g, b, _] = Style::code().color.to_array();
    let usual = [r, g, b];
    let rgb = |[r, g, b]: [u8; 3]| Color32::from_rgb(r, g, b);
    let mut known = HashMap::new();
    let (mut colors, mut grounds) = (Vec::new(), Vec::new());
    for (range, ink) in printed.inks {
        let (color, ground) = *known.entry(ink).or_insert_with(|| {
            let (text, ground) = if ink.inverse {
                (
                    Some(ink.ground.unwrap_or(own)),
                    Some(ink.text.unwrap_or(usual)),
                )
            } else {
                (ink.text, ink.ground)
            };
            let text = match ground {
                None => text.map(|text| ensure_preview_contrast(text, own)),
                Some(_) => text,
            };
            (text.map(rgb), ground.map(rgb))
        });
        colors.extend(color.map(|color| (range.clone(), color)));
        grounds.extend(ground.map(|ground| (range, ground)));
    }
    block.push_colored(&printed.text, colors, grounds);
}

/// Writes an output into its block, from the first line that may differ.
pub(super) fn fill_output(block: &mut TextBlock, output: &Output) {
    if output.dropped() > 0 {
        block.truncate(0);
        let print = |block: &mut TextBlock, text: &str| {
            let mut printed = printed(text, Ink::default());
            printed.truncate(printed.text.trim_end_matches('\n').len());
            push_printed(block, printed);
        };
        print(block, output.head());
        let gone = theme::format_bytes(output.dropped() as u64);
        let words = format!("… {gone} not kept …");
        block.push_line(CellKind::Hunk, [None, None], &words);
        print(block, output.tail());
        return;
    }
    // Lines that are complete do not change while the output grows.
    let head = output.head();
    let done = block.lines().saturating_sub(1);
    let start = match done {
        0 => Some(0),
        done => head.match_indices('\n').nth(done - 1).map(|(at, _)| at + 1),
    };
    let (done, start) = start.map_or((0, 0), |start| (done, start));
    block.truncate(done);
    let ink = Ink::default().after(&head[..start]);
    let printed = if output.tail().is_empty() {
        printed(&head[start..], ink)
    } else {
        printed(&format!("{}{}", &head[start..], output.tail()), ink)
    };
    push_printed(block, printed);
    // An end of line begins no line of its own.
    if output.head().ends_with('\n') && output.tail().is_empty() || output.tail().ends_with('\n') {
        block.truncate(block.lines().saturating_sub(1).max(1));
    }
}

fn head(item: &Item, cx: &Cx<'_>) -> Option<Head> {
    let mut head = Head {
        words: Phrase {
            icon: LineIcon::Brain,
            verb: "",
            object: String::new(),
            code: false,
            file: None,
            end: String::new(),
        },
        chevron: false,
        steps: false,
        state: item.state,
        counts: None,
        last: String::new(),
    };
    match &item.kind {
        ItemKind::Thinking(_) => {
            head.chevron = true;
            head.words.verb = match item.state {
                ItemState::Running => "Thinking",
                ItemState::Interrupted => "Thinking, interrupted",
                _ => "Thought",
            };
        }
        ItemKind::Tool(tool) => {
            head.words = words::tool(tool, item.state, cx.folder);
            let task = tool.task.as_ref().and_then(|id| cx.conversation.task(id));
            if let Some(task) = task.filter(|task| task.kind == TaskKind::Subagent) {
                head.words.object = words::task_title(task);
                head.words.verb = "Started in the background:";
            }
            for change in &tool.changes {
                if let Some((added, removed)) = changes::counts(&change.diff) {
                    let sum = head.counts.get_or_insert((0, 0));
                    *sum = (sum.0 + added, sum.1 + removed);
                }
            }
            if item.state == ItemState::Running {
                head.last = last_line(&tool.output);
            }
        }
        ItemKind::Plan(plan) => {
            let ended = |step: &made_chat::PlanStep| {
                matches!(step.state, StepState::Done | StepState::Dropped)
            };
            let (done, all) = count_steps(plan.steps.iter().map(|step| step.state));
            let over = plan.steps.iter().all(ended);
            // Steps that are left stand below the text of their plan.
            if plan.steps.is_empty() || !over && !plan.text.is_empty() {
                return None;
            }
            head.steps = true;
            head.chevron = true;
            head.words.icon = if over && done > 0 {
                LineIcon::Check
            } else {
                LineIcon::List
            };
            head.words.object = match (over, done) {
                (false, _) => format!("Tasks \u{b7} {done} of {all}"),
                (true, 0) => "Tasks dropped".to_owned(),
                (true, 1) => "1 task done".to_owned(),
                (true, _) => format!("{done} tasks done"),
            };
        }
        _ => return None,
    }
    Some(head)
}

/// The end of a text that may be long.
fn end_of(text: &str) -> &str {
    let mut from = text.len().saturating_sub(2048);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    &text[from..]
}

/// The last line of an output with something in it.
pub(super) fn last_line(output: &Output) -> String {
    let tail = output.tail();
    let text = if tail.is_empty() { output.head() } else { tail };
    let text = plain(end_of(text));
    let last = text.lines().rev().find(|line| !line.trim().is_empty());
    one_line(last.unwrap_or_default(), 200)
}

/// The mark of a state. Each has its own shape.
pub(super) fn paint_state(ui: &Ui, center: Pos2, state: ItemState) {
    let painter = ui.painter();
    match state {
        ItemState::Running => paint_busy(ui, center),
        ItemState::Done => {
            paint_line_icon(painter, center, 16.0, LineIcon::Check, theme::TEXT_TERTIARY);
        }
        ItemState::Failed => {
            paint_line_icon(painter, center, 16.0, LineIcon::Close, theme::ERROR);
        }
        ItemState::Refused => {
            let stroke = Stroke::new(1.5, theme::WARNING);
            painter.circle_stroke(center, 5.5, stroke);
            let reach = egui::vec2(3.9, -3.9);
            painter.line_segment([center - reach, center + reach], stroke);
        }
        ItemState::Interrupted => {
            let square = Rect::from_center_size(center, egui::Vec2::splat(8.0));
            let stroke = Stroke::new(1.5, theme::TEXT_TERTIARY);
            painter.rect_stroke(square, CornerRadius::same(2), stroke, StrokeKind::Middle);
        }
    }
}

/// The dot of what is at work. It pulses unless motion is off.
pub(super) fn paint_busy(ui: &Ui, center: Pos2) {
    kit::pulse(ui, center, theme::ACCENT);
}

/// On screen, or close enough that Tab may lead there.
pub(super) fn near(ui: &Ui, rect: Rect) -> bool {
    rect.intersects(ui.clip_rect().expand2(egui::vec2(0.0, REACH)))
}

/// A row that acts like a button. Returns whether it was activated.
pub(super) fn row_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    name: &str,
    cx: &mut Cx<'_>,
) -> (egui::Response, bool) {
    let response = ui.interact(rect.intersect(ui.clip_rect()), id, Sense::click());
    cx.stop(id);
    let pressed =
        |input: &egui::InputState| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space);
    let keyboard = cx.active && response.has_focus() && ui.input(pressed);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.gained_focus() && !response.clicked() {
        cx.reveal = Some((rect.y_range(), false));
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let activated = response.clicked() || keyboard;
    (response, activated)
}

/// The line of an item, as it is painted.
struct Line<'a> {
    head: &'a Head,
    id: Id,
    can_open: bool,
    open: bool,
}

impl Line<'_> {
    fn paint(&self, ui: &Ui, rect: Rect, cx: &mut Cx<'_>) -> bool {
        let head = self.head;
        let mut activated = false;
        let mut lit = false;
        if self.can_open {
            let mut name = format!("{} {}", head.words.verb, head.words.object);
            if self.head.state == ItemState::Failed {
                name.push_str(", failed");
            }
            if !head.words.end.is_empty() {
                name.push_str(", ");
                name.push_str(&head.words.end);
            }
            name.push_str(if self.open { ". Close" } else { ". Open" });
            let name = name.trim_start();
            let reach = rect.expand2(egui::vec2(8.0, 0.0));
            let (response, pressed) = row_button(ui, reach, self.id, name, cx);
            activated = pressed;
            lit = response.hovered() || response.has_focus();
            let radius = CornerRadius::same(8);
            if lit {
                ui.painter().rect_filled(reach, radius, kit::PANEL);
            }
            if response.has_focus() {
                theme::paint_inside_focus_ring(ui.painter(), reach, radius);
            }
        }
        self.paint_mark(ui, rect, cx.busy);
        let right = self.paint_end(ui, rect);
        self.paint_words(ui, rect, right, lit);
        activated
    }

    fn paint_mark(&self, ui: &Ui, rect: Rect, busy: Color32) {
        if self.head.steps {
            let slot = Rect::from_min_size(rect.min, egui::Vec2::splat(HEAD));
            return kit::tile(ui, slot, self.head.words.icon, theme::ACCENT);
        }
        let mark = egui::pos2(rect.left() + 8.0, rect.center().y);
        if self.head.state == ItemState::Done {
            let color = theme::TEXT_TERTIARY;
            paint_line_icon(ui.painter(), mark, 16.0, self.head.words.icon, color);
        } else if self.head.state == ItemState::Running {
            kit::pulsing_icon(ui, mark, self.head.words.icon, busy);
        } else {
            paint_state(ui, mark, self.head.state);
        }
    }

    /// The words at the right end. Returns where they begin.
    fn paint_end(&self, ui: &Ui, rect: Rect) -> f32 {
        let end = self.head.words.end.as_str();
        if end.is_empty() {
            return rect.right();
        }
        let color = match self.head.state {
            ItemState::Failed => theme::ERROR,
            ItemState::Refused => theme::WARNING,
            _ => theme::TEXT_TERTIARY,
        };
        let at = rect.right_center();
        kit::text_before(ui, at, end, kit::font(12.5), color) - 12.0
    }

    fn paint_words(&self, ui: &Ui, rect: Rect, right: f32, lit: bool) {
        let words = &self.head.words;
        let indent = if self.head.steps { 36.0 } else { INDENT };
        let mut at = egui::pos2(rect.left() + indent, rect.center().y);
        let color = if lit {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_TERTIARY
        };
        if !words.verb.is_empty() {
            at.x = kit::text(ui, at, words.verb, kit::font(14.0), color, right - at.x);
        }
        // Room for what follows the object.
        let mut after = 0.0;
        if self.head.counts.is_some() {
            after += 74.0;
        }
        let chevron = self.can_open && (self.head.chevron || lit || self.open);
        if chevron {
            after += 24.0;
        }
        if !words.object.is_empty() && right - at.x > 24.0 {
            if !words.verb.is_empty() {
                at.x += 9.0;
            }
            if let Some(file) = &words.file {
                kit::file_icon(ui, at + egui::vec2(8.0, 0.0), 16.0, file);
                at.x += 21.0;
            }
            let (font, color) = if words.code {
                (kit::mono(13.0), theme::TEXT_PRIMARY)
            } else if self.head.steps {
                (kit::font(14.0), theme::TEXT_SECONDARY)
            } else {
                (kit::font(14.0), theme::TEXT_PRIMARY)
            };
            at.x = kit::text(ui, at, &words.object, font, color, right - at.x - after);
        }
        if let Some((added, removed)) = self.head.counts {
            at.x += 9.0;
            at.x = super::request::paint_counts(ui, at, added, removed);
        }
        if chevron && right - at.x > 18.0 {
            let icon = if self.open {
                LineIcon::ChevronDown
            } else {
                LineIcon::ChevronRight
            };
            let place = at + egui::vec2(15.0, 0.0);
            paint_line_icon(ui.painter(), place, 15.0, icon, theme::TEXT_TERTIARY);
            at.x += 24.0;
        }
        let rest = right - at.x - 14.0;
        if !self.head.last.is_empty() && rest > 80.0 {
            let at = egui::pos2(at.x + 14.0, at.y);
            let color = theme::TEXT_TERTIARY;
            kit::text(ui, at, &self.head.last, kit::mono(12.0), color, rest);
        }
    }
}

impl Part {
    fn lay_out(&mut self, ui: &mut Ui, width: f32, visible: Rangef, cx: &mut Cx<'_>) -> Extent {
        if let Content::Comparing(result) = &self.content {
            match result.try_recv() {
                Ok(found) => self.content = changed(found),
                Err(TryRecvError::Disconnected) => {
                    self.content = label("The change could not be shown", theme::TEXT_TERTIARY);
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(Ok(found)) = self.colored.as_ref().map(Receiver::try_recv) {
            self.colored = None;
            self.content = changed(found);
        }
        let height = match &mut self.content {
            Content::Doc(doc) => return doc.lay_out(ui, width, visible),
            Content::Block(block) => block.lay_out(ui, width),
            Content::Bubble(block) | Content::BubbleCode(block) => {
                let most = (width * 0.86).min(BUBBLE_WIDTH) - 2.0 * BUBBLE_PAD.x;
                block.lay_out(ui, most.max(60.0)) + 2.0 * BUBBLE_PAD.y
            }
            Content::Tail(block) => block.lay_out(ui, width - 2.0 * PAD.x) + 2.0 * PAD.y,
            Content::Lines { block, .. } => {
                lines_height(ui, block, width, (cx.screen * 0.6).clamp(120.0, 420.0))
            }
            Content::Images { images, right } => {
                place_images(images, width, Size::of(*right), cx).1
            }
            Content::Few { images, more } => {
                place_images(images, width - more_room(*more), Size::Small, cx).1
            }
            Content::Label(..) | Content::Ending(..) => 20.0,
            Content::Page { .. } => CARD_LINE,
            Content::CopyAnswer => COPY,
            Content::Agent(_) => super::tasks::CARD,
            Content::Steps(steps) => STEPS_TOP + steps.len() as f32 * STEP + 8.0,
            Content::Answered(answered) => {
                let of = |(question, chosen): &(String, Vec<_>)| {
                    asked(ui, question, width).size().y + 5.0 + chosen.len() as f32 * 20.0
                };
                let all: f32 = answered.iter().map(of).sum();
                (all + (answered.len() - 1) as f32 * 12.0).max(30.0) + 22.0
            }
            Content::Told {
                icon,
                tone,
                title,
                text,
                ..
            } => {
                let notice = Notice {
                    icon: *icon,
                    tone: *tone,
                    title,
                    text: "",
                };
                let text = text.as_mut();
                let text = text.map_or(0.0, |text| {
                    text.lay_out(ui, width - Notice::INDENT - 13.0) + 2.0
                });
                if text > 0.0 {
                    (TOLD_TEXT + text + 11.0).max(notice.height(ui, width, 0.0))
                } else {
                    notice.height(ui, width, 0.0)
                }
            }
            Content::Rule(_)
            | Content::File { .. }
            | Content::Follow(_)
            | Content::Comparing(_) => ROW,
        };
        Extent { height, shift: 0.0 }
    }

    fn paint(&mut self, ui: &mut Ui, origin: Pos2, width: f32, id: Id, cx: &mut Cx<'_>) {
        let rect = Rect::from_min_size(
            origin + egui::vec2(self.indent, self.top),
            egui::vec2((width - self.indent).max(40.0), self.height),
        );
        let seen = near(ui, rect);
        if let Content::Doc(doc) = &mut self.content {
            doc.paint(ui, rect.min, id, seen, cx);
            return;
        }
        // A selection that goes on beyond the screen needs its part.
        if !seen && cx.owner != Some(id) {
            return;
        }
        match &mut self.content {
            Content::Doc(_) => {}
            Content::Block(block) => paint_block(ui, block, rect.min, id, cx),
            content @ (Content::Bubble(_) | Content::BubbleCode(_)) => {
                let is_code = matches!(content, Content::BubbleCode(_));
                let (Content::Bubble(block) | Content::BubbleCode(block)) = content else {
                    return;
                };
                let size = egui::vec2(block.used_width() + 2.0 * BUBBLE_PAD.x, rect.height());
                let bubble =
                    Rect::from_min_size(egui::pos2(rect.right() - size.x, rect.top()), size);
                let radius = CornerRadius {
                    se: 5,
                    ..CornerRadius::same(16)
                };
                if is_code {
                    let radius = CornerRadius::same(10);
                    let line = Stroke::new(1.0, kit::LINE);
                    let painter = ui.painter();
                    painter.rect(bubble, radius, kit::CODE, line, StrokeKind::Inside);
                } else {
                    ui.painter().rect_filled(bubble, radius, BUBBLE);
                }
                paint_block(ui, block, bubble.min + BUBBLE_PAD, id, cx);
                if is_code {
                    // Beside it: over short code it would cover all of it.
                    let mut around = bubble;
                    around.min.x -= 30.0;
                    let at = egui::pos2(around.left(), bubble.top() + 6.0);
                    paint_copy(ui, block, (around, at), id.with("copy"), "Code", cx);
                }
            }
            Content::Tail(block) => {
                let radius = CornerRadius::same(10);
                ui.painter().rect_filled(rect, radius, kit::CODE);
                paint_block(ui, block, rect.min + PAD, id, cx);
            }
            Content::Lines {
                block,
                name,
                follow,
            } => paint_lines(ui, block, rect, id, name, *follow, cx),
            Content::Images { images, right } => {
                let (placed, _) = place_images(images, rect.width(), Size::of(*right), cx);
                for (index, (image, (look, place))) in images.iter().zip(&placed).enumerate() {
                    let at = place.translate(rect.min.to_vec2());
                    paint_image(ui, image, *look, at, *right, id.with(index), cx);
                }
            }
            Content::Few { images, more } => {
                let room = more_room(*more);
                if *more > 0 {
                    // As tall as the images, without their names.
                    let tall = (rect.height() - CAPTION).clamp(HEAD, IMAGE_SMALL.y);
                    let size = egui::vec2(MORE, tall);
                    let place = Rect::from_min_size(rect.min, size);
                    cx.unfold |= paint_more(ui, place, *more, id.with("more"), cx);
                }
                let (placed, _) = place_images(images, rect.width() - room, Size::Small, cx);
                for (index, (image, (look, place))) in images.iter().zip(&placed).enumerate() {
                    let at = place.translate(rect.min.to_vec2() + egui::vec2(room, 0.0));
                    paint_image(ui, image, *look, at, false, id.with(index), cx);
                }
            }
            Content::Label(words, color) => {
                paint_words(ui, rect, words, kit::font(12.5), *color);
            }
            Content::Ending(words, color) => {
                paint_words(ui, rect, words, kit::font(12.5), *color);
            }
            Content::Rule(words) => paint_rule(ui, rect, words),
            Content::File {
                path,
                name,
                counts,
                note,
            } => {
                let action = format!("Open {name}");
                let (end, pressed) = link_row(ui, rect, id, Some(name), name, &action, cx);
                let mut at = egui::pos2(end + 9.0, rect.center().y);
                if let Some((added, removed)) = counts {
                    at.x = super::request::paint_counts(ui, at, *added, *removed);
                }
                let color = theme::TEXT_TERTIARY;
                kit::text(ui, at, note, kit::font(12.5), color, rect.right() - at.x);
                if pressed {
                    cx.intents.push(ChatIntent::OpenFile {
                        path: path.clone(),
                        line: None,
                    });
                }
            }
            Content::Page { path, kind, right } => {
                let left = if *right {
                    rect.right() - rect.width().min(PAGE_SENT)
                } else {
                    rect.left()
                };
                paint_page(ui, path, *kind, rect.with_min_x(left), id, cx);
            }
            // The item paints it: it needs the text.
            Content::CopyAnswer => {}
            Content::Follow(task) => {
                let state = cx.conversation.task(task).map(|task| task.state);
                let note = state.map_or("", words::task_state);
                let words = "Show its work";
                let (end, pressed) = link_row(ui, rect, id, None, words, words, cx);
                let at = egui::pos2(end + 9.0, rect.center().y);
                kit::text(ui, at, note, kit::font(12.5), theme::TEXT_TERTIARY, 200.0);
                if pressed {
                    cx.follow = Some(task.clone());
                }
            }
            Content::Agent(task) => {
                if let Some(task) = cx.conversation.task(task) {
                    super::tasks::show_card(ui, rect, id, task, cx);
                }
            }
            Content::Steps(steps) => paint_steps(ui, rect, id, steps),
            Content::Answered(answered) => paint_answered(ui, rect, id, answered),
            Content::Told {
                icon,
                tone,
                kind,
                title,
                text,
            } => {
                let notice = Notice {
                    icon: *icon,
                    tone: *tone,
                    title,
                    text: "",
                };
                Notice::paint_ground(ui, rect, *tone);
                let mut first = rect;
                if text.is_some() {
                    let tile = Rect::from_min_size(
                        rect.min + egui::vec2(13.0, 13.0),
                        egui::Vec2::splat(34.0),
                    );
                    kit::tile(ui, tile, *icon, *tone);
                    first.max.y = rect.top() + TOLD_TEXT;
                    let at = rect.min + egui::vec2(Notice::INDENT, 21.0);
                    let color = theme::TEXT_PRIMARY;
                    let room = rect.right() - 13.0 - at.x;
                    kit::text(ui, at, title, kit::bold(14.0), color, room);
                } else {
                    notice.paint(ui, first, 0.0);
                }
                let response = ui.interact(first, id.with("told"), Sense::hover());
                let words = format!("{kind}: {title}");
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
                if let Some(text) = text {
                    let at = rect.min + egui::vec2(Notice::INDENT, TOLD_TEXT);
                    paint_block(ui, text, at, id, cx);
                }
            }
            Content::Comparing(_) => {
                paint_words(
                    ui,
                    rect,
                    "Comparing…",
                    kit::font(12.5),
                    theme::TEXT_TERTIARY,
                );
            }
        }
    }
}

fn paint_words(ui: &Ui, rect: Rect, words: &str, font: FontId, color: Color32) {
    let (left, center) = (rect.left(), rect.center().y);
    let width = rect.width();
    theme::paint_ellipsized_centered(ui.painter(), left, center, words, font, color, width);
}

type PlacedImages = Vec<(Look, Rect)>;

/// How large images stand in the conversation.
#[derive(Clone, Copy, PartialEq)]
enum Size {
    Full,
    /// At the right, as what the user sent.
    Sent,
    /// Below a closed block.
    Small,
}

impl Size {
    fn of(sent: bool) -> Self {
        if sent {
            Self::Sent
        } else {
            Self::Full
        }
    }
}

/// The room at the left for the control that shows `more` images.
fn more_room(more: usize) -> f32 {
    if more > 0 {
        MORE + SMALL_GAP
    } else {
        0.0
    }
}

/// The control in place of the images that do not show below a closed block.
/// Returns whether it was activated.
fn paint_more(ui: &Ui, rect: Rect, more: usize, id: Id, cx: &mut Cx<'_>) -> bool {
    let name = if more == 1 {
        "Show 1 more image".to_owned()
    } else {
        format!("Show {more} more images")
    };
    let (response, pressed) = row_button(ui, rect, id, &name, cx);
    let radius = CornerRadius::same(12);
    let (fill, color) = if response.hovered() || response.has_focus() {
        (kit::SOFT, theme::TEXT_PRIMARY)
    } else {
        (kit::PANEL, theme::TEXT_SECONDARY)
    };
    ui.painter().rect_filled(rect, radius, fill);
    let align = egui::Align2::CENTER_CENTER;
    let words = format!("+{more}");
    ui.painter()
        .text(rect.center(), align, words, kit::font(14.0), color);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    pressed
}

/// Places images beside and below each other, and tells how tall that is.
fn place_images(images: &[Image], width: f32, size: Size, cx: &mut Cx<'_>) -> (PlacedImages, f32) {
    let (sent, small) = (size == Size::Sent, size == Size::Small);
    let gap = match size {
        Size::Full => 16.0,
        Size::Sent => 8.0,
        Size::Small => SMALL_GAP,
    };
    let looks: Vec<Look> = images
        .iter()
        .map(|image| cx.image(&image.source, small))
        .collect();
    let shown = looks
        .iter()
        .filter(|look| matches!(look, Look::Shown(..) | Look::Waiting))
        .count();
    let most = if sent {
        IMAGE_SENT
    } else if small {
        // All of them in one row.
        let count = images.len().max(1) as f32;
        let each = (width - (count - 1.0) * gap) / count;
        egui::vec2(each.floor().min(IMAGE_SMALL.x), IMAGE_SMALL.y)
    } else if shown > 1 {
        egui::vec2((width - gap) / 2.0, IMAGE_BESIDE)
    } else {
        IMAGE
    };
    let most = most.min(egui::vec2(width, f32::INFINITY));
    let mut placed: PlacedImages = Vec::with_capacity(images.len());
    let mut at = Pos2::ZERO;
    let mut row = 0.0_f32;
    let mut first = 0;
    // What the user sent stands at the right.
    let end_row = |placed: &mut PlacedImages, first: usize, end: f32| {
        if sent {
            for (_, rect) in &mut placed[first..] {
                *rect = rect.translate(egui::vec2(width - end, 0.0));
            }
        }
    };
    for (image, look) in images.iter().zip(looks) {
        let mut size = match look {
            Look::Shown(_, size) => {
                let scale = (most.x / size.x).min(most.y / size.y).min(1.0);
                (size * scale).max(egui::Vec2::splat(24.0))
            }
            Look::Unasked => egui::vec2(width, CARD_LINE),
            Look::Missing => egui::vec2(most.x.max(width.min(360.0)), 44.0),
            // Nothing moves when it comes.
            Look::Waiting if small => most,
            Look::Waiting => IMAGE_WAITING.min(most),
        };
        let comes = matches!(look, Look::Shown(..)) || (small && look == Look::Waiting);
        let caption = if comes && !sent && image_name(image).is_some() {
            CAPTION
        } else {
            0.0
        };
        size.y += caption;
        if at.x > 0.0 && at.x + size.x > width + 0.5 {
            end_row(&mut placed, first, at.x - gap);
            first = placed.len();
            at = egui::pos2(0.0, at.y + row + gap);
            row = 0.0;
        }
        placed.push((look, Rect::from_min_size(at, size)));
        at.x += size.x + gap;
        // A row of small images is as tall for every shape.
        let tall = if small && comes {
            most.y + caption
        } else {
            size.y
        };
        row = row.max(tall);
    }
    end_row(&mut placed, first, at.x - gap);
    (placed, at.y + row)
}

/// The name of an image: what the agent calls it, or its file.
pub(super) fn image_name(image: &Image) -> Option<String> {
    if let Some(name) = &image.name {
        return Some(one_line(name, 80));
    }
    match &image.source {
        ImageSource::File(path) => {
            let name = path.file_name()?;
            Some(one_line(&name.to_string_lossy(), 80))
        }
        _ => None,
    }
}

fn paint_image(
    ui: &mut Ui,
    image: &Image,
    look: Look,
    mut rect: Rect,
    sent: bool,
    id: Id,
    cx: &mut Cx<'_>,
) {
    let radius = CornerRadius::same(12);
    let name = image_name(image);
    let line = Stroke::new(1.0, kit::LINE);
    match look {
        Look::Waiting => {
            ui.painter().rect_filled(rect, radius, kit::PANEL);
            let inner = rect.shrink2(egui::vec2(12.0, 0.0));
            let color = theme::TEXT_TERTIARY;
            paint_words(ui, inner, "Loading image…", kit::font(12.5), color);
        }
        Look::Missing => {
            let file = match &image.source {
                ImageSource::File(path) => Some(path.clone()),
                _ => None,
            };
            let activation = file.as_ref().map(|_| {
                let label = name
                    .as_ref()
                    .map_or("Open the file in the file view".to_owned(), |name| {
                        format!("Open file {name} in the file view")
                    });
                row_button(ui, rect, id, &label, cx)
            });
            let text = name.map_or("An image cannot be shown".to_owned(), |name| {
                format!("The image {name} cannot be shown")
            });
            ui.painter().rect_filled(rect, radius, kit::PANEL);
            let mark = egui::pos2(rect.left() + 21.0, rect.center().y);
            let color = theme::TEXT_TERTIARY;
            paint_line_icon(ui.painter(), mark, 17.0, LineIcon::Image, color);
            let inner = rect.with_min_x(rect.left() + 39.0);
            paint_words(ui, inner, &text, kit::font(13.0), color);
            if let Some((response, pressed)) = activation {
                if response.has_focus() {
                    theme::paint_inside_focus_ring(ui.painter(), rect, radius);
                }
                if pressed {
                    if let Some(path) = file {
                        cx.intents.push(ChatIntent::OpenFile {
                            path: cx.folder.join(path.as_path()),
                            line: None,
                        });
                    }
                }
            }
        }
        Look::Unasked => {
            let ImageSource::Remote(address) = &image.source else {
                return;
            };
            paint_dashed(ui, rect);
            let tile = Rect::from_min_size(
                egui::pos2(rect.left() + 14.0, rect.center().y - 17.0),
                egui::Vec2::splat(34.0),
            );
            kit::tile(ui, tile, LineIcon::Image, theme::TEXT_SECONDARY);
            let button = Button::new("Load image", Kind::Soft);
            let at = egui::pos2(rect.right() - 14.0, rect.center().y);
            let (end, pressed) = button.before(ui, at, id, cx);
            if pressed {
                cx.images.ask(address);
                cx.intents.push(ChatIntent::LoadImage(address.to_string()));
            }
            let rest = address
                .split_once("://")
                .map_or(&**address, |(_, rest)| rest);
            let host = rest.split('/').next().unwrap_or_default();
            let title = name.unwrap_or_else(|| "An image from the web".to_owned());
            let from = format!("From {}", one_line(host, 80));
            let at = egui::pos2(tile.right() + 13.0, rect.center().y);
            two_lines(ui, at, &title, kit::font(14.0), &from, end - 12.0 - at.x);
        }
        Look::Shown(texture, _) => {
            let label = name
                .as_ref()
                .map_or("Open image".to_owned(), |name| format!("Open image {name}"));
            if let Some(name) = name.as_ref().filter(|_| !sent) {
                rect.max.y -= CAPTION;
                let at = egui::pos2(rect.left() + 2.0, rect.bottom() + 15.0);
                kit::file_icon(ui, at + egui::vec2(7.0, 0.0), 15.0, name);
                let color = theme::TEXT_SECONDARY;
                let room = rect.width() - 22.0;
                let at = at + egui::vec2(20.0, 0.0);
                kit::text(ui, at, name, kit::mono(12.0), color, room);
            }
            let moves = cx.images.moves(&image.source);
            let label = if moves {
                format!("{label}. It is an animation, which plays there")
            } else {
                label
            };
            let (response, open) = row_button(ui, rect, id, &label, cx);
            egui::Image::new((texture, rect.size()))
                .corner_radius(radius)
                .paint_at(ui, rect);
            let lit = response.hovered() || response.has_focus();
            let line = if lit {
                Stroke::new(1.0, theme::BORDER_CONTROL)
            } else {
                line
            };
            ui.painter()
                .rect_stroke(rect, radius, line, StrokeKind::Inside);
            let ground = Color32::from_rgba_unmultiplied(20, 23, 28, 209);
            if moves {
                let color = theme::TEXT_PRIMARY;
                let words =
                    ui.painter()
                        .layout_no_wrap("Animation".to_owned(), kit::font(11.5), color);
                let size = words.size() + egui::vec2(14.0, 6.0);
                let at = rect.left_bottom() + egui::vec2(8.0, -8.0 - size.y);
                let place = Rect::from_min_size(at, size);
                ui.painter()
                    .rect_filled(place, CornerRadius::same(7), ground);
                ui.painter().galley(at + egui::vec2(7.0, 3.0), words, color);
            }
            if !sent && rect.width() > 110.0 && rect.height() > 70.0 {
                let place = Rect::from_min_size(
                    rect.right_bottom() - egui::Vec2::splat(36.0),
                    egui::Vec2::splat(28.0),
                );
                ui.painter()
                    .rect_filled(place, CornerRadius::same(8), ground);
                let color = theme::TEXT_PRIMARY;
                paint_line_icon(ui.painter(), place.center(), 16.0, LineIcon::Expand, color);
            }
            if response.has_focus() {
                theme::paint_inside_focus_ring(ui.painter(), rect, radius);
            }
            if open {
                cx.intents.push(match &image.source {
                    ImageSource::File(path) => ChatIntent::OpenFile {
                        path: cx.folder.join(path.as_path()),
                        line: None,
                    },
                    _ => ChatIntent::OpenImage(cx.images.with_bytes(image)),
                });
            }
        }
    }
}

/// The frame of something that is not here.
pub(super) fn paint_dashed(ui: &Ui, rect: Rect) {
    const RADIUS: f32 = 12.0;
    let rect = rect.shrink(0.5);
    let mut points = Vec::with_capacity(33);
    for (corner, from) in [
        (rect.left_top() + egui::vec2(RADIUS, RADIUS), 180.0_f32),
        (rect.right_top() + egui::vec2(-RADIUS, RADIUS), 270.0),
        (rect.right_bottom() - egui::vec2(RADIUS, RADIUS), 0.0),
        (rect.left_bottom() + egui::vec2(RADIUS, -RADIUS), 90.0),
    ] {
        for step in 0..=6_u8 {
            let angle = (from + f32::from(step) * 15.0).to_radians();
            points.push(corner + RADIUS * egui::Vec2::angled(angle));
        }
    }
    points.push(points[0]);
    let stroke = Stroke::new(1.0, kit::UNLIT);
    ui.painter()
        .extend(Shape::dashed_line(&points, stroke, 4.0, 3.0));
}

/// Two lines of text around the height of `left`.
fn two_lines(ui: &Ui, left: Pos2, title: &str, font: FontId, below: &str, room: f32) {
    let colors = [theme::TEXT_PRIMARY, theme::TEXT_TERTIARY];
    two_lines_in(ui, left, [title, below], font, colors, room);
}

/// The same with a color for each of them.
pub(super) fn two_lines_in(
    ui: &Ui,
    left: Pos2,
    [title, below]: [&str; 2],
    font: FontId,
    colors: [Color32; 2],
    room: f32,
) {
    let first = left - egui::vec2(0.0, 9.0);
    kit::text(ui, first, title, font, colors[0], room);
    let second = left + egui::vec2(0.0, 10.0);
    kit::text(ui, second, below, kit::font(12.5), colors[1], room);
}

/// A quiet button. Returns whether it was activated.
pub(super) fn small_button(ui: &Ui, center: Pos2, words: &str, id: Id, cx: &mut Cx<'_>) -> bool {
    let button = Button::new(words, Kind::Soft);
    let size = egui::vec2(button.width(ui), 28.0);
    button.press(ui, Rect::from_center_size(center, size), id, cx)
}

/// What is said of a file for the browser, under its name.
pub(super) fn page_words(kind: PageKind, look: FileLook) -> String {
    let words = words::page(kind);
    match look {
        FileLook::Here(size, _) if kind != PageKind::Page => {
            format!("{words} \u{b7} {}", words::size(size))
        }
        _ => words.to_owned(),
    }
}

pub(super) const GONE: &str = "Not there any more";
/// A file of a server that is not for Made to read.
pub(super) const REFUSED: &str = "Cannot be shown";

/// The icon of a file that is gone.
pub(super) fn faint_icon(ui: &mut Ui, center: Pos2, side: f32, name: &str) {
    let mut faint = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
    faint.multiply_opacity(0.5);
    kit::file_icon(&faint, center, side, name);
}

pub(super) fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    one_line(&name.to_string_lossy(), 120)
}

fn paint_page(ui: &mut Ui, path: &Path, kind: PageKind, rect: Rect, id: Id, cx: &mut Cx<'_>) {
    let radius = CornerRadius::same(12);
    let name = file_name(path);
    let icon = egui::pos2(rect.left() + 27.0, rect.center().y);
    let look = cx.files.look(path, cx.now);
    if let Some(missing) = look.missing() {
        paint_dashed(ui, rect);
        faint_icon(ui, icon, 28.0, &name);
        let at = egui::pos2(rect.left() + 54.0, rect.center().y);
        let colors = [theme::TEXT_SECONDARY, theme::WARNING];
        let room = rect.right() - 13.0 - at.x;
        two_lines_in(ui, at, [&name, missing], kit::mono(13.5), colors, room);
        let response = ui.interact(rect, id.with("gone"), Sense::hover());
        let words = format!("{name}. {missing}");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
        return;
    }
    ui.painter().rect_filled(rect, radius, kit::PANEL);
    kit::file_icon(ui, icon, 28.0, &name);
    let mut right = egui::pos2(rect.right() - 13.0, rect.center().y);
    // Beside the browser there is little room, and the name comes first.
    let narrow = rect.width() < 480.0;
    if cx.browser {
        let words = "Open beside chat";
        let short = if narrow { "Open" } else { words };
        let button = Button {
            name: words,
            ..Button::new(short, Kind::Soft).icon(LineIcon::Globe)
        };
        let (end, pressed) = button.before(ui, right, id.with("page"), cx);
        right.x = end - 4.0;
        if pressed {
            cx.pages.remove(path);
            cx.intents.push(ChatIntent::OpenPage(path.to_path_buf()));
        }
    }
    let mut end = right.x;
    if kind == PageKind::Page {
        let words = "Open source";
        let short = if narrow { "Source" } else { words };
        let source = Button {
            name: words,
            ..Button::new(short, Kind::Ghost)
        };
        let (begins, pressed) = source.before(ui, right, id.with("source"), cx);
        end = begins;
        if pressed {
            cx.intents.push(ChatIntent::OpenFile {
                path: path.to_path_buf(),
                line: None,
            });
        }
    }
    let at = egui::pos2(rect.left() + 54.0, rect.center().y);
    let room = end - 8.0 - at.x;
    let title = kit::mono(13.5);
    if let Some(why) = cx.pages.get(path).copied() {
        two_lines(ui, at, &name, title, "", room);
        let place = Rect::from_min_size(at + egui::vec2(0.0, 1.0), egui::vec2(room, 18.0));
        let color = theme::WARNING;
        kit::text(ui, place.left_center(), why, kit::font(12.5), color, room);
        let response = ui.interact(place, id.with("why"), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, why));
        response.on_hover_text(why);
        return;
    }
    let below = match (kind, cx.browser) {
        (PageKind::Page, true) => "Comment on the page and send it back to the agent".to_owned(),
        (PageKind::Page, false) => "A page that the agent wrote".to_owned(),
        (_, true) => page_words(kind, look),
        (_, false) => format!("{}. There is no browser to open it", page_words(kind, look)),
    };
    two_lines(ui, at, &name, title, &below, room);
    let place = Rect::from_min_max(
        at - egui::vec2(0.0, 20.0),
        at + egui::vec2(room.max(1.0), 20.0),
    );
    let response = ui.interact(place, id.with("name"), Sense::hover());
    let words = format!("{name}. {below}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
}

/// A name that opens what it names. Returns where it ends, and whether it was
/// activated.
fn link_row(
    ui: &Ui,
    rect: Rect,
    id: Id,
    file: Option<&str>,
    words: &str,
    name: &str,
    cx: &mut Cx<'_>,
) -> (f32, bool) {
    let indent = if file.is_some() { 21.0 } else { 0.0 };
    let room = (rect.width() - indent - 90.0).max(40.0);
    let job = theme::ellipsized_job(words, kit::mono(12.5), theme::TEXT_SECONDARY, room);
    let galley = ui.painter().layout_job(job);
    let size = galley.size();
    let place = Rect::from_min_size(rect.min, egui::vec2(indent + size.x, rect.height()));
    let (response, activated) = row_button(ui, place, id, name, cx);
    let lit = response.hovered() || response.has_focus();
    let color = if lit {
        theme::ACCENT
    } else {
        theme::TEXT_SECONDARY
    };
    if let Some(file) = file {
        kit::file_icon(ui, rect.left_center() + egui::vec2(8.0, 0.0), 15.0, file);
    }
    let at = egui::pos2(rect.left() + indent, rect.center().y - size.y / 2.0);
    ui.painter()
        .galley_with_override_text_color(at, galley, color);
    let line = [at + egui::vec2(0.0, size.y), at + size];
    let stroke = Stroke::new(1.0, color.gamma_multiply(if lit { 1.0 } else { 0.35 }));
    ui.painter().line_segment(line, stroke);
    if response.has_focus() {
        let radius = CornerRadius::same(4);
        theme::paint_inside_focus_ring(ui.painter(), place.expand(2.0), radius);
    }
    (place.right(), activated)
}

/// The question of a record, as wide as its card lets it be.
fn asked(ui: &Ui, question: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let color = theme::TEXT_TERTIARY;
    let room = (width - ASKED - 13.0).max(60.0);
    ui.painter()
        .layout(question.to_owned(), kit::font(13.0), color, room)
}

/// Where the words below the title of a notice begin.
const TOLD_TEXT: f32 = 31.0;

/// Where the words of a record begin.
const ASKED: f32 = 55.0;

fn paint_answered(ui: &Ui, rect: Rect, id: Id, answered: &[(String, Vec<(bool, String)>)]) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(12), kit::PANEL);
    let slot = Rect::from_min_size(rect.min + egui::vec2(13.0, 13.0), egui::Vec2::splat(30.0));
    kit::tile(ui, slot, LineIcon::Ask, theme::VIOLET);
    let mut at = rect.min + egui::vec2(ASKED, 11.0);
    let mut name = String::new();
    for (question, chosen) in answered {
        let galley = asked(ui, question, rect.width());
        let height = galley.size().y;
        ui.painter().galley(at, galley, theme::TEXT_TERTIARY);
        at.y += height + 5.0;
        name.push_str(question);
        for (is_answer, words) in chosen {
            let (font, color) = if *is_answer {
                (kit::bold(14.0), theme::TEXT_PRIMARY)
            } else {
                (kit::font(14.0), theme::TEXT_TERTIARY)
            };
            let line = at + egui::vec2(0.0, 8.0);
            kit::text(ui, line, words, font, color, rect.right() - 13.0 - at.x);
            at.y += 20.0;
            name.push_str(". ");
            name.push_str(words);
        }
        at.y += 12.0;
    }
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
}

/// How many steps are done and how many there are. A step that was dropped is
/// none.
pub(super) fn count_steps(states: impl Iterator<Item = StepState>) -> (usize, usize) {
    states
        .filter(|state| *state != StepState::Dropped)
        .fold((0, 0), |(done, all), state| {
            (done + usize::from(state == StepState::Done), all + 1)
        })
}

/// The steps of the agent, with how far it is.
fn paint_steps(ui: &Ui, rect: Rect, id: Id, steps: &[(StepState, String)]) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(14), kit::PANEL);
    paint_progress(ui, rect, id, steps);
    paint_rows(ui, rect.with_min_y(rect.top() + STEPS_TOP), id, steps);
}

/// The steps of the agent in a panel no higher than `most`. Where they do not
/// fit they scroll, and it opens at the one at work.
pub(super) fn show_steps(
    ui: &mut Ui,
    id: Id,
    plan: &made_chat::Plan,
    most: f32,
    opened: bool,
    cx: &mut Cx<'_>,
) {
    let steps = steps_of(plan);
    ui.spacing_mut().item_spacing.y = 0.0;
    let show_head = |ui: &mut Ui| {
        let size = egui::vec2(ui.available_width(), STEPS_TOP);
        let (head, _) = ui.allocate_exact_size(size, Sense::hover());
        paint_progress(ui, head, id, &steps);
    };
    let rows = steps.len() as f32 * STEP + 4.0;
    // For lack of room the head scrolls with the steps.
    let apart = most >= STEPS_TOP + 2.0 * STEP;
    let (most, whole) = if apart {
        show_head(ui);
        (most - STEPS_TOP, rows)
    } else {
        (most, STEPS_TOP + rows)
    };
    egui::ScrollArea::vertical()
        .max_height(most)
        // The first frame of a menu has the room below the control only.
        .min_scrolled_height(most)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let outer = cx.reveal.take();
            if whole > most {
                let seen = ui.clip_rect();
                scroll_by_keyboard(ui, seen, id.with("keys"), "Tasks", cx);
            }
            if !apart {
                show_head(ui);
            }
            let size = egui::vec2(ui.available_width(), rows);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            paint_rows(ui, rect, id, &steps);
            let is_left = |state| steps.iter().position(|(of, _)| *of == state);
            let now = is_left(StepState::Running).or_else(|| is_left(StepState::Open));
            if let Some(now) = now.filter(|_| opened) {
                let top = rect.top() + now as f32 * STEP;
                let row = Rect::from_x_y_ranges(rect.x_range(), top..=top + STEP);
                let none = egui::style::ScrollAnimation::none();
                ui.scroll_to_rect_animation(row, Some(egui::Align::Center), none);
            }
            cx.reveal = outer;
        });
}

/// How far the steps are, in the top of `rect`.
fn paint_progress(ui: &Ui, rect: Rect, id: Id, steps: &[(StepState, String)]) {
    const SIDE: f32 = 20.0;
    let painter = ui.painter();
    let (done, all) = count_steps(steps.iter().map(|(state, _)| *state));
    let running = steps.iter().any(|(state, _)| *state == StepState::Running);
    let head = rect.top() + 24.5;
    let mark = egui::pos2(rect.left() + SIDE + 9.0, head);
    paint_line_icon(painter, mark, 17.0, LineIcon::List, theme::ACCENT);
    let at = egui::pos2(rect.left() + SIDE + 28.0, head);
    let color = theme::TEXT_PRIMARY;
    kit::text(ui, at, "Tasks", kit::bold(14.5), color, 200.0);
    let words = format!("{done} of {all}");
    let at = egui::pos2(rect.right() - SIDE, head);
    kit::text_before(ui, at, &words, kit::font(13.0), theme::TEXT_TERTIARY);
    let bar = Rect::from_min_size(
        egui::pos2(rect.left() + SIDE, rect.top() + 46.0),
        egui::vec2(rect.width() - 2.0 * SIDE, 4.0),
    );
    kit::progress(ui, bar, done, running, all, theme::ACCENT);
    let response = ui.interact(rect.with_max_y(bar.bottom()), id, Sense::hover());
    let name = format!("Tasks, {words} done");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
}

fn paint_rows(ui: &Ui, rect: Rect, id: Id, steps: &[(StepState, String)]) {
    for (index, (state, words)) in steps.iter().enumerate() {
        let at = rect.min + egui::vec2(10.0, index as f32 * STEP);
        let row = Rect::from_min_size(at, egui::vec2(rect.width() - 20.0, STEP - 2.0));
        if near(ui, row) {
            paint_step(ui, row, *state, words);
            let told = match state {
                StepState::Open => "to do",
                StepState::Running => "at work",
                StepState::Done => "done",
                StepState::Dropped => "dropped",
            };
            let response = ui.interact(row, id.with(index), Sense::hover());
            let role = egui::Role::ListItem;
            let name = format!("{words}, {told}");
            response.widget_info(|| egui::WidgetInfo::labeled(role, true, &name));
            // It may not fit in its line.
            if words.chars().count() as f32 * 6.0 > row.width() {
                response.on_hover_text(words);
            }
        }
    }
}

fn paint_rule(ui: &Ui, rect: Rect, words: &str) {
    let room = rect.width() - 60.0;
    let job = theme::ellipsized_job(words, kit::font(12.5), theme::TEXT_TERTIARY, room);
    let galley = ui.painter().layout_job(job);
    let size = galley.size();
    let at = rect.center() - size / 2.0;
    let stroke = Stroke::new(1.0, kit::LINE);
    let y = rect.center().y;
    let left = Rangef::new(rect.left(), at.x - 12.0);
    let right = Rangef::new(at.x + size.x + 12.0, rect.right());
    ui.painter().hline(left, y, stroke);
    ui.painter().hline(right, y, stroke);
    ui.painter().galley(at, galley, theme::TEXT_TERTIARY);
}

fn paint_step(ui: &Ui, rect: Rect, state: StepState, words: &str) {
    let mark = egui::pos2(rect.left() + 19.0, rect.center().y);
    let painter = ui.painter();
    let mut font = kit::font(14.0);
    let mut color = theme::TEXT_TERTIARY;
    match state {
        StepState::Open => {
            let ring = Stroke::new(1.5, theme::BORDER_CONTROL);
            painter.circle_stroke(mark, 8.25, ring);
            color = theme::TEXT_SECONDARY;
        }
        StepState::Running => {
            let ground = Color32::from_rgb(0x23, 0x29, 0x32);
            painter.rect_filled(rect, CornerRadius::same(9), ground);
            painter.circle_stroke(mark, 8.0, Stroke::new(2.0, theme::ACCENT));
            painter.circle_filled(mark, 3.5, theme::ACCENT);
            font = kit::bold(14.0);
            color = theme::TEXT_PRIMARY;
        }
        StepState::Done => {
            painter.circle_filled(mark, 9.0, theme::ACCENT.gamma_multiply(0.16));
            paint_line_icon(painter, mark, 13.0, LineIcon::Check, theme::ACCENT);
        }
        StepState::Dropped => {
            let line = Rangef::new(mark.x - 4.5, mark.x + 4.5);
            painter.hline(line, mark.y, Stroke::new(1.75, theme::TEXT_DISABLED));
        }
    }
    let at = egui::pos2(rect.left() + 39.0, mark.y);
    let end = kit::text(ui, at, words, font, color, rect.right() - 10.0 - at.x);
    if state == StepState::Dropped {
        let line = Rangef::new(at.x, end);
        painter.hline(line, mark.y, Stroke::new(1.0, theme::TEXT_TERTIARY));
    }
}

/// Whether the text of `id` may stay selected: only one part of a chat has a
/// selection.
fn keep_selection(ui: &Ui, id: Id, focus: Id, cx: &mut Cx<'_>) -> bool {
    if ui.memory(|memory| memory.has_focus(focus)) {
        cx.owner = Some(id);
    }
    cx.owner == Some(id)
}

pub(super) fn paint_block(ui: &mut Ui, block: &mut TextBlock, at: Pos2, id: Id, cx: &mut Cx<'_>) {
    let output = block.paint(ui, at, id);
    if output.selecting.is_some() {
        cx.selecting = output.selecting;
    }
    if !keep_selection(ui, id, id, cx) {
        block.clear_selection();
    }
}

/// The height of a box with `block` that is not higher than `most`.
pub(super) fn lines_height(ui: &Ui, block: &mut TextBlock, width: f32, most: f32) -> f32 {
    let inner = block.lay_out(ui, width - 2.0 * PAD.x);
    let row = block.row_height();
    // The last line is cut in half: there is more.
    let most = ((most / row).floor() - 0.5) * row;
    inner.min(most) + 2.0 * PAD.y
}

/// Lines on a dark ground, which scroll when they are many.
pub(super) fn paint_lines(
    ui: &mut Ui,
    block: &mut TextBlock,
    rect: Rect,
    id: Id,
    name: &str,
    follow: bool,
    cx: &mut Cx<'_>,
) {
    let radius = CornerRadius::same(10);
    ui.painter().rect_filled(rect, radius, kit::CODE);
    let inner = rect.shrink2(egui::vec2(0.0, PAD.y));
    let mut place = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    place.set_clip_rect(ui.clip_rect().intersect(rect));
    if block.height() > inner.height() + 0.5 {
        cx.boxes.push(rect);
        egui::ScrollArea::vertical()
            .min_scrolled_height(0.0)
            .id_salt(id.with("scroll"))
            .auto_shrink([false, false])
            .stick_to_bottom(follow)
            .show(&mut place, |ui| {
                let size = egui::vec2(inner.width(), block.height());
                let (content, _) = ui.allocate_exact_size(size, Sense::hover());
                scroll_by_keyboard(ui, rect, id.with("keys"), name, cx);
                let outer = cx.selecting.take();
                paint_block(ui, block, content.min + egui::vec2(PAD.x, 0.0), id, cx);
                // The box scrolls with the selection, not the conversation.
                if let Some(beyond) = std::mem::replace(&mut cx.selecting, outer) {
                    if beyond != 0.0 {
                        ui.scroll_with_delta(egui::vec2(0.0, -beyond * 0.3));
                        ui.ctx().request_repaint();
                    }
                }
            });
    } else {
        let at = inner.min + egui::vec2(PAD.x, 0.0);
        paint_block(&mut place, block, at, id, cx);
    }
    let at = egui::pos2(rect.right() - 28.0, rect.top() + 4.0);
    paint_copy(ui, block, (rect, at), id.with("copy"), name, cx);
}

/// Lets the keyboard scroll the box at `rect`, from inside of its scroll
/// area.
pub(super) fn scroll_by_keyboard(ui: &mut Ui, rect: Rect, id: Id, name: &str, cx: &mut Cx<'_>) {
    let response = ui.interact(rect, id, Sense::focusable_noninteractive());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ScrollView, true, name));
    cx.stop(id);
    if response.gained_focus() {
        cx.reveal = Some((rect.y_range(), false));
    }
    if !response.has_focus() {
        return;
    }
    let filter = egui::EventFilter {
        vertical_arrows: true,
        ..egui::EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
    let ring = ui.painter().with_clip_rect(rect);
    theme::paint_inside_focus_ring(&ring, rect, CornerRadius::same(6));
    let page = (rect.height() - 40.0).max(40.0);
    let keys = [
        (Key::ArrowUp, 36.0),
        (Key::ArrowDown, -36.0),
        (Key::PageUp, page),
        (Key::PageDown, -page),
        (Key::Home, 1.0e7),
        (Key::End, -1.0e7),
    ];
    for (key, delta) in keys {
        if cx.active && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key)) {
            let none = egui::style::ScrollAnimation::none();
            ui.scroll_with_delta_animation(egui::vec2(0.0, delta), none);
        }
    }
}

/// An answer that can be copied: it is complete and has text.
fn is_answer(item: &Item) -> bool {
    match &item.kind {
        ItemKind::Answer(answer) => {
            item.state != ItemState::Running && !answer.text.trim().is_empty()
        }
        _ => false,
    }
}

/// What a message of the user says, as it is shown.
pub(super) fn user_words(user: &made_chat::UserMessage, conversation: &Conversation) -> String {
    let mut text = String::new();
    if let Some(command) = &user.command {
        let commands = conversation.commands();
        let known = commands.iter().find(|known| known.id == *command);
        let name = known.map_or(command.as_str(), |known| known.name.as_str());
        text = format!("/{} ", name.trim_start_matches('/'));
    }
    text.push_str(&user.text);
    readable(text.trim_end())
}

/// Says when an answer was finished, beside the control that copies it at
/// `place`: in its line, or else in the room below the answer.
fn paint_when(ui: &Ui, words: &str, place: Rect, own_line: bool) {
    let (font, color) = (kit::font(WHEN), theme::TEXT_TERTIARY);
    if own_line {
        let at = egui::pos2(place.right() + 6.0, place.center().y);
        let room = ui.clip_rect().right() - at.x - 8.0;
        kit::text(ui, at, words, font, color, room);
    } else {
        let at = egui::pos2(place.left() - 6.0, place.top() + 12.0 + WHEN_BELOW);
        kit::text_before(ui, at, words, font, color);
    }
}

/// The control that copies `text`, all of the answer in `whole` as the agent
/// wrote it. It shows while the answer is pointed at or the keyboard is on it.
fn paint_copy_answer(
    ui: &Ui,
    text: &str,
    whole: Rect,
    place: Rect,
    own_line: bool,
    id: Id,
    cx: &mut Cx<'_>,
) {
    let (response, pressed) = row_button(ui, place, id, "Copy answer", cx);
    let focused = response.has_focus();
    if pressed {
        ui.ctx().copy_text(text.to_owned());
        ui.ctx().data_mut(|data| data.insert_temp(id, cx.now));
        ui.ctx().request_repaint_after(Duration::from_millis(1250));
    }
    let lit = response.hovered() || focused;
    if !lit && !ui.rect_contains_pointer(whole) {
        return;
    }
    let radius = CornerRadius::same(7);
    if lit || !own_line {
        ui.painter().rect_filled(place, radius, kit::SOFT);
    }
    let copied = ui.ctx().data(|data| data.get_temp::<f64>(id));
    let copied = copied.is_some_and(|at| cx.now - at < 1.2);
    let (icon, color) = match (copied, lit) {
        (true, _) => (LineIcon::Check, theme::ACCENT),
        (_, true) => (LineIcon::Copy, theme::TEXT_PRIMARY),
        _ => (LineIcon::Copy, theme::TEXT_TERTIARY),
    };
    paint_line_icon(ui.painter(), place.center(), 15.0, icon, color);
    if focused {
        theme::paint_inside_focus_ring(ui.painter(), place, radius);
    }
    response.on_hover_text(if copied { "Copied" } else { "Copy answer" });
}

/// The control that copies a box, with its corner at `at`, while the pointer is
/// in `rect` or the keyboard on it.
fn paint_copy(
    ui: &Ui,
    block: &TextBlock,
    (rect, at): (Rect, Pos2),
    id: Id,
    name: &str,
    cx: &mut Cx<'_>,
) {
    let corner = Rect::from_min_size(at, egui::Vec2::splat(24.0));
    let name = format!("Copy {}", name.to_lowercase());
    let (response, pressed) = row_button(ui, corner, id, &name, cx);
    let focused = response.has_focus();
    if pressed {
        ui.ctx().copy_text(block.text().to_owned());
        ui.ctx().data_mut(|data| data.insert_temp(id, cx.now));
        ui.ctx().request_repaint_after(Duration::from_millis(1250));
    }
    if !ui.rect_contains_pointer(rect) && !focused {
        return;
    }
    let radius = CornerRadius::same(6);
    ui.painter().rect_filled(corner, radius, theme::BG_ELEVATED);
    let copied = ui.ctx().data(|data| data.get_temp::<f64>(id));
    let icon = if copied.is_some_and(|at| cx.now - at < 1.2) {
        LineIcon::Check
    } else {
        LineIcon::Copy
    };
    let color = if response.hovered() || focused {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_TERTIARY
    };
    paint_line_icon(ui.painter(), corner.center(), 15.0, icon, color);
    if focused {
        theme::paint_inside_focus_ring(ui.painter(), corner, radius);
    }
}

/// Gives the keyboard on after a document that had it.
fn pass_focus(ui: &Ui, forward: bool, before: Option<Stop>) {
    ui.memory_mut(|memory| match before {
        _ if forward => memory.move_focus(egui::FocusDirection::Next),
        Some(Stop(id)) => memory.request_focus(id),
        None => {}
    });
    ui.ctx().request_repaint();
}

/// Does what the user asked for in a document that is painted from `top` on.
fn take_output(output: DocumentOutput, top: f32, cx: &mut Cx<'_>) {
    if output.selecting.is_some() {
        cx.selecting = output.selecting;
    }
    if let Some(reveal) = output.reveal {
        let range = Rangef::new(reveal.range.min + top, reveal.range.max + top);
        cx.reveal = Some((range, reveal.to_top));
    }
    let raw = output.raw.filter(|_| output.link.is_some());
    if let Some((path, line)) = raw.and_then(|raw| leads_to(&classify(&raw), cx.folder)) {
        cx.intents.push(ChatIntent::OpenFile { path, line });
        return;
    }
    match output.link {
        Some(LinkActivation::Web(address)) => cx.intents.push(ChatIntent::OpenLink(address)),
        Some(LinkActivation::Notice(words)) => cx.note = Some(words),
        Some(LinkActivation::File(_)) | None => {}
    }
}

/// The time until text that waits may be drawn.
pub(super) fn next_text(since: f64) -> Duration {
    let whole = TEXT_INTERVAL.as_secs_f64();
    Duration::from_secs_f64((whole - since).clamp(0.001, whole))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_names_a_line_in_either_way() {
        let mut path = PathBuf::from("/w/src/main.rs:42:7");
        assert_eq!(line_of(&mut path, None), Some(42));
        assert_eq!(path, PathBuf::from("/w/src/main.rs"));
        let mut path = PathBuf::from("/w/src/main.rs");
        assert_eq!(line_of(&mut path, Some("L7-L9")), Some(7));
        assert_eq!(line_of(&mut path, None), None);
    }

    #[test]
    fn a_growing_output_reads_as_if_it_had_come_at_once() {
        // One color goes on over the end of a line.
        let whole = "one\r\ntwo 10%\rtwo 90%\n\u{1b}[32mthree\nfo\u{1b}[0mur \u{1b}[7mfive";
        let mut output = Output::default();
        let mut block = TextBlock::new(Style::code());
        for piece in whole.split_inclusive(|_| true) {
            output.push(piece);
            fill_output(&mut block, &output);
        }
        assert_eq!(block.text(), "one\ntwo 90%\nthree\nfour five");
        let mut at_once = TextBlock::new(Style::code());
        fill_output(&mut at_once, &output);
        let colored = |block: &TextBlock| {
            let (colors, grounds) = block.tones();
            let of = |parts: &[(std::ops::Range<usize>, Color32)]| {
                let letters = parts.iter().flat_map(|(part, color)| {
                    let text = block.text()[part.clone()].chars();
                    text.map(|letter| (letter, *color)).collect::<Vec<_>>()
                });
                letters
                    .filter(|(letter, _)| *letter != '\n')
                    .collect::<Vec<_>>()
            };
            (of(colors), of(grounds))
        };
        let (colors, grounds) = colored(&block);
        assert_eq!((colors.clone(), grounds.clone()), colored(&at_once));
        let written =
            |parts: &[(char, Color32)]| parts.iter().map(|part| part.0).collect::<String>();
        assert_eq!(written(&colors), "threefofive");
        assert_eq!(written(&grounds), "five");
    }

    #[test]
    fn an_output_without_its_middle_says_so() {
        let mut output = Output::default();
        for number in 0..60_000 {
            output.push(&format!("line {number}\n"));
        }
        let mut block = TextBlock::new(Style::code());
        fill_output(&mut block, &output);
        assert!(block.text().starts_with("line 0\n"));
        assert!(block.text().contains(" not kept …"));
        assert!(block.text().trim_end().ends_with("line 59999"));
    }
}
