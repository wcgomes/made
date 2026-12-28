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
    self, Color32, CornerRadius, FontId, Id, Key, Pos2, Rangef, Rect, Sense, Stroke, StrokeKind, Ui,
};
use made_chat::{
    Conversation, Diff, FileChangeKind, Image, ImageSource, Item, ItemKind, ItemState, NoticeKind,
    Output, QuestionRecord, StepState, TaskId, ToolUse, Written,
};
use made_explorer::markup::links::{FileRef, PathBase};

use super::changes::{self, Changed};
use super::escape::{one_line, path, plain, readable, reveal, Shown};
use super::images::{Images, Look};
use super::text_block::{Style, TextBlock};
use super::words::{self, Phrase};
use super::{ChatIntent, TEXT_INTERVAL};
use crate::browser::is_page;
use crate::diff_view::CellKind;
use crate::rendered_images::{data_address_bytes, Named};
use crate::rendered_view::document::{Document, DocumentOutput};
use crate::rendered_view::{LinkActivation, RenderedParams};
use crate::theme::{self, IconGlyph};

pub(super) const HEAD: f32 = 26.0;
/// Where the words of a line begin, and with them what opens below it.
pub(super) const INDENT: f32 = 24.0;
const PAD: egui::Vec2 = egui::vec2(12.0, 8.0);
/// Controls this far outside of the screen can be reached with Tab.
pub(super) const REACH: f32 = 160.0;
/// Lines of an error that show without opening the call.
const ERROR_LINES: usize = 6;
/// Largest place of an image.
const IMAGE: egui::Vec2 = egui::vec2(420.0, 280.0);
const IMAGE_WAITING: egui::Vec2 = egui::vec2(180.0, 96.0);
/// Text of a change that is compared in the frame; more goes to a thread.
const COMPARE_HERE: usize = 48 * 1024;
/// How often an output that lost its middle is read again while it grows.
const CUT_OUTPUT: f64 = 0.25;
const ROW: f32 = 24.0;

/// What the parts of a frame share.
pub(super) struct Cx<'a> {
    pub(super) conversation: &'a Conversation,
    pub(super) folder: &'a Path,
    pub(super) browser: bool,
    pub(super) mark: Option<crate::integrations::Mark>,
    pub(super) images: &'a mut Images,
    pub(super) pages: &'a mut HashMap<PathBuf, &'static str>,
    pub(super) intents: &'a mut Vec<ChatIntent>,
    /// Tells the views of a window apart.
    pub(super) serial: u64,
    pub(super) now: f64,
    pub(super) active: bool,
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
    /// The end of the corner of the view that belongs to the tab.
    pub(super) corner: f32,
    /// A task to show instead of the conversation.
    pub(super) follow: Option<TaskId>,
    /// Something to say about a link that does not open.
    pub(super) note: Option<String>,
    /// How far the selection reaches out of the screen.
    pub(super) selecting: Option<f32>,
    /// Brings this range of the screen into view, to its top when asked.
    pub(super) reveal: Option<(Rangef, bool)>,
}

/// A place of the Tab order.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Stop(pub(super) Id);

impl Cx<'_> {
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
    /// A message of the user, as wide as its text.
    Bubble(TextBlock),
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
    /// Words of the interface.
    Label(String, Color32),
    /// The words after what was cut off.
    Ending(&'static str, Color32),
    /// A line between two parts of the conversation.
    Rule(String),
    File {
        path: PathBuf,
        name: String,
        note: String,
    },
    Page(PathBuf),
    Follow(TaskId),
    Steps(Vec<(StepState, String)>),
    Chosen(Vec<(bool, String)>),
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
}

fn part(content: Content, gap: f32, indent: f32) -> Part {
    Part {
        content,
        gap,
        indent,
        top: 0.0,
        height: 0.0,
        known: false,
    }
}

fn label(words: impl Into<String>, color: Color32) -> Content {
    Content::Label(words.into(), color)
}

/// The line of an item that opens.
struct Head {
    words: Phrase,
    thinking: bool,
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
        ItemKind::User(user) => lines(user.text.len(), 14.0, 21.0) + 2.0 * PAD.y,
        ItemKind::Answer(answer) => lines(answer.text.len(), 14.0, 24.0),
        ItemKind::Thinking(_) | ItemKind::Unknown(_) => HEAD,
        ItemKind::Tool(tool) => HEAD + if tool.error.is_some() { 22.0 } else { 0.0 },
        ItemKind::Plan(plan) => lines(plan.text.len(), 14.0, 24.0) + plan.steps.len() as f32 * ROW,
        ItemKind::Question(record) => record.questions.len() as f32 * 60.0,
        ItemKind::Notice(notice) => lines(notice.text.len(), 12.5, 18.0),
    }
}

