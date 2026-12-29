//! The connection of an SSH tab's chat to its agent, on the server.
//!
//! It belongs to the tab's supervisor, so the agent goes on while Made is not
//! connected. What it says is numbered and kept until Made confirmed it, and
//! each action of the user reaches it once ([`crate::chat_link`]). It writes
//! nothing to a file or a log.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use made_chat::{
    Action, Activity, ChatError, Connection, Conversation, ConversationId, Event, ItemId, Open,
    Reason, ValueId,
};

use crate::chat_agents::ChatAgent;
use crate::chat_files::FolderFiles;
use crate::chat_link::{
    Answer, Arriving, ChildChange, Content, FileSeen, FoundPiece, HostLink, Packed, Piece, Place,
    Question, Spec, ToHost, ToPanel, MAX_LOOKS, PIECE,
};
use crate::filesystem::{native, remote};
use crate::folder_trust::Coverage;
use crate::protocol::RemotePath;
use made_explorer::media::MEDIA_SIZE_LIMIT;
use made_explorer::paths::{PathError, PathGuard};
use made_terminal::Wake;

/// Bytes of events that wait for Made. The largest one does not count: a
/// history can be larger, and would come again after another opening.
const MAX_KEPT: usize = 32 * 1024 * 1024;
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
    /// Knows only what the agent can do, for what a refused action becomes.
    abilities: Conversation,
    /// The last action that was given to the agent.
    taken: u64,
    /// The last event of the agent.
    said: u64,
    kept: VecDeque<Kept>,
    kept_bytes: usize,
    /// The last event on this link, and on any.
    sent: u64,
    ever_sent: u64,
    /// Too much waited, and none of it is there any more.
    behind: bool,
    /// Connections whose processes are still ending.
    closing: Vec<u64>,
    questions: usize,
    /// The tab ends: nothing starts any more.
    ended: bool,
}

struct Kept {
    number: u64,
    body: Body,
    size: usize,
}

/// An event of the agent, ready to be kept.
struct Said {
    opened: Option<Event>,
    body: Body,
    size: usize,
}

impl From<Event> for Said {
    fn from(event: Event) -> Self {
        let opened = matches!(event, Event::Opened(_)).then(|| event.clone());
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
        Self { opened, body, size }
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

    pub fn link(&self) -> Option<HostLink> {
        self.inner.state().link.clone()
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

    /// Call `wake` when [`Self::take_change`] has something.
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
        let mut state = self.inner.state();
        state.ended = true;
        let connection = state.connection.take();
        drop(state);
        self.inner.changed.notify_all();
        let deadline = Instant::now() + limit;
        if let Some(connection) = connection {
            connection.close(limit);
        }
        let state = self.inner.state();
        let left = deadline.saturating_duration_since(Instant::now());
        drop(
            self.inner
                .changed
                .wait_timeout_while(state, left, |state| !state.closing.is_empty()),
        );
    }
}

impl Drop for ChatHost {
    fn drop(&mut self) {
        self.end(Duration::ZERO);
    }
}

impl State {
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

    fn keep(&mut self, said: Said) {
        if self.behind {
            return;
        }
        let Said { opened, body, size } = said;
        if let Some(opened) = opened {
            self.abilities.apply(opened);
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
        });
        if self.kept_bytes > MAX_KEPT {
            let largest = self.kept.iter().map(|kept| kept.size).max();
            if self.kept_bytes - largest.unwrap_or(0) > MAX_KEPT {
                self.behind = true;
                self.kept.clear();
                self.kept_bytes = 0;
                if self.greeted {
                    self.say(&ToPanel::Behind {
                        generation: self.generation,
                    });
                }
            }
        }
    }

    /// The next event for this link.
    fn next(&mut self) -> Option<(u64, Arc<Packed>)> {
        if !self.greeted {
            return None;
        }
        // They are numbered without a gap.
        let first = self.kept.front()?.number;
        let index = usize::try_from((self.sent + 1).saturating_sub(first)).ok()?;
        let kept = self.kept.get(index)?;
        let packed = match &kept.body {
            Body::Whole(packed) => Arc::clone(packed),
            Body::Append { id, text } => Arc::new(Packed::new(Event::Append {
                id: id.clone(),
                text: text.as_str().into(),
            })),
        };
        self.sent = kept.number;
        self.ever_sent = self.ever_sent.max(kept.number);
        Some((kept.number, packed))
    }
}

