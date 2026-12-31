//! The chat of an agent tab: draws a [`Conversation`] and tells the tab what
//! the user wants. It starts nothing. The only files it reads are the images
//! that the conversation names, on a thread of its own.

mod block;
mod changes;
mod code;
mod composer;
mod escape;
mod files;
mod gallery;
mod images;
mod item;
mod kit;
mod list;
mod meters;
mod models;
mod numbered;
mod options;
mod request;
mod rewind;
mod search;
mod servers;
mod status;
mod tasks;
mod text_block;
mod usage;
mod words;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Id, Key, Modifiers, Rect, Ui};
use made_chat::{
    Activity, Answer, ChatError, Conversation, Function, Image, ImageSource, ItemId, Older,
    OptionKind, PointId, Prompt, PromptId, Rewound, Scope, ServerId, TaskId, Text, Ticket,
    UserMessage, ValueId,
};

use composer::{Composer, Given};
pub use files::{FarFiles, FileLook, LocalFiles};
use files::{Files, Thing};
pub(crate) use gallery::Name as ArtifactName;
use gallery::{name_of, Artifact, Gallery, Wish};
use images::Images;
use item::{Cx, Target};
use list::{Now, Scroll, Source, Thread, COLUMN, SIDE};
use request::Requests;
use rewind::Rewind;
use search::Search;
use tasks::{OpenTask, Strip};

use crate::integrations::Mark;
use crate::theme;

/// New text shows at most this often. The tab wakes the window at this pace
/// when the connection tells of text.
pub const TEXT_INTERVAL: Duration = Duration::from_millis(33);
/// The conversation stays at least this high above the field.
const LEAST: f32 = 56.0;
/// The top right corner of the view, where the tab draws the switch, the
/// desktop control and the globe over it. The control of the artifacts stands left of them.
const CORNER: egui::Vec2 = egui::vec2(90.0, 34.0);
/// A view that is lower than this saves room for what the agent asks.
const TIGHT: f32 = 480.0;

/// What the user did, for the tab to carry out, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatIntent {
    /// A new message. It waits in the conversation's queue when the agent works.
    Send(Prompt),
    /// A message to a subagent. It goes at once.
    SendTask {
        task: TaskId,
        prompt: Prompt,
    },
    /// Sends a waiting message now.
    SendQueued(PromptId),
    /// Takes a waiting message back; the view has put it into the field when
    /// the user wanted to edit it.
    RemoveQueued(PromptId),
    Stop,
    Answer {
        ticket: Ticket,
        answer: Answer,
    },
    SetOption {
        option: OptionKind,
        value: ValueId,
    },
    StopTask(TaskId),
    /// The list of MCP servers opened.
    ListServers,
    /// Turns an MCP server on or off, in the agent.
    SwitchServer {
        server: ServerId,
        on: bool,
    },
    ReconnectServer(ServerId),
    FollowTask {
        task: TaskId,
        open: bool,
    },
    /// The files and images before the loaded messages.
    LookBack,
    LoadOlder {
        parent: Option<TaskId>,
    },
    /// The user typed after `@`. The answer goes into [`ChatContext::files`].
    FindFiles(String),
    /// A paste chord. The tab reads the clipboard and calls
    /// [`ChatView::attach_image`] or [`ChatView::insert_text`].
    Paste,
    OpenLink(String),
    /// Shows a file in Made, at a line when one is given.
    OpenFile {
        path: PathBuf,
        line: Option<u32>,
    },
    /// Shows an HTML page in the browser of the tab.
    OpenPage(PathBuf),
    /// Loads one remote image that the user asked to see. The answer goes to
    /// [`ChatView::image_loaded`].
    LoadImage(String),
    /// Shows an image of the conversation large, in Made's image view.
    OpenImage(Image),
    /// Files that the user dropped on the chat or chose for it, by absolute
    /// path. The tab gives an image to [`ChatView::attach_image`], any other
    /// to [`ChatView::insert_file`].
    AttachFiles(Vec<PathBuf>),
    /// From a state that the chat cannot help with, such as a missing sign-in.
    UseTerminal,
    /// Opens a conversation that ended again, in the chat.
    Reopen,
    /// Asks which messages can be taken back or branched at.
    ListPoints,
    /// Asks what going back to one of them would do.
    Preview(PointId),
    /// The user has read what happens and chose it.
    TakeBack {
        point: PointId,
        scope: Scope,
    },
    /// The command of an agent that takes back its last message at once. What
    /// became of it goes to [`ChatView::rewound`], as after `TakeBack` and
    /// `Restore`.
    TakeBackLast,
    Restore,
    /// Opens a copy in a new tab, whole or up to before a message.
    Branch {
        before: Option<PointId>,
        name: Option<Text>,
    },
}

