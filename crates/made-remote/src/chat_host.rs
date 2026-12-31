//! The connection of an SSH tab's chat to its agent, on the server.
//!
//! It belongs to the tab's supervisor, so the agent goes on while Made is not
//! connected. What it says is numbered and kept until Made confirmed it, and
//! each action of the user reaches it once ([`crate::chat_link`]). It writes
//! nothing to a file or a log.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use made_chat::{
    Action, Activity, ChatError, Connection, Conversation, ConversationId, Event, Item, ItemId,
    ItemKind, ItemState, Notice, NoticeKind, Open, Reason, RequestId, Task, TaskId, TaskState,
    ValueId,
};

use crate::chat_agents::ChatAgent;
use crate::chat_files::FolderFiles;
use crate::chat_link::{
    Answer, Arriving, ChildChange, Content, FileSeen, FoundPiece, HostLink, Packed, Piece, Place,
    Question, Spec, ToHost, ToPanel, MAX_LOOKS, PIECE,
};
use crate::filesystem::{native, remote};
use crate::folder_trust::Coverage;
use crate::kept::Standing;
use crate::protocol::RemotePath;
use made_explorer::media::MEDIA_SIZE_LIMIT;
use made_explorer::paths::{PathError, PathGuard};
use made_terminal::Wake;

/// Bytes of events that wait for Made. The largest one does not count: a
/// history can be larger, and would come again after another opening. Beyond
/// it the images go first and then the content; see [`State::make_room`].
const MAX_KEPT: usize = 32 * 1024 * 1024;
/// Stands where content was that is not kept.
const NOT_KEPT: &str = "More happened while Made was not connected than the server keeps, and a \
    part of it is missing here. The conversation is read again when the agent has finished.";
/// How far pieces of one text that wait are joined.
const MAX_JOINED: usize = 64 * 1024;
/// Events that are taken from the agent in one step.
const MAX_STEP: usize = 256;
/// How long the processes of a connection have that another one replaces.
const REPLACED: Duration = Duration::from_secs(4);
/// Questions that are answered at once.
const MAX_QUESTIONS: usize = 8;

/// How the tab's program is started, for the chat too.
pub struct Start {
    pub program: PathBuf,
    pub environment: Vec<(OsString, OsString)>,
    pub home: Option<PathBuf>,
}

/// The chat of this supervisor's tab.
pub struct ChatHost {
    inner: Arc<Inner>,
}

struct Inner {
    agent: ChatAgent,
    start: Start,
    state: Mutex<State>,
    changed: Condvar,
    files: Mutex<Option<FolderFiles>>,
    found: Mutex<Option<FoundAll>>,
    changes: Mutex<Changes>,
}

/// What was found in a conversation, until Made has all of it.
struct FoundAll {
    of: (RemotePath, ConversationId),
    content: Content,
    bytes: Vec<u8>,
}

/// What Made wants of the terminal, for the supervisor's own thread.
#[derive(Default)]
struct Changes {
    wake: Option<Wake>,
    /// The last one, which Made may ask for again.
    last: u64,
    wanted: Option<ChildChange>,
    answer: Option<Answer>,
}

/// What the supervisor starts in the terminal.
pub struct TerminalStart {
    pub program: PathBuf,
    pub arguments: Vec<OsString>,
    /// More of them, with what the user wrote: not for a file.
    pub told: Vec<OsString>,
    pub folder: PathBuf,
}

#[derive(Default)]
struct State {
    link: Option<HostLink>,
    /// Made said on this link what it knows; events go only after that.
    greeted: bool,
    /// Which connection this is, counted by Made. 0 before the first.
    generation: u64,
    connection: Option<Box<dyn Connection>>,
    /// The connections that an agent's own function opens now, with how long
    /// each has to end again when it was closed meanwhile.
    opening: Vec<(u64, Option<Duration>)>,
    /// What the user did while the connection opens.
    early: Vec<Action>,
    /// Whether the agent goes on without the tab, as it was told last.
    outlives: bool,
    /// All that the agent said, for what a refused action becomes and for
    /// another Made that goes on with it.
    conversation: Conversation,
    /// Another Made has the tab since the last link, and knows nothing yet.
    passed_on: bool,
    /// The last action that was given to the agent.
    taken: u64,
    /// The last event of the agent.
    said: u64,
    kept: VecDeque<Kept>,
    kept_bytes: usize,
    /// The last event on this link, and on any.
    sent: u64,
    ever_sent: u64,
    /// Too much waited, and a part of it is not there any more.
    behind: bool,
    /// The items that began since then. Nothing is added to another one: it
    /// would have a hole.
    whole: Option<HashSet<ItemId>>,
    /// What the supervisor was woken for last: what the agent does, and in
    /// which conversation.
    shown: (Option<Standing>, Option<String>),
    /// Connections whose processes are still ending.
    closing: Vec<u64>,
    questions: usize,
    /// The tab ends: nothing starts any more, and what still does has until
    /// then to end.
    ended: bool,
    ends_at: Option<Instant>,
}