impl Inner {
    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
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
            let Some((number, packed)) = state.next() else {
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
                // Made connects again, and both go on from what they confirmed.
                link.close();
            }
        }
        let mut state = self.state();
        if state.link.as_ref().is_some_and(|known| known.is(link)) {
            state.link = None;
            state.greeted = false;
        }
    }

    fn greet(&self, link: &HostLink, generation: u64, seen: u64) {
        let mut state = self.state();
        if !state.link.as_ref().is_some_and(|known| known.is(link)) {
            return;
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
        if state.greeted && state.behind {
            state.say(&ToPanel::Behind { generation });
        }
        drop(state);
        self.changed.notify_all();
    }

    fn open(self: &Arc<Self>, generation: u64, spec: Spec) {
        let mut state = self.state();
        if state.ended || generation <= state.generation {
            return;
        }
        let earlier = state.connection.take().map(|it| (state.generation, it));
        let state_now = State {
            link: state.link.take(),
            greeted: true,
            generation,
            closing: std::mem::take(&mut state.closing),
            questions: state.questions,
            ..State::default()
        };
        *state = state_now;
        if let Some((generation, connection)) = earlier {
            self.end_connection(&mut state, generation, connection, REPLACED);
        }
        drop(state);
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
        match opened {
            Ok(connection) => {
                let outlives = self.agent.shared || connection.outlives_tab();
                if state.ended {
                    return self.end_connection(&mut state, generation, connection, REPLACED);
                }
                state.connection = Some(connection);
                state.say(&ToPanel::Opened {
                    generation,
                    outlives,
                });
                drop(state);
                let host = Arc::clone(self);
                spawn("made-chat-agent", move || host.listen(generation, &events));
            }
            Err(error) => {
                state.keep(Event::Activity(Activity::Ended(error)).into());
                drop(state);
                self.changed.notify_all();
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
            for said in said {
                state.keep(said);
            }
            drop(state);
            self.changed.notify_all();
        }
        let mut state = self.state();
        // One that Made closed tells it in another way.
        if state.generation == generation && !told && state.connection.is_some() {
            state.keep(Event::Activity(Activity::Ended(Reason::Ended.into())).into());
        }
        drop(state);
        self.changed.notify_all();
    }

    fn act(&self, generation: u64, number: u64, action: Action) {
        let mut state = self.state();
        if state.generation != generation || number != state.taken + 1 {
            // It came before, or belongs to a connection that is gone.
            return;
        }
        // First of all: whatever becomes of it, it is never tried again.
        state.taken = number;
        let refusal = state.abilities.refusal(&action);
        let sent = match &state.connection {
            Some(connection) => connection.send(action),
            None => Err(Reason::Ended.into()),
        };
        if let (Err(error), Some(refusal)) = (sent, refusal) {
            state.keep(refusal(error).into());
        }
        state.say(&ToPanel::Taken { generation, number });
        drop(state);
        self.changed.notify_all();
    }

    fn close(self: &Arc<Self>, generation: u64, limit: Duration) {
        let mut state = self.state();
        if state.closing.contains(&generation) {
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
            drop(state);
            host.changed.notify_all();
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
            Question::Looks { root, paths } => {
                let refused = || vec![FileSeen::Refused; paths.len().min(MAX_LOOKS)];
                Answer::Looks(Self::looks(&root, &paths).unwrap_or_else(refused))
            }
            Question::Piece { root, path, offset } => {
                Answer::Piece(Self::piece(&root, &path, offset))
            }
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
            let made_chat::Found { items, whole } = look(&open)?;
            let (content, bytes) = Packed::new(Event::Earlier { items, whole }).joined();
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

    fn looks(root: &RemotePath, paths: &[RemotePath]) -> Option<Vec<FileSeen>> {
        let guard = PathGuard::new(native(root).ok()?).ok()?;
        let look = |path: &RemotePath| {
            let found = match native(path).map(|path| guard.resolve_existing(path)) {
                Ok(Ok(found)) => found,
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

    fn piece(root: &RemotePath, path: &RemotePath, offset: u64) -> Option<Piece> {
        let guard = PathGuard::new(native(root).ok()?).ok()?;
        let path = guard.resolve_existing(native(path).ok()?).ok()?;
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