/// What the view needs besides the conversation.
pub struct ChatContext<'a> {
    /// Name of the agent, for texts such as the one of an empty chat.
    pub agent: &'static str,
    /// The tab is on screen and may take the keyboard.
    pub active: bool,
    /// Files for the latest `FindFiles`, best first, relative to the folder.
    pub files: &'a [PathBuf],
    /// The query that `files` answers.
    pub files_for: &'a str,
    /// Where the agent works. Paths below it are shown without it.
    pub folder: &'a Path,
    /// Pages can be opened in the browser of the tab.
    pub browser: bool,
    /// The mark of the agent.
    pub mark: Option<Mark>,
    /// The branch that is checked out in the folder, when it is known.
    pub branch: Option<&'a str>,
    /// What the agent writes for an attached image in the text of a message,
    /// in brackets and before its number.
    pub image_form: &'static str,
}

/// State of the view of one tab: what is typed, attached, open and scrolled.
pub struct ChatView {
    serial: u64,
    thread: Thread,
    composer: Composer,
    requests: Requests,
    rewind: Rewind,
    line: status::Line,
    strip: Strip,
    /// The tasks that are open, one from within the other.
    tasks: Vec<OpenTask>,
    /// What was written to subagents whose view is closed.
    drafts: HashMap<TaskId, Composer>,
    images: Images,
    files: Files,
    gallery: Gallery,
    search: Search,
    /// Something came for the message field of the main agent.
    leaves: bool,
    /// The place of the panel over something else than the chat.
    panel: Option<Rect>,
    /// The artifact whose place is wanted and not loaded yet.
    behind: Option<(ItemId, Thing)>,
    /// Why a page that the user wanted to open did not.
    pages: HashMap<PathBuf, &'static str>,
    /// The part of the conversation whose text is selected.
    owner: Option<Id>,
    /// When new text was drawn last.
    fed: f64,
    /// Height of what is below the conversation.
    dock: f32,
    /// About a link that does not open, until something else is done.
    note: Option<String>,
    /// Why nothing reaches the agent now.
    away: Option<String>,
}

impl Default for ChatView {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        Self {
            serial,
            thread: Thread::default(),
            composer: Composer::default(),
            requests: Requests::default(),
            rewind: Rewind::default(),
            line: status::Line::default(),
            strip: Strip::default(),
            drafts: HashMap::new(),
            tasks: Vec::new(),
            images: Images::new(serial),
            files: Files::default(),
            gallery: Gallery::default(),
            search: Search::default(),
            leaves: false,
            panel: None,
            behind: None,
            pages: HashMap::new(),
            owner: None,
            fed: f64::NEG_INFINITY,
            dock: 0.0,
            note: None,
            away: None,
        }
    }
}

/// Brings the artifact that is wanted on screen, and loads the messages up to
/// it before.
fn go_back_to(behind: &mut Option<(ItemId, Thing)>, thread: &mut Thread, cx: &mut Cx<'_>) {
    let Some((item, thing)) = behind.take() else {
        return;
    };
    let conversation = cx.conversation;
    if conversation.item(&item).is_some() {
        thread.seek(item, Target::Thing(thing), cx.now);
        cx.ctx.request_repaint();
        return;
    }
    match conversation.older(None) {
        Older::No => return,
        Older::Yes => cx.intents.push(ChatIntent::LoadOlder { parent: None }),
        Older::Loading => {}
    }
    *behind = Some((item, thing));
}

/// What the parts of a frame begin with.
fn frame<'a>(
    ctx: &'a egui::Context,
    conversation: &'a Conversation,
    context: &'a ChatContext<'_>,
    (images, files, pages): (
        &'a mut Images,
        &'a mut Files,
        &'a mut HashMap<PathBuf, &'static str>,
    ),
    intents: &'a mut Vec<ChatIntent>,
    now: f64,
) -> Cx<'a> {
    Cx {
        ctx,
        conversation,
        busy: theme::ACCENT,
        folder: context.folder,
        browser: context.browser,
        form: context.image_form,
        mark: context.mark,
        images,
        files,
        pages,
        intents,
        serial: 0,
        now,
        active: context.active,
        away: None,
        feed: false,
        fed: false,
        unfed: false,
        stops: Vec::new(),
        boxes: Vec::new(),
        owner: None,
        screen: 0.0,
        corner: 0.0,
        corner_width: 0.0,
        covered: None,
        places: true,
        seek: None,
        sought: None,
        follow: None,
        unfold: false,
        wants: None,
        note: None,
        selecting: None,
        reveal: None,
        when: None,
    }
}