struct Kept {
    number: u64,
    body: Body,
    size: usize,
    role: Role,
}

/// What an event is for, when not all can be kept.
#[derive(Clone, PartialEq, Eq)]
enum Role {
    /// A part of the conversation, which opening it again brings back.
    Content,
    /// More of an item or task: worth something only behind the rest of it.
    More(Option<ItemId>),
    /// It has no value once a later one of its kind came.
    State(std::mem::Discriminant<Event>),
    Task(TaskId),
    Request(RequestId),
    RequestEnded(RequestId),
    /// The answer to something the user did.
    Answer,
}

impl Role {
    fn of(event: &Event) -> Self {
        match event {
            Event::History { .. }
            | Event::Older { .. }
            | Event::Earlier { .. }
            | Event::Item(_)
            | Event::ItemState { .. }
            | Event::Made { .. } => Self::Content,
            Event::Append { id, .. } => Self::More(Some(id.clone())),
            Event::TaskOutput { .. } => Self::More(None),
            Event::Task(task) => Self::Task(task.id.clone()),
            Event::Request(request) => Self::Request(request.id.clone()),
            Event::RequestEnded(id) => Self::RequestEnded(id.clone()),
            Event::Identity(_)
            | Event::Title(_)
            | Event::Directory(_)
            | Event::Activity(_)
            | Event::Options(_)
            | Event::Commands(_)
            | Event::OnlyThere(_)
            | Event::Servers(_)
            | Event::Context(_)
            | Event::ProviderUsage(_)
            | Event::Cost(_)
            | Event::Compacting(_)
            | Event::Suggestion(_)
            | Event::Points(_)
            | Event::Restorable(_) => Self::State(std::mem::discriminant(event)),
            Event::Opened(_)
            | Event::AnswerRefused { .. }
            | Event::PromptAccepted(_)
            | Event::PromptRefused { .. }
            | Event::Given { .. }
            | Event::OptionRefused { .. }
            | Event::ServerRefused { .. }
            | Event::Preview { .. }
            | Event::Rewound(_)
            | Event::Branched(_) => Self::Answer,
        }
    }
}

/// An event of the agent, ready to be kept.
struct Said {
    event: Event,
    /// The item that it adds or gives whole.
    item: Option<ItemId>,
    body: Body,
    size: usize,
    role: Role,
}

impl From<Event> for Said {
    fn from(event: Event) -> Self {
        let whole = event.clone();
        let role = Role::of(&event);
        let item = match &event {
            Event::Item(item) => Some(item.id.clone()),
            _ => None,
        };
        let (body, size) = match event {
            Event::Append { id, text } => {
                let size = text.len() + 128;
                let text = text.into_string();
                (Body::Append { id, text }, size)
            }
            event => {
                let packed = Packed::new(event);
                let size = packed.size();
                (Body::Whole(Arc::new(packed)), size)
            }
        };
        Self {
            event: whole,
            item,
            body,
            size,
            role,
        }
    }
}

enum Body {
    /// More of a text, to which more can be joined.
    Append {
        id: ItemId,
        text: String,
    },
    Whole(Arc<Packed>),
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .is_ok()
}

impl ChatHost {
    pub fn new(agent: ChatAgent, start: Start) -> Self {
        let inner = Arc::new(Inner {
            agent,
            start,
            state: Mutex::default(),
            changed: Condvar::new(),
            files: Mutex::default(),
            found: Mutex::default(),
            changes: Mutex::default(),
        });
        let sends = Arc::clone(&inner);
        spawn("made-chat-events", move || sends.send_events());
        Self { inner }
    }

    /// Made is connected and speaks through `link`.
    pub fn attach(&self, link: HostLink) {
        self.detach();
        self.inner.state().link = Some(link.clone());
        let host = Arc::clone(&self.inner);
        spawn("made-chat-link", move || host.serve(&link));
    }

    /// The connection to Made ended. The agent goes on.
    pub fn detach(&self) {
        let mut state = self.inner.state();
        state.greeted = false;
        let link = state.link.take();
        drop(state);
        if let Some(link) = link {
            link.close();
        }
        self.inner.changed.notify_all();
    }

    /// Another Made has the tab: nothing that the earlier one counted is known
    /// to it.
    pub fn pass_on(&self) {
        self.detach();
        let mut changes = self.inner.changes();
        changes.last = 0;
        changes.answer = None;
        drop(changes);
        self.inner.state().passed_on = true;
    }