/// Room above `item`, after the one before it.
pub(super) fn gap(before: Option<&Item>, item: &Item) -> f32 {
    let line = |item: &Item| matches!(item.kind, ItemKind::Tool(_) | ItemKind::Thinking(_));
    match before {
        None => 0.0,
        Some(_) if matches!(item.kind, ItemKind::User(_)) => 28.0,
        Some(before) if matches!(before.kind, ItemKind::User(_)) => 20.0,
        Some(before) if line(before) && line(item) => 0.0,
        Some(before) if line(before) || line(item) => 10.0,
        Some(_) => 16.0,
    }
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
            fold_height: 0.0,
            open: 0.0,
            width: 0.0,
        };
        body.build(item, cx);
        body
    }

    /// Takes what changed in the item since the last frame.
    fn update(&mut self, item: &Item, cx: &mut Cx<'_>) {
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
            // Only words about the item change: what is laid out stays.
            self.head = head(item, cx.folder);
            self.set_ending(item);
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
                    self.head = head(item, cx.folder);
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
        self.head = head(item, cx.folder);
        self.can_open = matches!(item.kind, ItemKind::Tool(_));
        self.rest.clear();
        match &item.kind {
            ItemKind::User(user) => {
                let mut text = String::new();
                if let Some(command) = &user.command {
                    let commands = cx.conversation.commands();
                    let known = commands.iter().find(|known| known.id == *command);
                    let name = known.map_or(command.as_str(), |known| known.name.as_str());
                    text = format!("/{} ", name.trim_start_matches('/'));
                }
                text.push_str(&user.text);
                let text = readable(text.trim_end());
                if !text.is_empty() {
                    let block = TextBlock::of(Style::reading(theme::TEXT_PRIMARY), &text);
                    self.rest.push(part(Content::Bubble(block), 0.0, 0.0));
                }
                self.add_images(&user.images, true);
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
                    self.rest.push(part(Content::Block(block), 2.0, INDENT));
                }
                self.add_images(&tool.images, false);
                for change in &tool.changes {
                    if is_page(&change.path) && change.kind != FileChangeKind::Deleted {
                        let page = Content::Page(cx.folder.join(change.path.as_path()));
                        self.rest.push(part(page, 5.0, INDENT));
                    }
                }
            }
            ItemKind::Plan(plan) => {
                self.rest
                    .push(part(label("Plan", theme::TEXT_TERTIARY), 0.0, 0.0));
                if !plan.text.is_empty() {
                    let doc = Box::new(Doc::of(&plan.text));
                    self.rest.push(part(Content::Doc(doc), 6.0, 0.0));
                }
                if !plan.steps.is_empty() {
                    let steps = plan.steps.iter();
                    let steps = steps.map(|step| (step.state, one_line(&step.text, 400)));
                    self.rest
                        .push(part(Content::Steps(steps.collect()), 2.0, 0.0));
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
        let (color, mark) = match notice.kind {
            NoticeKind::Compaction => {
                let words = if text.is_empty() {
                    "Earlier messages were summarized".to_owned()
                } else {
                    one_line(&text, 200)
                };
                self.rest.push(part(Content::Rule(words), 0.0, 0.0));
                return;
            }
            NoticeKind::Information => (theme::TEXT_TERTIARY, ""),
            NoticeKind::Warning => (theme::WARNING, "Warning: "),
            NoticeKind::Limit => (theme::WARNING, "Limit: "),
            NoticeKind::Error => (theme::ERROR, "Error: "),
        };
        let block = TextBlock::of(Style::small(color), &format!("{mark}{text}"));
        self.rest.push(part(Content::Block(block), 0.0, 0.0));
    }

    fn build_question(&mut self, record: &QuestionRecord, state: ItemState) {
        for (index, question) in record.questions.iter().enumerate() {
            let mut replies = record.replies.iter();
            let reply = replies.find(|reply| reply.question == question.id);
            let style = Style::reading(theme::TEXT_PRIMARY);
            let block = TextBlock::of(style, &readable(&question.text));
            let gap = if index == 0 { 0.0 } else { 12.0 };
            self.rest.push(part(Content::Block(block), gap, 0.0));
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
                let words = if state == ItemState::Running && !record.skipped {
                    "Waiting for your answer"
                } else {
                    "Not answered"
                };
                chosen.push((false, words.to_owned()));
            }
            self.rest.push(part(Content::Chosen(chosen), 2.0, 0.0));
        }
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
                let doc = Box::new(Doc::of(&thinking.text));
                fold.push(part(Content::Doc(doc), 2.0, INDENT));
            }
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
            ToolUse::Read(file) => fold.push(file_part(file, String::new(), cx.folder)),
            _ => {}
        }
        for change in &tool.changes {
            let note = match changes::counts(&change.diff) {
                // The line of the call says it already.
                Some(_) if tool.changes.len() == 1 => String::new(),
                Some((added, removed)) => format!("+{added} -{removed}"),
                None => "The agent did not say what changed".to_owned(),
            };
            fold.push(file_part(&change.path, note, cx.folder));
            fold.extend(change_part(&change.diff));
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
    /// item. `open` is how far the fold is open.
    pub(super) fn lay_out(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        width: f32,
        visible: Rangef,
        open: f32,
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
        stack.lay_out(&mut self.rest, ui, cx);
        if self.head.is_some() && !self.rest.is_empty() {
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
            for image in doc.document.images() {
                let source = match image.named() {
                    Named::Web(address) => ImageSource::Remote(address.into()),
                    Named::File(Some(file)) => ImageSource::File(target(file, cx.folder).into()),
                    Named::File(None) => ImageSource::Missing,
                    Named::Data(address) => {
                        data_address_bytes(address).map_or(ImageSource::Missing, |bytes| {
                            ImageSource::Data {
                                media_type: "image/*".into(),
                                bytes: bytes.into(),
                            }
                        })
                    }
                };
                found.push(Image { source, name: None });
            }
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
            part.paint(ui, origin, self.width, part_id, cx);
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
        for part in parts {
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
fn target(file: &FileRef, folder: &Path) -> PathBuf {
    let mut at = match file.base {
        PathBase::Document => folder.to_path_buf(),
        PathBase::Root => PathBuf::from("/"),
    };
    for _ in 0..file.up {
        at.pop();
    }
    at.join(&file.path)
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

fn file_part(file: &Path, note: String, folder: &Path) -> Part {
    let content = Content::File {
        path: folder.join(file),
        name: path(file, folder),
        note,
    };
    part(content, 4.0, INDENT)
}

fn changed(changed: Changed) -> Content {
    Content::Lines {
        block: changed.block,
        name: "Change",
        follow: false,
    }
}

fn change_part(diff: &Diff) -> Option<Part> {
    let size = match diff {
        Diff::Patch(text) => text.len(),
        Diff::Texts { before, after } => before.len() + after.len(),
        Diff::Unknown => return None,
    };
    if size > COMPARE_HERE {
        let (sender, result) = mpsc::channel();
        let wake = crate::wake::ambient();
        let owned = diff.clone();
        let started = std::thread::Builder::new()
            .name("made-chat-diff".to_owned())
            .spawn(move || {
                if let Some(changed) = changes::build(&owned) {
                    // The item may be closed already.
                    let _ = sender.send(changed);
                }
                drop(sender);
                wake.wake();
            });
        if started.is_ok() {
            return Some(part(Content::Comparing(result), 2.0, INDENT));
        }
    }
    changes::build(diff).map(|found| part(changed(found), 2.0, INDENT))
}

/// Writes an output into its block, from the first line that may differ.
pub(super) fn fill_output(block: &mut TextBlock, output: &Output) {
    if output.dropped() > 0 {
        block.truncate(0);
        block.push(plain(output.head()).trim_end_matches('\n'));
        let gone = theme::format_bytes(output.dropped() as u64);
        let words = format!("… {gone} not kept …");
        block.push_line(CellKind::Hunk, [None, None], &words);
        block.push(plain(output.tail()).trim_end_matches('\n'));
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
    if output.tail().is_empty() {
        block.push(&plain(&head[start..]));
    } else {
        block.push(&plain(&format!("{}{}", &head[start..], output.tail())));
    }
    // An end of line begins no line of its own.
    if output.head().ends_with('\n') && output.tail().is_empty() || output.tail().ends_with('\n') {
        block.truncate(block.lines().saturating_sub(1).max(1));
    }
}

fn head(item: &Item, folder: &Path) -> Option<Head> {
    let mut head = Head {
        words: Phrase::default(),
        thinking: false,
        state: item.state,
        counts: None,
        last: String::new(),
    };
    match &item.kind {
        ItemKind::Thinking(_) => {
            head.thinking = true;
            head.words.verb = match item.state {
                ItemState::Running => "Thinking",
                ItemState::Interrupted => "Thinking, interrupted",
                _ => "Thought",
            };
        }
        ItemKind::Tool(tool) => {
            head.words = words::tool(tool, item.state, folder);
            for change in &tool.changes {
                if let Some((added, removed)) = changes::counts(&change.diff) {
                    let sum = head.counts.get_or_insert((0, 0));
                    *sum = (sum.0 + added, sum.1 + removed);
                }
            }
            if item.state == ItemState::Running {
                let tail = tool.output.tail();
                let end = if tail.is_empty() {
                    tool.output.head()
                } else {
                    tail
                };
                head.last = last_line(end);
            }
        }
        _ => return None,
    }
    Some(head)
}

/// The last line with something in it, from the end of an output.
fn last_line(text: &str) -> String {
    let mut from = text.len().saturating_sub(2048);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let text = plain(&text[from..]);
    let last = text.lines().rev().find(|line| !line.trim().is_empty());
    one_line(last.unwrap_or_default(), 200)
}

/// The mark of a state. Each has its own shape.
pub(super) fn paint_state(ui: &Ui, center: Pos2, state: ItemState) {
    let painter = ui.painter();
    let slot = Rect::from_center_size(center, egui::Vec2::splat(14.0));
    match state {
        ItemState::Running => paint_busy(ui, center),
        ItemState::Done => {
            theme::paint_icon(painter, slot, IconGlyph::Check, theme::TEXT_DISABLED);
        }
        ItemState::Failed => theme::paint_icon(painter, slot, IconGlyph::Close, theme::ERROR),
        ItemState::Refused => {
            let stroke = Stroke::new(1.5, theme::WARNING);
            painter.circle_stroke(center, 4.5, stroke);
            let reach = egui::vec2(3.2, -3.2);
            painter.line_segment([center - reach, center + reach], stroke);
        }
        ItemState::Interrupted => {
            let square = Rect::from_center_size(center, egui::Vec2::splat(7.0));
            let stroke = Stroke::new(1.5, theme::TEXT_TERTIARY);
            painter.rect_stroke(square, CornerRadius::same(1), stroke, StrokeKind::Middle);
        }
    }
}

/// The dot of what is at work. It pulses unless motion is off.
pub(super) fn paint_busy(ui: &Ui, center: Pos2) {
    // One that nobody sees asks for no frames.
    if !ui.clip_rect().contains(center) {
        return;
    }
    let color = if super::motion(ui.ctx()) {
        crate::ui::busy_dot_color(ui)
    } else {
        theme::ACCENT
    };
    ui.painter().circle_filled(center, 3.5, color);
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
            if !head.words.end.is_empty() {
                name.push_str(", ");
                name.push_str(&head.words.end);
            }
            name.push_str(if self.open { ". Close" } else { ". Open" });
            let reach = rect.expand2(egui::vec2(8.0, 0.0));
            let (response, pressed) = row_button(ui, reach, self.id, &name, cx);
            activated = pressed;
            lit = response.hovered() || response.has_focus();
            let radius = CornerRadius::same(6);
            if lit {
                ui.painter().rect_filled(reach, radius, theme::BG_HOVER);
            }
            if response.has_focus() {
                theme::paint_inside_focus_ring(ui.painter(), reach, radius);
            }
        }
        self.paint_mark(ui, rect, lit);
        let right = self.paint_end(ui, rect);
        self.paint_words(ui, rect, right, lit);
        activated
    }

    fn paint_mark(&self, ui: &Ui, rect: Rect, lit: bool) {
        let mark = egui::pos2(rect.left() + 8.0, rect.center().y);
        let quiet = matches!(self.head.state, ItemState::Done | ItemState::Running);
        if self.can_open && quiet && (lit || self.open) && self.head.state == ItemState::Done {
            theme::paint_disclosure(ui.painter(), mark, self.open, theme::TEXT_SECONDARY);
        } else if self.head.thinking && self.head.state != ItemState::Running {
            let slot = Rect::from_center_size(mark, egui::Vec2::splat(14.0));
            theme::paint_icon(ui.painter(), slot, IconGlyph::More, theme::TEXT_DISABLED);
        } else {
            paint_state(ui, mark, self.head.state);
        }
    }

    /// The words at the right end. Returns where they begin.
    fn paint_end(&self, ui: &Ui, rect: Rect) -> f32 {
        let painter = ui.painter();
        let mut right = rect.right();
        let mut put = |text: String, font: FontId, color: Color32, gap: f32| {
            let galley = painter.layout_no_wrap(text, font, color);
            right -= galley.size().x;
            let at = egui::pos2(right, rect.center().y - galley.size().y / 2.0);
            painter.galley(at, galley, color);
            right -= gap;
        };
        if !self.head.words.end.is_empty() {
            let color = match self.head.state {
                ItemState::Failed => theme::ERROR,
                ItemState::Refused => theme::WARNING,
                _ => theme::TEXT_TERTIARY,
            };
            let font = crate::render::document_font(12.0, false, false);
            put(self.head.words.end.clone(), font, color, 12.0);
        }
        if let Some((added, removed)) = self.head.counts {
            let font = FontId::monospace(11.5);
            put(format!("-{removed}"), font.clone(), theme::ERROR, 8.0);
            put(format!("+{added}"), font, theme::SUCCESS, 12.0);
        }
        right
    }

    fn paint_words(&self, ui: &Ui, rect: Rect, right: f32, lit: bool) {
        let painter = ui.painter();
        let center = rect.center().y;
        let font = crate::render::document_font(13.0, false, false);
        let words = &self.head.words;
        let color = if lit {
            theme::TEXT_SECONDARY
        } else {
            theme::TEXT_TERTIARY
        };
        let left = rect.left() + INDENT;
        let verb = painter.layout_no_wrap(words.verb.to_owned(), font.clone(), color);
        let from = left + verb.size().x + 7.0;
        painter.galley(egui::pos2(left, center - verb.size().y / 2.0), verb, color);
        let room = right - from;
        if words.object.is_empty() || room < 8.0 {
            return;
        }
        let font = if words.code {
            FontId::monospace(12.0)
        } else {
            font
        };
        let color = if lit {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        let object = words.object.as_str();
        let galley =
            theme::paint_ellipsized_centered(painter, from, center, object, font, color, room);
        let rest = room - galley.size().x - 14.0;
        if !self.head.last.is_empty() && rest > 80.0 {
            theme::paint_ellipsized_centered(
                painter,
                right - rest,
                center,
                self.head.last.as_str(),
                FontId::monospace(11.0),
                theme::TEXT_DISABLED,
                rest,
            );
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
        let height = match &mut self.content {
            Content::Doc(doc) => return doc.lay_out(ui, width, visible),
            Content::Block(block) => block.lay_out(ui, width),
            Content::Bubble(block) => {
                block.lay_out(ui, (width * 0.86 - 2.0 * PAD.x).max(60.0)) + 2.0 * PAD.y
            }
            Content::Lines { block, .. } => {
                lines_height(ui, block, width, (cx.screen * 0.6).clamp(120.0, 420.0))
            }
            Content::Images { images, .. } => {
                let mut rows = Rows::new(width);
                for image in images.iter() {
                    rows.place(image_size(cx.images.look(ui.ctx(), &image.source), width));
                }
                rows.at.y + rows.row
            }
            Content::Label(..) | Content::Ending(..) => 20.0,
            Content::Page(_) => 28.0,
            Content::Steps(steps) => steps.len() as f32 * ROW,
            Content::Chosen(chosen) => chosen.len() as f32 * ROW,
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
            Content::Bubble(block) => {
                let size = egui::vec2(block.used_width() + 2.0 * PAD.x, rect.height());
                let bubble =
                    Rect::from_min_size(egui::pos2(rect.right() - size.x, rect.top()), size);
                let radius = CornerRadius::same(10);
                ui.painter().rect_filled(bubble, radius, theme::BG_ELEVATED);
                paint_block(ui, block, bubble.min + PAD, id, cx);
            }
            Content::Lines {
                block,
                name,
                follow,
            } => paint_lines(ui, block, rect, id, name, *follow, cx),
            Content::Images { images, right } => {
                let mut rows = Rows::new(rect.width());
                let placed: Vec<(Look, Rect)> = images
                    .iter()
                    .map(|image| {
                        let look = cx.images.look(ui.ctx(), &image.source);
                        let size = image_size(look, rect.width());
                        (look, Rect::from_min_size(rows.place(size), size))
                    })
                    .collect();
                for (index, (image, (look, place))) in images.iter().zip(&placed).enumerate() {
                    let mut at = place.translate(rect.min.to_vec2());
                    if *right {
                        let row = placed.iter().filter(|(_, of)| of.top() == place.top());
                        let end = row.map(|(_, of)| of.right()).fold(0.0, f32::max);
                        at = at.translate(egui::vec2(rect.width() - end, 0.0));
                    }
                    paint_image(ui, image, *look, at, id.with(index), cx);
                }
            }
            Content::Label(words, color) => {
                let font = crate::render::document_font(12.5, false, false);
                paint_words(ui, rect, words, font, *color);
            }
            Content::Ending(words, color) => {
                let font = crate::render::document_font(12.5, false, false);
                paint_words(ui, rect, words, font, *color);
            }
            Content::Rule(words) => paint_rule(ui, rect, words),
            Content::File { path, name, note } => {
                let action = format!("Open {name}");
                if link_row(ui, rect, id, name, note, &action, cx) {
                    cx.intents.push(ChatIntent::OpenFile {
                        path: path.clone(),
                        line: None,
                    });
                }
            }
            Content::Page(path) => paint_page(ui, path, rect, id, cx),
            Content::Follow(task) => {
                let state = cx.conversation.task(task).map(|task| task.state);
                let note = state.map_or("", words::task_state);
                if link_row(ui, rect, id, "Show its work", note, "Show its work", cx) {
                    cx.follow = Some(task.clone());
                }
            }
            Content::Steps(steps) => {
                for (row, (state, words)) in rows(rect).zip(steps.iter()) {
                    paint_step(ui, row, *state, words);
                }
            }
            Content::Chosen(chosen) => {
                for (mut row, (answered, words)) in rows(rect).zip(chosen.iter()) {
                    let mut color = theme::TEXT_TERTIARY;
                    if *answered {
                        let at = egui::pos2(row.left() + 8.0, row.center().y);
                        let mark = Rect::from_center_size(at, egui::Vec2::splat(14.0));
                        theme::paint_icon(ui.painter(), mark, IconGlyph::Check, theme::ACCENT);
                        color = theme::TEXT_SECONDARY;
                        row.min.x += INDENT;
                    }
                    let font = crate::render::document_font(13.5, false, false);
                    paint_words(ui, row, words, font, color);
                }
            }
            Content::Comparing(_) => {
                let font = crate::render::document_font(12.5, false, false);
                paint_words(ui, rect, "Comparing…", font, theme::TEXT_TERTIARY);
            }
        }
    }
}

fn rows(rect: Rect) -> impl Iterator<Item = Rect> {
    (0..).map(move |index| {
        let at = rect.min + egui::vec2(0.0, index as f32 * ROW);
        Rect::from_min_size(at, egui::vec2(rect.width(), ROW))
    })
}

fn paint_words(ui: &Ui, rect: Rect, words: &str, font: FontId, color: Color32) {
    let (left, center) = (rect.left(), rect.center().y);
    let width = rect.width();
    theme::paint_ellipsized_centered(ui.painter(), left, center, words, font, color, width);
}

/// Places sizes beside and below each other.
struct Rows {
    width: f32,
    at: Pos2,
    row: f32,
}

impl Rows {
    const GAP: f32 = 8.0;

    fn new(width: f32) -> Self {
        Self {
            width,
            at: Pos2::ZERO,
            row: 0.0,
        }
    }

    fn place(&mut self, size: egui::Vec2) -> Pos2 {
        if self.at.x > 0.0 && self.at.x + size.x > self.width {
            self.at = egui::pos2(0.0, self.at.y + self.row + Self::GAP);
            self.row = 0.0;
        }
        let place = self.at;
        self.at.x += size.x + Self::GAP;
        self.row = self.row.max(size.y);
        place
    }
}

fn image_size(look: Look, width: f32) -> egui::Vec2 {
    match look {
        Look::Shown(_, size) => {
            let most = IMAGE.x.min(width) / size.x;
            let scale = most.min(IMAGE.y / size.y).min(1.0);
            (size * scale).max(egui::Vec2::splat(24.0))
        }
        Look::Unasked => egui::vec2(IMAGE.x.min(width), 40.0),
        Look::Missing => egui::vec2(IMAGE.x.min(width), 32.0),
        Look::Waiting => egui::vec2(IMAGE_WAITING.x.min(width), IMAGE_WAITING.y),
    }
}

fn paint_image(ui: &mut Ui, image: &Image, look: Look, rect: Rect, id: Id, cx: &mut Cx<'_>) {
    let radius = CornerRadius::same(6);
    let name = image.name.as_ref().map(|name| one_line(name, 80));
    let words = |ui: &Ui, text: &str, rect: Rect| {
        ui.painter().rect_filled(rect, radius, theme::BG_DEEP);
        let font = crate::render::document_font(12.5, false, false);
        let rect = rect.shrink2(egui::vec2(10.0, 0.0));
        paint_words(ui, rect, text, font, theme::TEXT_TERTIARY);
    };
    match look {
        Look::Waiting => words(ui, "Loading image…", rect),
        Look::Missing => {
            let text = name.map_or("An image cannot be shown".to_owned(), |name| {
                format!("The image {name} cannot be shown")
            });
            words(ui, &text, rect);
        }
        Look::Unasked => {
            let ImageSource::Remote(address) = &image.source else {
                return;
            };
            words(ui, "", rect);
            let rest = address
                .split_once("://")
                .map_or(&**address, |(_, rest)| rest);
            let host = rest.split('/').next().unwrap_or_default();
            let mut left = rect;
            left.max.x -= 96.0;
            words(ui, &format!("Image from {}", one_line(host, 80)), left);
            let at = egui::pos2(left.right(), rect.center().y - 12.0);
            if small_button(ui, at, "Load image", id, cx).1 {
                cx.images.ask(address);
                cx.intents.push(ChatIntent::LoadImage(address.to_string()));
            }
        }
        Look::Shown(texture, _) => {
            let label = name.map_or("Open image".to_owned(), |name| format!("Open image {name}"));
            let (response, open) = row_button(ui, rect, id, &label, cx);
            egui::Image::new((texture, rect.size()))
                .corner_radius(radius)
                .paint_at(ui, rect);
            let line = if response.hovered() {
                theme::BORDER_CONTROL
            } else {
                theme::BORDER
            };
            let stroke = Stroke::new(1.0, line);
            ui.painter()
                .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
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

/// Names a shared control for a screen reader and puts it into the Tab order.
pub(super) fn named(
    action: theme::ActionResponse,
    name: &str,
    cx: &mut Cx<'_>,
) -> theme::ActionResponse {
    let enabled = action.response.enabled();
    action
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    cx.stop(action.response.id);
    action
}

/// A quiet button. Returns its width and whether it was activated.
pub(super) fn small_button(
    ui: &mut Ui,
    at: Pos2,
    words: &str,
    id: Id,
    cx: &mut Cx<'_>,
) -> (f32, bool) {
    let rect = Rect::from_min_size(at, egui::vec2(400.0, 24.0));
    let layout = egui::Layout::left_to_right(egui::Align::Min);
    let mut place = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    let gap = theme::BG_CARD;
    let action = theme::quiet_secondary_action(&mut place, id, words, 24.0, true, gap);
    let action = named(action, words, cx);
    if action.response.gained_focus() && !action.response.clicked() {
        cx.reveal = Some((action.response.rect.y_range(), false));
    }
    (place.min_rect().width(), action.activated)
}

fn paint_page(ui: &mut Ui, path: &Path, rect: Rect, id: Id, cx: &mut Cx<'_>) {
    let mut at = rect.min;
    if cx.browser {
        let (width, pressed) = small_button(ui, at, "Open page", id.with("page"), cx);
        at.x += width + 6.0;
        if pressed {
            cx.pages.remove(path);
            cx.intents.push(ChatIntent::OpenPage(path.to_path_buf()));
        }
    }
    let (width, pressed) = small_button(ui, at, "Open source", id.with("source"), cx);
    at.x += width + 10.0;
    if pressed {
        cx.intents.push(ChatIntent::OpenFile {
            path: path.to_path_buf(),
            line: None,
        });
    }
    if let Some(why) = cx.pages.get(path) {
        let place = rect.with_min_x(at.x.min(rect.right()));
        let font = FontId::proportional(12.5);
        let job = theme::ellipsized_job(*why, font, theme::WARNING, place.width());
        let galley = ui.painter().layout_job(job);
        let height = galley.size().y;
        let at = egui::pos2(place.left(), place.top() + (24.0 - height) / 2.0);
        ui.painter().galley(at, galley, theme::WARNING);
        let response = ui.interact(place, id.with("why"), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, *why));
        response.on_hover_text(*why);
    }
}

fn link_row(
    ui: &Ui,
    rect: Rect,
    id: Id,
    words: &str,
    note: &str,
    name: &str,
    cx: &mut Cx<'_>,
) -> bool {
    let font = FontId::monospace(12.0);
    let room = (rect.width() - if note.is_empty() { 0.0 } else { 90.0 }).max(40.0);
    let job = theme::ellipsized_job(words, font, theme::TEXT_SECONDARY, room);
    let galley = ui.painter().layout_job(job);
    let size = galley.size();
    let place = Rect::from_min_size(rect.min, egui::vec2(size.x + 4.0, rect.height()));
    let (response, activated) = row_button(ui, place, id, name, cx);
    let color = if response.hovered() || response.has_focus() {
        theme::ACCENT
    } else {
        theme::TEXT_SECONDARY
    };
    let at = egui::pos2(rect.left(), rect.center().y - size.y / 2.0);
    ui.painter()
        .galley_with_override_text_color(at, galley, color);
    let line = [at + egui::vec2(0.0, size.y), at + size];
    let stroke = Stroke::new(1.0, color.gamma_multiply(0.5));
    ui.painter().line_segment(line, stroke);
    if response.has_focus() {
        let radius = CornerRadius::same(4);
        theme::paint_inside_focus_ring(ui.painter(), place.expand(2.0), radius);
    }
    if !note.is_empty() {
        let mut rest = rect;
        rest.min.x = place.right() + 8.0;
        let font = crate::render::document_font(12.0, false, false);
        paint_words(ui, rest, note, font, theme::TEXT_TERTIARY);
    }
    activated
}

fn paint_rule(ui: &Ui, rect: Rect, words: &str) {
    let font = crate::render::document_font(12.0, false, false);
    let room = rect.width() - 60.0;
    let job = theme::ellipsized_job(words, font, theme::TEXT_TERTIARY, room);
    let galley = ui.painter().layout_job(job);
    let size = galley.size();
    let at = rect.center() - size / 2.0;
    let stroke = Stroke::new(1.0, theme::BORDER);
    let y = rect.center().y;
    let left = Rangef::new(rect.left(), at.x - 12.0);
    let right = Rangef::new(at.x + size.x + 12.0, rect.right());
    ui.painter().hline(left, y, stroke);
    ui.painter().hline(right, y, stroke);
    ui.painter().galley(at, galley, theme::TEXT_TERTIARY);
}

fn paint_step(ui: &Ui, rect: Rect, state: StepState, words: &str) {
    let mark = egui::pos2(rect.left() + 8.0, rect.center().y);
    let painter = ui.painter();
    let mut color = theme::TEXT_TERTIARY;
    match state {
        StepState::Open => {
            painter.circle_stroke(mark, 4.5, Stroke::new(1.25, theme::BORDER_CONTROL));
            color = theme::TEXT_SECONDARY;
        }
        StepState::Running => {
            painter.circle_stroke(mark, 4.5, Stroke::new(1.25, theme::ACCENT));
            painter.circle_filled(mark, 2.0, theme::ACCENT);
            color = theme::TEXT_PRIMARY;
        }
        StepState::Done => {
            let slot = Rect::from_center_size(mark, egui::Vec2::splat(14.0));
            theme::paint_icon(painter, slot, IconGlyph::Check, theme::TEXT_TERTIARY);
        }
        StepState::Dropped => {
            let line = Rangef::new(mark.x - 4.0, mark.x + 4.0);
            painter.hline(line, mark.y, Stroke::new(1.5, theme::TEXT_DISABLED));
        }
    }
    let left = rect.left() + INDENT;
    let font = crate::render::document_font(13.5, false, false);
    let width = rect.right() - left;
    let galley = theme::paint_ellipsized_centered(painter, left, mark.y, words, font, color, width);
    if state == StepState::Dropped {
        let line = Rangef::new(left, left + galley.size().x);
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
    let radius = CornerRadius::same(6);
    ui.painter().rect_filled(rect, radius, theme::BG_DEEP);
    let inner = rect.shrink2(egui::vec2(0.0, PAD.y));
    let mut place = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    place.set_clip_rect(ui.clip_rect().intersect(rect));
    if block.height() > inner.height() + 0.5 {
        cx.boxes.push(rect);
        egui::ScrollArea::vertical()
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
    paint_copy(ui, block, rect, id.with("copy"), name, cx);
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

/// The control that copies a box, in its corner while the pointer or the
/// keyboard is there.
fn paint_copy(ui: &Ui, block: &TextBlock, rect: Rect, id: Id, name: &str, cx: &mut Cx<'_>) {
    let at = egui::pos2(rect.right() - 28.0, rect.top() + 4.0);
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
    let glyph = if copied.is_some_and(|at| cx.now - at < 1.2) {
        IconGlyph::Check
    } else {
        IconGlyph::Copy
    };
    let color = if response.hovered() || focused {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_TERTIARY
    };
    let slot = Rect::from_center_size(corner.center(), egui::Vec2::splat(16.0));
    theme::paint_icon(ui.painter(), slot, glyph, color);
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
    match output.link {
        Some(LinkActivation::Web(address)) => cx.intents.push(ChatIntent::OpenLink(address)),
        Some(LinkActivation::File(file)) => {
            let mut path = target(&file, cx.folder);
            let line = line_of(&mut path, file.fragment.as_deref());
            cx.intents.push(ChatIntent::OpenFile { path, line });
        }
        Some(LinkActivation::Notice(words)) => cx.note = Some(words),
        None => {}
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
        let whole = "one\r\ntwo 10%\rtwo 90%\n\u{1b}[32mthree\u{1b}[0m\nfour";
        let mut output = Output::default();
        let mut block = TextBlock::new(Style::code());
        for piece in whole.split_inclusive(|_| true) {
            output.push(piece);
            fill_output(&mut block, &output);
        }
        assert_eq!(block.text(), "one\ntwo 90%\nthree\nfour");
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