/// The message field that is on screen, or would be.
fn writer<'a>(tasks: &'a mut [OpenTask], main: &'a mut Composer) -> &'a mut Composer {
    match tasks.last_mut() {
        Some(open) if open.writes => &mut open.composer,
        _ => main,
    }
}

/// Whether anything may move. Made turns motion off with the system.
fn motion(ctx: &egui::Context) -> bool {
    ctx.global_style().animation_time > 0.0
}

impl ChatView {
    /// The files of the conversation are on another computer.
    pub fn read_from(&mut self, far: Arc<dyn FarFiles>) {
        self.images.far = Some(Arc::clone(&far));
        self.files.far = Some(far);
    }

    /// Why nothing reaches the agent now, if so. The conversation can be read
    /// and written on meanwhile.
    pub fn set_away(&mut self, away: Option<String>) {
        self.away = away;
    }

    /// Draws the chat into the whole of `ui`.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        conversation: &Conversation,
        context: &ChatContext<'_>,
    ) -> Vec<ChatIntent> {
        let mut intents = Vec::new();
        let rect = ui.max_rect();
        if rect.width() < 40.0 || rect.height() < 40.0 {
            return intents;
        }
        // Nothing springs back at an end: the conversation does not, and it
        // would be motion.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        let now = ui.input(|input| input.time);
        while let Some(at) = (self.tasks.iter()).position(|it| conversation.task(&it.id).is_none())
        {
            let open = self.tasks.remove(at);
            self.keep_draft(open);
        }
        if std::mem::take(&mut self.leaves) {
            while !self.tasks.is_empty() {
                self.go_back(&mut intents);
            }
        }
        let recipient = self.tasks.last_mut().and_then(|open| {
            let task = conversation.task(&open.id)?;
            let to = open.recipient(task, conversation);
            open.writes = to.is_some();
            to
        });
        self.take_keys(ui, conversation, context, &mut intents);
        self.take_dropped(ui, context, &mut intents);
        let ctx = ui.ctx().clone();
        let corner_width = self.gallery.control_width(ui);
        let corner_width = CORNER.x + corner_width.map_or(0.0, |width| width + 2.0);
        let field = self.field_id();
        let parts = (&mut self.images, &mut self.files, &mut self.pages);
        let mut cx = frame(&ctx, conversation, context, parts, &mut intents, now);
        cx.serial = self.serial;
        cx.away = self.away.as_deref();
        cx.feed = now - self.fed >= TEXT_INTERVAL.as_secs_f64() * 0.9;
        cx.owner = self.owner;
        cx.screen = rect.height();
        cx.corner = rect.top() + CORNER.y;
        cx.corner_width = corner_width;
        let base = Id::unique(("made-chat", self.serial));
        go_back_to(&mut self.behind, &mut self.thread, &mut cx);
        self.gallery.update(&mut cx);

        // What is below has the height that it had. When that changes, the
        // frame is done again before anyone sees it.
        let asked = !conversation.requests().is_empty();
        let width = (rect.width() - 2.0 * SIDE).clamp(80.0, COLUMN).round();
        let left = (rect.center().x - width / 2.0).round();
        // Where the column reaches the corner, it begins below it.
        let beside = left + width <= rect.right() - corner_width;
        let top = if beside { 0.0 } else { CORNER.y };
        let tight = rect.height() - top < TIGHT;
        let least = if asked && tight { top } else { LEAST + top };
        let most = (rect.height() - least).max(40.0);
        let dock = self.dock.min(most).round();
        let above = Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.bottom() - dock));
        let below_corner = above.with_min_y((rect.top() + top).min(above.bottom()));
        let items = conversation.items(None);
        let mut back = false;
        let panel = self.gallery.place(rect, above.bottom(), asked, &cx);
        if let Some(panel) = panel.filter(|_| self.gallery.fills) {
            // It takes the place of all else, which stays as it is.
            let wish = self.gallery.show(ui, panel, base, &mut cx);
            cx.files.step(&ctx, now);
            self.grant(wish, now, &mut intents);
            return intents;
        }
        let searched = self.tasks.last().map(|open| open.id.clone());
        cx.covered = panel.or_else(|| {
            let is_open = self.search.is_open();
            is_open.then(|| self.search.place(rect, &cx))
        });
        if let Some(open) = self.tasks.last_mut() {
            if let Some(task) = conversation.task(&open.id) {
                back = open.show(ui, above, base, task, &mut cx);
            }
        } else if items.is_empty() {
            let id = base.with("empty");
            let (agent, branch) = (context.agent, context.branch);
            status::show_empty(ui, below_corner, id, agent, branch, &mut cx);
        } else {
            let source = Source {
                items,
                older: conversation.older(None),
                parent: None,
            };
            let list = base.with("list");
            self.thread.show(ui, below_corner, list, &source, &mut cx);
        }

        // As wide as the view, for the shadows of the cards.
        let place = Rect::from_min_max(above.left_bottom(), rect.max);
        let mut below = ui.new_child(egui::UiBuilder::new().max_rect(place));
        let at_limit = self.dock >= most;
        let shown = egui::ScrollArea::vertical()
            .id_salt(base.with("dock"))
            .auto_shrink([false, false])
            .stick_to_bottom(!asked && at_limit)
            .max_height(place.height())
            .show(&mut below, |ui| {
                let column = Rect::from_min_size(
                    egui::pos2(left, ui.cursor().top()),
                    egui::vec2(width, f32::INFINITY),
                );
                let column = egui::UiBuilder::new().max_rect(column);
                ui.scope_builder(column, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if !(asked && tight) {
                        let empty = items.is_empty();
                        let note = self.note.as_deref().map(|note| (note, false));
                        let told = self.rewind.line(conversation).or(note);
                        self.line.show(ui, empty, told, &cx);
                    }
                    // While steps are left they stay in sight.
                    let working = *conversation.activity() == Activity::Working;
                    let steps = self.thread.steps();
                    let steps = steps.filter(|_| self.tasks.is_empty());
                    let now = steps.and_then(|index| Now::of(items, index, working));
                    let thread = &self.thread;
                    let opened = self.tasks.last().map(|open| &open.id);
                    self.strip
                        .show(ui, base, now.as_ref(), thread, opened, &mut cx);
                    // What is asked for gets the room that the controls leave:
                    // they must be in sight with it.
                    let rest = self.dock - self.requests.content_height();
                    let share = (most - rest).clamp(52.0, (rect.height() * 0.4).clamp(52.0, 380.0));
                    let whole = (most - rest).max(52.0);
                    let tall = rect.height();
                    self.requests.show(ui, share, whole, tall, tight, &mut cx);
                    let ended = match conversation.activity() {
                        Activity::Ended(error) => Some(error),
                        _ => None,
                    };
                    if let Some(error) = ended.filter(|_| !items.is_empty()) {
                        let id = base.with("ended");
                        status::show_trouble(ui, id, context.agent, error, &mut cx);
                        ui.add_space(10.0);
                    }
                    self.rewind.show_told(ui, base, &mut cx);
                    // A chat that never began has nothing to write to.
                    let begun = ended.is_none() || !items.is_empty() || self.composer.has_draft();
                    let stop_only = self.tasks.last().and_then(|open| {
                        if open.writes {
                            return None;
                        }
                        let task = conversation.task(&open.id)?;
                        (task.kind == made_chat::TaskKind::Subagent
                            && task.can_stop
                            && task.state == made_chat::TaskState::Running)
                            .then(|| (task.id.clone(), words::task_title(task)))
                    });
                    let writer = match self.tasks.last_mut() {
                        Some(open) => open.writes.then_some(&mut open.composer),
                        None => begun.then_some(&mut self.composer),
                    };
                    if let Some(composer) = writer {
                        let main = recipient.is_none();
                        let share = if !asked {
                            (rect.height() * 0.35).clamp(44.0, 320.0)
                        } else {
                            64.0
                        };
                        let given = Given {
                            agent: context.agent,
                            files: context.files,
                            files_for: context.files_for,
                            form: context.image_form,
                            viewport: rect,
                            to: recipient,
                        };
                        composer.show(ui, field, share, &given, &mut cx);
                        if let Some(card) = composer.card().filter(|_| main) {
                            if self.rewind.show(ui, base, card, &mut cx) {
                                composer.focus();
                            }
                        }
                    }
                    if let Some((task, name)) = stop_only {
                        let (name, enabled) = match cx.away {
                            Some(away) => (away.to_owned(), false),
                            None => (format!("Stop {name}"), true),
                        };
                        let field = field.with(task.as_str());
                        if composer::show_stop_only(ui, width, field, &name, enabled, &mut cx) {
                            cx.intents.push(ChatIntent::StopTask(task));
                        }
                    }
                    ui.add_space(if tight { 10.0 } else { 16.0 });
                });
                ui.min_rect().height()
            });
        if (shown.inner - self.dock).abs() > 0.5 {
            self.dock = shown.inner;
            ui.ctx()
                .request_discard("the message field changed its height");
        }
        self.requests.settle(ui.ctx());

        let mut wish = None;
        if let Some(panel) = panel {
            wish = self.gallery.show(ui, panel, base, &mut cx);
        } else if self.search.is_open() {
            let parent = searched.as_ref();
            if let Some((item, target)) = self.search.show(ui, rect, base, parent, &mut cx) {
                let thread = match self.tasks.last_mut() {
                    Some(open) => open.thread(),
                    None => &mut self.thread,
                };
                thread.seek(item, target, now);
            }
            if !self.search.is_open() {
                writer(&mut self.tasks, &mut self.composer).focus();
                ui.ctx().request_repaint();
            }
        }
        cx.files.step(&ctx, now);
        if let Some(wants) = cx.wants.take() {
            self.rewind.take(wants, context.agent, &mut cx);
            ui.ctx().request_repaint();
        }
        self.owner = cx.owner;
        if cx.fed {
            self.fed = now;
        }
        if cx.unfed {
            let next = item::next_text(now - self.fed);
            ui.ctx().request_repaint_after(next);
        }
        let follow = cx.follow.take();
        if let Some(note) = cx.note.take() {
            self.note = Some(note);
        } else if !intents.is_empty() {
            self.note = None;
        }
        if back {
            self.go_back(&mut intents);
        }
        self.grant(wish, now, &mut intents);
        if let Some(task) = follow {
            self.open_task(task, &mut intents);
            ui.ctx().request_repaint();
        }
        if let Some(open) = self.tasks.last_mut() {
            let sent = |intent: &ChatIntent| matches!(intent, ChatIntent::SendTask { .. });
            if intents.iter().any(sent) {
                open.thread().follow();
                ui.ctx().request_repaint();
            }
        }
        if intents
            .iter()
            .any(|intent| matches!(intent, ChatIntent::Send(_)))
        {
            while !self.tasks.is_empty() {
                self.go_back(&mut intents);
            }
            self.thread.follow();
            self.behind = None;
            self.rewind.go_on();
            ui.ctx().request_repaint();
        }
        intents
    }

    /// Shows a subagent or a command over what is shown now. One that is open
    /// already comes to the front instead.
    fn open_task(&mut self, task: TaskId, intents: &mut Vec<ChatIntent>) {
        if let Some(at) = self.tasks.iter().position(|open| open.id == task) {
            while self.tasks.len() > at + 1 {
                self.go_back(intents);
            }
            return;
        }
        intents.push(ChatIntent::FollowTask {
            task: task.clone(),
            open: true,
        });
        let draft = self.drafts.remove(&task);
        let mut open = OpenTask::new(task);
        open.composer = draft.unwrap_or_default();
        open.composer.focus();
        self.tasks.push(open);
    }

    /// Does what the user wants from the panel of artifacts.
    fn grant(&mut self, wish: Option<Wish>, now: f64, intents: &mut Vec<ChatIntent>) {
        let Some(wish) = wish else { return };
        self.gallery.close();
        self.writer().focus();
        let Wish::Place(index) = wish else { return };
        let Some(artifact) = self.gallery.at(index) else {
            return;
        };
        let (item, thing) = (artifact.item.clone(), artifact.thing.clone());
        let task = artifact.task.clone();
        if self.tasks.last().map(|open| &open.id) != task.as_ref() {
            while !self.tasks.is_empty() {
                self.go_back(intents);
            }
            if let Some(task) = task {
                self.open_task(task, intents);
            }
        }
        match self.tasks.last_mut() {
            Some(open) => open.thread().seek(item, Target::Thing(thing), now),
            None => self.behind = Some((item, thing)),
        }
    }

    /// How wide the control of the artifacts is, for the tab, which draws the
    /// controls beside it; `None` while there is none, or while the panel has
    /// the place of the chat and its controls.
    pub(crate) fn artifacts_width(&self, ui: &Ui) -> Option<f32> {
        self.gallery.control_width(ui)
    }

    /// The panel has the place of the chat and of the controls over it.
    pub(crate) fn is_filled(&self) -> bool {
        self.gallery.fills && self.gallery.is_open()
    }

    /// Draws only the panel of the artifacts over `rect`, for a conversation
    /// that something else shows. Returns whether it closed.
    pub(crate) fn show_panel(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        conversation: &Conversation,
        context: &ChatContext<'_>,
        intents: &mut Vec<ChatIntent>,
    ) -> bool {
        let ctx = ui.ctx().clone();
        let now = ui.input(|input| input.time);
        let parts = (&mut self.images, &mut self.files, &mut self.pages);
        let mut cx = frame(&ctx, conversation, context, parts, intents, now);
        cx.serial = self.serial;
        cx.screen = rect.height();
        cx.corner = rect.top() + CORNER.y;
        cx.places = false;
        self.gallery.update(&mut cx);
        self.panel = self.gallery.place(rect, rect.bottom(), false, &cx);
        let Some(panel) = self.panel else {
            return false;
        };
        let base = Id::unique(("made-chat", self.serial));
        let wish = self.gallery.show(ui, panel, base, &mut cx);
        cx.files.step(&ctx, now);
        if wish.is_none() {
            return false;
        }
        self.close_panel();
        true
    }

    /// Takes in what the agent made while something else has the place of the
    /// chat.
    pub(crate) fn follow_artifacts(&mut self, ui: &Ui, conversation: &Conversation, folder: &Path) {
        let context = ChatContext {
            agent: "",
            active: false,
            files: &[],
            files_for: "",
            folder,
            browser: false,
            mark: None,
            branch: None,
            image_form: "",
        };
        // Asked again once the chat is back.
        let mut intents = Vec::new();
        let now = ui.input(|input| input.time);
        let parts = (&mut self.images, &mut self.files, &mut self.pages);
        let mut cx = frame(ui.ctx(), conversation, &context, parts, &mut intents, now);
        self.gallery.update_unseen(&mut cx);
    }

    /// The artifact that shows `image`, which is no file.
    pub(crate) fn artifact_of(&self, image: &Image) -> Option<ArtifactName> {
        let shows = |thing: &Thing| match thing {
            Thing::Image(it) => self.images.with_bytes(it).source == image.source,
            Thing::File(..) => false,
        };
        let artifact = self.gallery.all().iter().find(|it| shows(&it.thing))?;
        name_of(&artifact.thing)
    }

    /// Whether `artifact` opens without a further question about another server.
    fn can_open(&self, artifact: &Artifact, browser: bool) -> bool {
        match &artifact.thing {
            Thing::File(path, kind) => {
                let shows = browser || *kind == crate::browser::PageKind::Page;
                shows && !self.files.is_missing(path) && !self.pages.contains_key(path)
            }
            Thing::Image(image) => match self.images.with_bytes(image).source {
                ImageSource::File(path) => !self.files.is_missing(&path),
                ImageSource::Data { bytes, .. } => {
                    crate::rendered_images::image_kind(&bytes).is_some()
                }
                ImageSource::Remote(_) | ImageSource::Missing => false,
            },
        }
    }

    /// The artifacts to go through from `open` on, oldest first, and the place
    /// of `open` among them.
    fn artifacts_with(
        &self,
        open: &ArtifactName,
        browser: bool,
    ) -> Option<(Vec<&Artifact>, usize)> {
        let is_open = |it: &Artifact| name_of(&it.thing).as_ref() == Some(open);
        let all = self.gallery.all().iter().rev();
        let list: Vec<_> = all
            .filter(|it| is_open(it) || self.can_open(it, browser))
            .collect();
        let at = list.iter().position(|it| is_open(it))?;
        Some((list, at))
    }

    /// The place of `open` among the artifacts that can be opened, from 1 on,
    /// and how many there are.
    pub(crate) fn artifact_place(
        &self,
        open: &ArtifactName,
        browser: bool,
    ) -> Option<(usize, usize)> {
        let (list, at) = self.artifacts_with(open, browser)?;
        Some((at + 1, list.len()))
    }

    /// Opens the artifact after `open` in the conversation, or before it.
    pub(crate) fn artifact_beside(
        &self,
        open: &ArtifactName,
        newer: bool,
        browser: bool,
    ) -> Option<ChatIntent> {
        let (list, at) = self.artifacts_with(open, browser)?;
        let at = if newer { at + 1 } else { at.checked_sub(1)? };
        let source = |path: &Path| ChatIntent::OpenFile {
            path: path.to_path_buf(),
            line: None,
        };
        Some(match &list.get(at)?.thing {
            Thing::File(path, _) if browser => ChatIntent::OpenPage(path.clone()),
            Thing::File(path, _) => source(path),
            Thing::Image(image) => match &image.source {
                ImageSource::File(path) => source(path.as_path()),
                _ => ChatIntent::OpenImage(self.images.with_bytes(image)),
            },
        })
    }

    /// Where the panel was drawn over something else.
    pub(crate) fn panel(&self) -> Option<Rect> {
        self.panel
    }

    pub(crate) fn close_panel(&mut self) {
        self.gallery.close();
        self.panel = None;
    }

    /// Draws the control of the artifacts into `rect`.
    pub(crate) fn show_artifacts(&mut self, ui: &Ui, rect: Rect, id: Id, active: bool) {
        if self.gallery.show_control(ui, rect, id, active) {
            self.gallery.toggle();
            self.files.forget_times();
            self.search.close();
            if !self.gallery.is_open() {
                self.writer().focus();
            }
            ui.ctx().request_repaint();
        }
    }

    fn go_back(&mut self, intents: &mut Vec<ChatIntent>) {
        if let Some(open) = self.tasks.pop() {
            intents.push(ChatIntent::FollowTask {
                task: open.id.clone(),
                open: false,
            });
            self.keep_draft(open);
            self.writer().focus();
        }
    }

    fn keep_draft(&mut self, open: OpenTask) {
        if open.composer.has_draft() {
            self.drafts.insert(open.id, open.composer);
        }
    }

    fn writer(&mut self) -> &mut Composer {
        writer(&mut self.tasks, &mut self.composer)
    }

    /// The message field for what comes from outside. Where none is on screen
    /// the conversation comes back, so that the user sees what came.
    fn receiver(&mut self) -> &mut Composer {
        self.leaves = self.tasks.last().is_some_and(|open| !open.writes);
        self.writer()
    }

    /// Keys that work wherever the keyboard is in the chat.
    fn take_keys(
        &mut self,
        ui: &mut Ui,
        conversation: &Conversation,
        context: &ChatContext<'_>,
        intents: &mut Vec<ChatIntent>,
    ) {
        if *conversation.activity() == Activity::Working {
            self.rewind.go_on();
        }
        self.rewind.follow_input(ui, conversation);
        if context.active && !egui::Popup::is_any_open(ui.ctx()) {
            let find = |input: &mut egui::InputState| input.consume_key(Modifiers::COMMAND, Key::F);
            if ui.input_mut(find) && !conversation.items(None).is_empty() {
                self.gallery.close();
                self.search.open();
            }
            // They close before Escape does anything else.
            if self.gallery.is_open() || self.search.is_open() {
                let escape =
                    |input: &mut egui::InputState| input.consume_key(Modifiers::NONE, Key::Escape);
                if ui.input_mut(escape) {
                    self.gallery.close();
                    self.search.close();
                    self.writer().focus();
                    ui.ctx().request_repaint();
                    return;
                }
            }
        }
        if !context.active
            || egui::Popup::is_any_open(ui.ctx())
            || self.writer().holds_escape()
            || self.rewind.is_open()
        {
            return;
        }
        let key = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        let pages = if key(Key::PageUp) {
            -1.0
        } else if key(Key::PageDown) {
            1.0
        } else {
            0.0
        };
        if pages != 0.0 {
            let thread = match self.tasks.last_mut() {
                Some(open) => open.thread(),
                None => &mut self.thread,
            };
            thread.scroll(Scroll::Page(pages));
        }
        if self.writer().is_composing() {
            return;
        }
        if self.requests.is_refusing(conversation) && key(Key::Escape) {
            self.requests.step_back(ui.input(|input| input.time));
            return;
        }
        if Requests::holds_escape(conversation) {
            return;
        }
        if !key(Key::Escape) {
            return;
        }
        if !self.tasks.is_empty() {
            self.go_back(intents);
        } else if *conversation.activity() == Activity::Working {
            intents.push(ChatIntent::Stop);
        } else if !self.composer.has_draft() {
            let now = ui.input(|input| input.time);
            self.rewind
                .escape(conversation, context.agent, now, intents);
        }
        // Escape took the keyboard from what had it.
        let field = self.field_id();
        ui.memory_mut(|memory| {
            if memory.focused().is_none() {
                memory.request_focus(field);
            }
        });
    }

    fn take_dropped(&self, ui: &Ui, context: &ChatContext<'_>, intents: &mut Vec<ChatIntent>) {
        if !context.active {
            return;
        }
        let paths: Vec<PathBuf> = ui.input(|input| {
            let files = input.raw.dropped_files.iter();
            files
                .map(|file| file.path().to_path_buf())
                .filter(|path| !path.as_os_str().is_empty())
                .collect()
        });
        if !paths.is_empty() {
            intents.push(ChatIntent::AttachFiles(paths));
        }
    }

    /// The message field. It asks for a paste with [`ChatIntent::Paste`], so
    /// the window leaves its clipboard keys alone.
    pub fn field_id(&self) -> Id {
        let field = field_id(self.serial);
        match self.tasks.last() {
            Some(open) if open.writes => field.with(open.id.as_str()),
            _ => field,
        }
    }

    /// Puts text into the message field at the cursor.
    pub fn insert_text(&mut self, text: &str) {
        self.receiver().insert_text(text);
    }

    /// Puts a reference to a file into the message field at the cursor.
    pub fn insert_file(&mut self, path: PathBuf) {
        self.receiver().insert_file(path);
    }

    pub fn attach_image(&mut self, image: Image) {
        self.receiver().attach(image);
    }

    /// Says what became of taking back or bringing back. A message that left
    /// the conversation comes into the field, before what is written there; one
    /// that is in it again leaves the field, unless it was changed.
    pub fn rewound(&mut self, rewound: Rewound, conversation: &Conversation) {
        self.rewind.tell(&rewound, conversation);
        let Some(message) = rewound.message else {
            return;
        };
        if rewound.function == Function::Restore {
            self.composer.leave(&message, conversation);
        } else {
            self.composer.bring_back(message);
        }
    }

    /// The conversation goes on in the terminal: what was told is over.
    pub(crate) fn leave(&mut self) {
        self.rewind.go_on();
    }

    /// Says why there is no branch.
    pub fn branch_failed(&mut self, error: &ChatError) {
        self.rewind.branch_failed(error);
    }

    /// Puts a message that is in no conversation into the field.
    pub fn bring_back(&mut self, message: UserMessage) {
        self.leaves = true;
        self.composer.bring_back(message);
    }

    /// Puts lines of text into the message field at the cursor.
    pub(crate) fn insert_lines(&mut self, text: &str) {
        self.receiver().insert_lines(text);
    }

    /// How many images the message has.
    pub(crate) fn image_count(&self) -> usize {
        let open = self.tasks.last().filter(|open| open.writes);
        open.map_or(&self.composer, |open| &open.composer)
            .image_count()
    }

    #[cfg(test)]
    pub(crate) fn page_failure(&self, page: &Path) -> Option<&'static str> {
        self.pages.get(page).copied()
    }

    /// Says in the place of the page `path` why it did not open.
    pub(crate) fn page_failed(&mut self, path: PathBuf, why: &'static str) {
        self.pages.insert(path, why);
    }

    /// Brings the image that [`ChatIntent::LoadImage`] asked for; `None` when
    /// it could not be loaded.
    pub fn image_loaded(&mut self, address: &str, bytes: Option<Arc<[u8]>>) {
        self.images.arrived(address, bytes);
    }

    #[cfg(test)]
    pub(crate) fn draft(&self) -> (String, Vec<Image>) {
        self.composer.draft()
    }

    /// Typed text or attachments that closing the chat would lose.
    pub fn has_draft(&self) -> bool {
        let mut open = self.tasks.iter();
        self.composer.has_draft()
            || !self.drafts.is_empty()
            || open.any(|open| open.composer.has_draft())
    }

    /// Gives the keyboard to the message field in the next frame.
    pub fn focus(&mut self) {
        self.writer().focus();
    }
}

fn field_id(serial: u64) -> Id {
    Id::unique(("made-chat-field", serial))
}