    /// What the agent of the chat does now. `None` while there is none.
    pub fn standing(&self) -> Option<Standing> {
        self.inner.state().standing()
    }

    /// Which conversation the chat has open.
    pub fn conversation(&self) -> Option<String> {
        self.inner.state().open_conversation().map(str::to_owned)
    }

    /// Call `wake` when [`Self::take_change`] has something, and when
    /// [`Self::standing`] or [`Self::conversation`] changed.
    pub fn set_wake(&self, wake: Wake) {
        self.inner.changes().wake = Some(wake);
    }

    /// What is to be done with the terminal's program. It is done once, and
    /// told with [`Self::note_changed`].
    pub fn take_change(&self) -> Option<ChildChange> {
        self.inner.changes().wanted.take()
    }

    pub fn note_changed(&self, outcome: Result<Option<ValueId>, ()>) {
        let answer = Answer::Changed(outcome);
        let mut changes = self.inner.changes();
        changes.answer = Some(answer.clone());
        let id = changes.last;
        drop(changes);
        self.inner.state().say(&ToPanel::Answer { id, answer });
    }

    /// How the terminal's program starts for `change`. `None` for one that
    /// ends it, and for what cannot be done.
    pub fn terminal_start(&self, change: &ChildChange) -> Option<TerminalStart> {
        let ChildChange::Start {
            folder,
            conversation,
            options,
            prompt,
        } = change
        else {
            return None;
        };
        let agent = &self.inner.agent;
        let id = conversation.as_ref().map(|id| id.as_str());
        let (folder, _) = self.inner.folder(folder);
        Some(TerminalStart {
            program: self.inner.start.program.clone(),
            arguments: agent.arguments(id, options)?,
            told: match prompt {
                Some(prompt) => agent.prompt_arguments(prompt)?,
                None => Vec::new(),
            },
            folder: folder?,
        })
    }

    /// What tells, after the terminal's program has ended, in which permission
    /// mode that was. It reads files, before and then.
    pub fn permission_at_end(
        &self,
        folder: &RemotePath,
        conversation: &str,
    ) -> Option<impl FnOnce() -> ValueId + Send + 'static> {
        let recorded = self.inner.agent.recorded?;
        let (folder, _) = self.inner.folder(folder);
        let (folder, id) = (folder?, conversation.to_owned());
        let before = (recorded.length)(&folder, &id);
        Some(move || {
            let mode = before.and_then(|length| (recorded.since)(&folder, &id, length));
            mode.unwrap_or_else(|| recorded.strictest.to_owned()).into()
        })
    }

    /// End the agent's processes, by force after `limit`. Returns when they
    /// have ended.
    pub fn end(&self, limit: Duration) {
        self.detach();
        let deadline = Instant::now() + limit;
        let mut state = self.inner.state();
        state.ended = true;
        state.ends_at = Some(deadline);
        let connection = state.connection.take();
        drop(state);
        self.inner.changed.notify_all();
        if let Some(connection) = connection {
            connection.close(limit);
        }
        let state = self.inner.state();
        let left = deadline.saturating_duration_since(Instant::now());
        drop(self.inner.changed.wait_timeout_while(state, left, |state| {
            // One that opens is ended by whoever opens it.
            !state.closing.is_empty() || !state.opening.is_empty()
        }));
    }
}

impl Drop for ChatHost {
    fn drop(&mut self) {
        self.end(Duration::ZERO);
    }
}

impl State {
    /// Give an action to the agent. What it refuses comes back as an event.
    fn give(&mut self, action: Action) {
        let refusal = self.conversation.refusal(&action);
        self.conversation.note_action(&action);
        let sent = match &self.connection {
            Some(connection) => connection.send(action),
            None => Err(Reason::Ended.into()),
        };
        if let (Err(error), Some(refusal)) = (sent, refusal) {
            self.keep(refusal(error).into());
        }
    }

    fn say(&self, message: &ToPanel) {
        if let Some(link) = &self.link {
            link.send(message);
        }
    }

    fn forget(&mut self, seen: u64) {
        while self.kept.front().is_some_and(|kept| kept.number <= seen) {
            self.kept_bytes -= self.kept.pop_front().map_or(0, |kept| kept.size);
        }
    }

    fn is_live(&self) -> bool {
        self.connection.is_some() || !self.opening.is_empty()
    }

    fn standing(&self) -> Option<Standing> {
        if !self.is_live() {
            return None;
        }
        let conversation = &self.conversation;
        let runs = |task: &Task| task.state == TaskState::Running;
        Some(if conversation.needs_attention() {
            Standing::Waits
        } else if conversation.is_working()
            || !self.opening.is_empty()
            || conversation.tasks().iter().any(runs)
        {
            Standing::Works
        } else {
            Standing::Rests
        })
    }

    fn open_conversation(&self) -> Option<&str> {
        let id = self.conversation.id().filter(|_| self.is_live())?;
        Some(id.as_str())
    }

    /// Whether the supervisor knows another standing or conversation.
    fn looks_different(&mut self) -> bool {
        let standing = self.standing();
        let id = self.open_conversation();
        if (standing, id) == (self.shown.0, self.shown.1.as_deref()) {
            return false;
        }
        self.shown = (standing, id.map(str::to_owned));
        true
    }

    fn keep(&mut self, mut said: Said) {
        let event = std::mem::replace(&mut said.event, Event::Compacting(false));
        self.conversation.tell_time(SystemTime::now());
        self.conversation.apply(event);
        self.push(said);
    }

    /// Everything from the beginning for a Made that has nothing. It is the
    /// number of the event before it.
    fn begin_again(&mut self) -> u64 {
        self.kept.clear();
        self.kept_bytes = 0;
        self.behind = false;
        self.whole = None;
        let before = self.said;
        self.sent = before;
        self.ever_sent = before;
        for event in self.conversation.replay() {
            self.push(event.into());
        }
        before
    }

    fn push(&mut self, said: Said) {
        let Said {
            event: _,
            item,
            body,
            size,
            role,
        } = said;
        if let Some(whole) = &mut self.whole {
            whole.extend(item);
            if let Role::More(id) = &role {
                if id.as_ref().is_none_or(|id| !whole.contains(id)) {
                    return;
                }
            }
        }
        let unsent = self.kept.back_mut();
        let unsent = unsent.filter(|kept| kept.number > self.ever_sent);
        if let (
            Body::Append { id, text },
            Some(Kept {
                body:
                    Body::Append {
                        id: known,
                        text: waits,
                    },
                size,
                ..
            }),
        ) = (&body, unsent)
        {
            if known == id && waits.len() + text.len() <= MAX_JOINED {
                waits.push_str(text);
                *size += text.len();
                self.kept_bytes += text.len();
                return;
            }
        }
        self.said += 1;
        self.kept_bytes += size;
        self.kept.push_back(Kept {
            number: self.said,
            body,
            size,
            role,
        });
        if self.is_too_much() {
            self.make_room();
        }
    }

    fn is_too_much(&self) -> bool {
        if self.kept_bytes <= MAX_KEPT {
            return false;
        }
        let largest = self.kept.iter().map(|kept| kept.size).max();
        self.kept_bytes - largest.unwrap_or(0) > MAX_KEPT
    }

    /// More waits than may be kept. The agent goes on, and what it asks for
    /// and what state it is in still arrive: the images go, largest first, and
    /// when that is not enough the content, with a word in its place.
    fn make_room(&mut self) {
        let was_behind = std::mem::replace(&mut self.behind, true);
        while self.is_too_much() {
            let images = |kept: &Kept| match &kept.body {
                Body::Whole(packed) => packed.image_size(),
                Body::Append { .. } => 0,
            };
            let largest = self.kept.iter_mut().max_by_key(|kept| images(kept));
            let Some(largest) = largest.filter(|kept| images(kept) > 0) else {
                self.cut_content();
                break;
            };
            if let Body::Whole(packed) = &largest.body {
                let Some(without) = packed.without_images::<Event>() else {
                    self.cut_content();
                    break;
                };
                self.kept_bytes -= largest.size;
                largest.size = without.size();
                self.kept_bytes += largest.size;
                largest.body = Body::Whole(Arc::new(without));
            }
        }
        if self.greeted && !was_behind {
            self.say(&ToPanel::Behind {
                generation: self.generation,
            });
        }
    }

    fn cut_content(&mut self) {
        // Only requests that Made may know of have an end to tell.
        let mut ended: HashMap<RequestId, u64> = HashMap::new();
        for kept in &self.kept {
            if let Role::RequestEnded(id) = &kept.role {
                ended.insert(id.clone(), kept.number);
            }
        }
        let mut unknown = HashSet::new();
        for kept in &self.kept {
            if let Role::Request(id) = &kept.role {
                if ended.contains_key(id) && kept.number > self.ever_sent {
                    unknown.insert(id.clone());
                }
            }
        }
        let mut later = Vec::new();
        let mut kept = VecDeque::new();
        while let Some(event) = self.kept.pop_back() {
            let stays = match &event.role {
                Role::Content | Role::More(_) => false,
                Role::State(_) | Role::Task(_) => !later.contains(&event.role),
                Role::Request(id) => !ended.contains_key(id),
                Role::RequestEnded(id) => !unknown.contains(id),
                Role::Answer => true,
            };
            if stays {
                if matches!(event.role, Role::State(_) | Role::Task(_)) {
                    later.push(event.role.clone());
                }
                kept.push_front(event);
            }
        }
        self.kept = kept;
        self.kept_bytes = self.kept.iter().map(|kept| kept.size).sum();
        self.whole = Some(HashSet::new());
        let said = Said::from(Event::Item(Item::new(
            "made-not-kept",
            ItemKind::Notice(Notice {
                kind: NoticeKind::Information,
                text: NOT_KEPT.into(),
            }),
            ItemState::Done,
        )));
        self.said += 1;
        self.kept_bytes += said.size;
        self.kept.push_back(Kept {
            number: self.said,
            body: said.body,
            size: said.size,
            role: said.role,
        });
    }

    /// Whether the agent goes on without the tab, when Made does not know that
    /// yet.
    fn note_outlives(&mut self, shared: bool) {
        let Some(connection) = &self.connection else {
            return;
        };
        let outlives = shared || connection.outlives_tab();
        if std::mem::replace(&mut self.outlives, outlives) != outlives {
            self.tell_opened();
        }
    }

    fn tell_opened(&self) {
        self.say(&ToPanel::Opened {
            generation: self.generation,
            outlives: self.outlives,
        });
    }

    /// The next event for this link, and the number of the one before it.
    fn next(&mut self) -> Option<(u64, u64, Arc<Packed>)> {
        if !self.greeted {
            return None;
        }
        let index = self.kept.partition_point(|kept| kept.number <= self.sent);
        let kept = self.kept.get(index)?;
        let packed = match &kept.body {
            Body::Whole(packed) => Arc::clone(packed),
            Body::Append { id, text } => Arc::new(Packed::new(Event::Append {
                id: id.clone(),
                text: text.as_str().into(),
            })),
        };
        let after = std::mem::replace(&mut self.sent, kept.number);
        self.ever_sent = self.ever_sent.max(kept.number);
        Some((kept.number, after, packed))
    }
}

impl Inner {
    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Something changed for the threads of the chat, and maybe for the
    /// supervisor, which nothing else wakes while no Made is there.
    fn tell(&self, mut state: MutexGuard<'_, State>) {
        let different = state.looks_different();
        drop(state);
        self.changed.notify_all();
        let wake = self.changes().wake.clone().filter(|_| different);
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Made wants something of the terminal, or asks again for the last.
    fn change(&self, id: u64, change: ChildChange) {
        let mut changes = self.changes();
        if id > changes.last {
            changes.last = id;
            changes.answer = None;
            changes.wanted = Some(change);
            if let Some(wake) = &changes.wake {
                wake();
            }
            return;
        }
        let answer = changes.answer.clone().filter(|_| id == changes.last);
        drop(changes);
        if let Some(answer) = answer {
            self.state().say(&ToPanel::Answer { id, answer });
        }
    }

    /// Where `asked` is, or the user's home when it is gone, which is then
    /// told too.
    fn folder(&self, asked: &RemotePath) -> (Option<PathBuf>, Option<RemotePath>) {
        let asked = native(asked).ok();
        if asked.as_deref().is_some_and(Path::is_dir) {
            return (asked, None);
        }
        let home = self.start.home.clone();
        let gone = home.as_deref().and_then(|home| remote(home).ok());
        (home, gone)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Give Made what the agent said, in order and as fast as it takes it.
    fn send_events(&self) {
        let mut state = self.state();
        while !state.ended {
            let Some((number, after, packed)) = state.next() else {
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let generation = state.generation;
            let link = state.link.clone();
            drop(state);
            if let Some(link) = link {
                packed.send(&link, &ToPanel::Part, |content| ToPanel::Event {
                    generation,
                    number,
                    after,
                    content,
                });
            }
            state = self.state();
        }
    }

    fn serve(self: &Arc<Self>, link: &HostLink) {
        let mut arriving = Arriving::default();
        while let Some((message, data)) = link.receive() {
            let understood = match message {
                ToHost::Part => arriving.add(&data),
                ToHost::Open {
                    generation,
                    content,
                } => arriving
                    .finish(&content, &data)
                    .map(|spec| self.open(generation, spec))
                    .is_some(),
                ToHost::Action {
                    generation,
                    number,
                    content,
                } => arriving
                    .finish(&content, &data)
                    .map(|action| self.act(generation, number, action))
                    .is_some(),
                ToHost::Hello { generation, seen } => {
                    self.greet(link, generation, seen);
                    true
                }
                ToHost::TakeOver => {
                    self.hand_over(link);
                    true
                }
                ToHost::Seen { generation, number } => {
                    let mut state = self.state();
                    if state.generation == generation {
                        state.forget(number);
                    }
                    true
                }
                ToHost::Close { generation, limit } => {
                    self.close(generation, Duration::from_millis(limit));
                    true
                }
                ToHost::Ask { id, question } => {
                    self.ask(link, id, question);
                    true
                }
            };
            if !understood {
                // Made begins another channel, and both go on from what they
                // confirmed.
                link.end();
            }
        }
        let mut state = self.state();
        if state.link.as_ref().is_some_and(|known| known.is(link)) {
            state.link = None;
            state.greeted = false;
        }
    }

    /// Give a Made that has nothing the connection that goes on.
    fn hand_over(&self, link: &HostLink) {
        let mut state = self.state();
        if !state.link.as_ref().is_some_and(|known| known.is(link)) {
            return;
        }
        if !state.is_live() {
            return state.say(&ToPanel::Hello {
                generation: 0,
                taken: 0,
            });
        }
        state.passed_on = false;
        let seen = state.begin_again();
        let generation = state.generation;
        state.say(&ToPanel::TakenOver {
            generation,
            taken: state.taken,
            seen,
        });
        state.greeted = true;
        if state.connection.is_some() {
            state.tell_opened();
        }
        if state.behind {
            state.say(&ToPanel::Behind { generation });
        }
        self.tell(state);
    }

    fn greet(&self, link: &HostLink, generation: u64, seen: u64) {
        let mut state = self.state();
        if !state.link.as_ref().is_some_and(|known| known.is(link)) {
            return;
        }
        if state.passed_on {
            // What there is stays until that Made opens another one.
            state.greeted = false;
            return state.say(&ToPanel::Hello {
                generation: 0,
                taken: 0,
            });
        }
        if generation == state.generation {
            state.forget(seen);
            state.sent = seen;
        }
        let taken = state.taken;
        state.say(&ToPanel::Hello {
            generation: state.generation,
            taken,
        });
        // What an earlier connection said is of no use to a later one.
        state.greeted = generation == state.generation;
        if state.greeted {
            if state.connection.is_some() {
                state.note_outlives(self.agent.shared);
                state.tell_opened();
            }
            if state.behind {
                state.say(&ToPanel::Behind { generation });
            }
        }
        self.tell(state);
    }

    /// Begin with `generation`, and end the connection before it.
    fn replace(self: &Arc<Self>, state: &mut State, generation: u64) {
        let earlier = state.connection.take().map(|it| (state.generation, it));
        let state_now = State {
            link: state.link.take(),
            generation,
            closing: std::mem::take(&mut state.closing),
            opening: std::mem::take(&mut state.opening),
            questions: state.questions,
            ..State::default()
        };
        *state = state_now;
        if let Some((generation, connection)) = earlier {
            self.end_connection(state, generation, connection, REPLACED);
        }
    }

    fn open(self: &Arc<Self>, generation: u64, spec: Spec) {
        let mut state = self.state();
        if state.ended || (generation <= state.generation && !state.passed_on) {
            return;
        }
        self.replace(&mut state, generation);
        state.greeted = true;
        state.opening.push((generation, None));
        self.tell(state);
        let (sender, events) = mpsc::channel();
        let opened = native(&spec.folder)
            .ok()
            .filter(|folder| folder.is_dir())
            .ok_or_else(|| {
                let detail = "The folder of this conversation is not on the server any more.";
                ChatError::with_detail(Reason::NotStarted, detail)
            })
            .and_then(|folder| {
                let open = self.agent.watch.as_ref().filter(|_| spec.watch);
                let open = open.unwrap_or(&self.agent.open);
                open(
                    Open {
                        branch: spec.branch,
                        options: spec.options,
                        ..self.open_in(folder, spec.conversation.as_ref())
                    },
                    sender,
                    // The thread below waits for the channel itself.
                    Arc::new(|_| {}),
                )
            });
        let mut state = self.state();
        let index = state.opening.iter().position(|(it, _)| *it == generation);
        let closed = index.and_then(|index| state.opening.swap_remove(index).1);
        if closed.is_some() || state.ended || state.generation != generation {
            // It is not wanted any more.
            let left = state
                .ends_at
                .map(|at| at.saturating_duration_since(Instant::now()));
            let limit = closed.or(left).unwrap_or(REPLACED);
            match opened {
                Ok(connection) => self.end_connection(&mut state, generation, connection, limit),
                Err(_) => state.say(&ToPanel::Closed { generation }),
            }
            return self.tell(state);
        }
        let early = std::mem::take(&mut state.early);
        match opened {
            Ok(connection) => {
                state.outlives = self.agent.shared || connection.outlives_tab();
                state.connection = Some(connection);
                state.tell_opened();
                for action in early {
                    state.give(action);
                }
                self.tell(state);
                let host = Arc::clone(self);
                spawn("made-chat-agent", move || host.listen(generation, &events));
            }
            Err(error) => {
                for action in early {
                    state.give(action);
                }
                state.keep(Event::Activity(Activity::Ended(error)).into());
                self.tell(state);
            }
        }
    }

    fn listen(&self, generation: u64, events: &Receiver<Event>) {
        let mut told = false;
        while let Ok(event) = events.recv() {
            // What is there already goes in one step, and it is made ready
            // while nobody waits for it.
            let more = events.try_iter().take(MAX_STEP);
            let said: Vec<Said> = std::iter::once(event)
                .chain(more)
                .inspect(|event| told |= matches!(event, Event::Activity(Activity::Ended(_))))
                .map(Said::from)
                .collect();
            let mut state = self.state();
            if state.generation != generation {
                return;
            }
            state.note_outlives(self.agent.shared);
            for said in said {
                state.keep(said);
            }
            self.tell(state);
        }
        let mut state = self.state();
        // One that Made closed tells it in another way.
        if state.generation == generation && !told && state.connection.is_some() {
            state.keep(Event::Activity(Activity::Ended(Reason::Ended.into())).into());
        }
        self.tell(state);
    }

    fn act(&self, generation: u64, number: u64, action: Action) {
        let mut state = self.state();
        if state.generation != generation || number != state.taken + 1 {
            // It came before, or belongs to a connection that is gone.
            return;
        }
        // First of all: whatever becomes of it, it is never tried again.
        state.taken = number;
        if state.opening.iter().any(|(it, _)| *it == generation) {
            state.early.push(action);
        } else {
            state.give(action);
        }
        state.say(&ToPanel::Taken { generation, number });
        self.tell(state);
    }

    fn close(self: &Arc<Self>, generation: u64, limit: Duration) {
        let mut state = self.state();
        if state.closing.contains(&generation) {
            return;
        }
        let opening = state.opening.iter_mut();
        if let Some((_, closed)) = opening.into_iter().find(|(it, _)| *it == generation) {
            // Whoever opens it ends it, and tells it then.
            closed.get_or_insert(limit);
            return;
        }
        let connection = if state.generation == generation {
            state.connection.take()
        } else {
            None
        };
        match connection {
            Some(connection) => self.end_connection(&mut state, generation, connection, limit),
            None => state.say(&ToPanel::Closed { generation }),
        }
        self.tell(state);
    }

    /// End a connection on a thread of its own, and tell Made after it.
    fn end_connection(
        self: &Arc<Self>,
        state: &mut State,
        generation: u64,
        connection: Box<dyn Connection>,
        limit: Duration,
    ) {
        state.closing.push(generation);
        let host = Arc::clone(self);
        // A thread that cannot start drops the connection, which ends its
        // processes at once.
        let started = spawn("made-chat-end", move || {
            connection.close(limit);
            let mut state = host.state();
            state.closing.retain(|closing| *closing != generation);
            state.say(&ToPanel::Closed { generation });
            host.tell(state);
        });
        if !started {
            state.closing.retain(|closing| *closing != generation);
            state.say(&ToPanel::Closed { generation });
        }
    }

    fn ask(self: &Arc<Self>, link: &HostLink, id: u64, question: Question) {
        let question = match question {
            Question::Change(change) => return self.change(id, change),
            question => question,
        };
        let mut state = self.state();
        state = self
            .changed
            .wait_while(state, |state| state.questions >= MAX_QUESTIONS)
            .unwrap_or_else(PoisonError::into_inner);
        state.questions += 1;
        drop(state);
        let (host, link) = (Arc::clone(self), link.clone());
        let started = spawn("made-chat-question", move || {
            let mut answer = host.answer(question);
            let bytes = answer.bytes().map(std::mem::take).unwrap_or_default();
            link.send_data(&ToPanel::Answer { id, answer }, &[&bytes]);
            host.state().questions -= 1;
            host.changed.notify_all();
        });
        if !started {
            self.state().questions -= 1;
        }
    }

    fn answer(&self, question: Question) -> Answer {
        match question {
            // It was not asked here.
            Question::Change(_) => Answer::Changed(Err(())),
            Question::Place {
                folder,
                conversation,
            } => {
                let id = conversation.as_ref().map(|id| id.as_str());
                Answer::Place(self.place(&folder, id))
            }
            Question::Looks { root, grant, paths } => {
                let refused = || vec![FileSeen::Refused; paths.len().min(MAX_LOOKS)];
                Answer::Looks(Self::looks(&root, grant.as_ref(), &paths).unwrap_or_else(refused))
            }
            Question::Piece {
                root,
                grant,
                path,
                offset,
            } => Answer::Piece(Self::piece(&root, grant.as_ref(), &path, offset)),
            Question::Found {
                folder,
                conversation,
                offset,
            } => Answer::Found(self.found(folder, conversation, offset)),
            Question::Files { folder, query } => {
                let Ok(folder) = native(&folder) else {
                    return Answer::Files(Vec::new());
                };
                let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
                if files.as_ref().is_none_or(|files| files.folder() != folder) {
                    *files = None;
                }
                let files = files.get_or_insert_with(|| FolderFiles::new(folder));
                let found = files.find(&query).into_iter();
                Answer::Files(
                    found
                        .filter_map(|path| path.into_os_string().into_string().ok())
                        .collect(),
                )
            }
        }
    }

    fn found(
        &self,
        folder: RemotePath,
        conversation: ConversationId,
        offset: u64,
    ) -> Option<FoundPiece> {
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if offset == 0 {
            // Another one is not kept beside it.
            *found = None;
            let look = self.agent.look?;
            let open = self.open_in(native(&folder).ok()?.to_path_buf(), Some(&conversation));
            let (content, bytes) = Packed::new(look(&open)?).joined();
            *found = Some(FoundAll {
                of: (folder.clone(), conversation.clone()),
                content,
                bytes,
            });
        }
        let known = found
            .as_ref()
            .filter(|it| it.of == (folder, conversation))?;
        let rest = known.bytes.get(usize::try_from(offset).ok()?..)?;
        let bytes = rest[..rest.len().min(PIECE)].to_vec();
        let piece = FoundPiece {
            content: known.content.clone(),
            bytes,
        };
        if piece.bytes.len() == rest.len() {
            *found = None;
        }
        Some(piece)
    }

    /// What the agent starts from in `folder`.
    fn open_in(&self, folder: PathBuf, conversation: Option<&ConversationId>) -> Open {
        let environment = if self.agent.shared {
            Vec::new()
        } else {
            self.start.environment.clone()
        };
        Open {
            program: self.start.program.clone(),
            arguments: Vec::new(),
            folder,
            environment,
            conversation: conversation.cloned(),
            branch: None,
            options: Vec::new(),
        }
    }

    fn guard_with_grant(root: &RemotePath, grant: Option<&RemotePath>) -> Option<PathGuard> {
        let guard = PathGuard::new(native(root).ok()?).ok()?;
        if let Some(folder) = grant {
            guard.add_read_root(native(folder).ok()?).ok()?;
        }
        Some(guard)
    }

    fn looks(
        root: &RemotePath,
        grant: Option<&RemotePath>,
        paths: &[RemotePath],
    ) -> Option<Vec<FileSeen>> {
        let guard = Self::guard_with_grant(root, grant)?;
        let look = |path: &RemotePath| {
            let found = match native(path).map(|path| guard.resolve_read_existing(path)) {
                Ok(Ok(found)) => found.path,
                Ok(Err(PathError::NotFound { .. })) => return FileSeen::Gone,
                _ => return FileSeen::Refused,
            };
            let known = std::fs::metadata(&found).ok().filter(|it| it.is_file());
            let Some((known, path)) = known.zip(remote(&found).ok()) else {
                return FileSeen::Refused;
            };
            let written = known.modified().ok();
            let written = written.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
            FileSeen::Here {
                path,
                size: known.len(),
                modified: written.and_then(|at| u64::try_from(at.as_millis()).ok()),
            }
        };
        Some(paths.iter().take(MAX_LOOKS).map(look).collect())
    }

    fn piece(
        root: &RemotePath,
        grant: Option<&RemotePath>,
        path: &RemotePath,
        offset: u64,
    ) -> Option<Piece> {
        let guard = Self::guard_with_grant(root, grant)?;
        let path = guard.resolve_read_existing(native(path).ok()?).ok()?.path;
        let mut file = made_platform::open_regular_nonblocking(&path).ok()?;
        let size = file.metadata().ok()?.len();
        if size > MEDIA_SIZE_LIMIT {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = Vec::new();
        file.take(PIECE as u64).read_to_end(&mut bytes).ok()?;
        Some(Piece { size, bytes })
    }

    fn place(&self, asked: &RemotePath, conversation: Option<&str>) -> Place {
        let (folder, gone) = self.folder(asked);
        let (folder, home) = (folder.as_deref(), self.start.home.as_deref());
        let coverage = folder
            .and_then(|folder| Coverage::of(folder, home))
            // Two such paths could look the same on the other side.
            .filter(|it| is_text(&it.shown) && is_text(&it.answer.path));
        let recorded = self.agent.recorded.zip(conversation);
        Place {
            coverage,
            gone,
            stored: recorded
                .zip(folder)
                .is_some_and(|((recorded, id), folder)| (recorded.length)(folder, id).is_some()),
            nothing: recorded.is_some_and(|(recorded, id)| (recorded.nothing)(id)),
        }
    }
}

fn is_text(path: &Path) -> bool {
    path.to_str().is_some()
}
