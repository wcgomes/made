//! The chat of an SSH tab on the desktop: a connection to an agent that runs
//! on the server ([`crate::chat_host`]).
//!
//! It outlives the tab's connections to the server. While there is none, what
//! the agent says waits on the server and what the user did waits here.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use made_chat::{
    Action, Activity, ChatError, Connection, ConversationId, Event, Found, Outlet, Reason,
    Wake as Why, Waker,
};

use crate::chat_link::{Answer, Arriving, Packed, PanelLink, Question, Spec, ToHost, ToPanel};
use crate::protocol::RemotePath;

/// How many events, and how long, before the server is told that they arrived.
const CONFIRM_AFTER: u64 = 64;
const CONFIRM_WITHIN: Duration = Duration::from_millis(100);
/// How long the end of a connection may take beyond its limit.
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// Bytes of events that the window has not taken. Beyond the first a hidden
/// tab takes them too; beyond the second the server sends without an end.
const TAKE_NOW: usize = 16 * 1024 * 1024;
const MAX_WAITING: usize = 64 * 1024 * 1024;

/// The chat side of one SSH tab.
pub struct ChatPanel {
    inner: Arc<Inner>,
}

struct Inner {
    state: Mutex<State>,
    changed: Condvar,
    /// The window looks again: an answer came, or the channel began or ended.
    wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct State {
    link: Option<PanelLink>,
    /// The server said on this link what it knows.
    greeted: bool,
    /// The last connection that was asked for.
    generation: u64,
    current: Option<Current>,
    /// Connections whose end the server has not told, with their limits.
    closing: Vec<(u64, Duration)>,
    asked: HashMap<u64, (Question, Sender<Answer>)>,
    questions: u64,
    /// The tab is gone.
    ended: bool,
}

/// The connection that the chat shows.
struct Current {
    /// 0 for one that another Made opened, until the server told its number.
    generation: u64,
    /// The same, for [`RemoteConnection`].
    shared: Arc<AtomicU64>,
    /// `None` for one that another Made opened.
    spec: Option<Arc<Packed>>,
    /// The server was told to open it, on this link or an earlier one.
    asked: bool,
    opened: bool,
    outlives: bool,
    outlet: Outlet,
    waker: Waker,
    seen: u64,
    /// The sizes of the events that the window has not taken.
    waiting: VecDeque<usize>,
    waiting_bytes: usize,
    /// More happened than the server keeps.
    behind: bool,
    /// The agent worked since the conversation opened.
    worked: bool,
    /// The actions that the server has not confirmed.
    actions: VecDeque<(u64, Arc<Packed>)>,
    numbered: u64,
    /// The last one on this link.
    sent: u64,
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    // Without a thread the channel stays silent, as without a connection.
    let _ = thread::Builder::new().name(name.to_owned()).spawn(work);
}

impl ChatPanel {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let inner = Arc::new(Inner {
            state: Mutex::default(),
            changed: Condvar::new(),
            wake: Box::new(wake),
        });
        let sends = Arc::clone(&inner);
        spawn("made-chat-send", move || sends.send_all());
        Self { inner }
    }

    /// The tab is connected to a server whose companion has the chat.
    pub fn attach(&self, link: PanelLink) {
        let mut state = self.inner.state();
        if let Some(earlier) = state.link.replace(link.clone()) {
            earlier.close();
        }
        state.greeted = false;
        drop(state);
        let inner = Arc::clone(&self.inner);
        spawn("made-chat-receive", move || inner.receive(&link));
    }

    /// Whether what the user does reaches the server now.
    pub fn is_connected(&self) -> bool {
        self.inner.state().greeted
    }

    /// Whether there is a channel, which may still wait for the server. One in
    /// which something made no sense ends before the connection does.
    pub fn is_attached(&self) -> bool {
        self.inner.state().link.is_some()
    }

    /// Open a conversation on the server. What becomes of it, a failure
    /// included, arrives as events. Without a connection it opens as soon as
    /// there is one.
    pub fn open(&self, spec: Spec, events: Sender<Event>, waker: Waker) -> Box<dyn Connection> {
        let mut state = self.inner.state();
        state.generation += 1;
        let generation = state.generation;
        let spec = Some(Arc::new(Packed::new(spec)));
        self.begin(state, generation, spec, events, waker)
    }

    /// Go on with the conversation that another Made opened in this session.
    /// All of it arrives as events; its end does, where there is none.
    pub fn take_over(&self, events: Sender<Event>, waker: Waker) -> Box<dyn Connection> {
        self.begin(self.inner.state(), 0, None, events, waker)
    }

    fn begin(
        &self,
        mut state: MutexGuard<'_, State>,
        generation: u64,
        spec: Option<Arc<Packed>>,
        events: Sender<Event>,
        waker: Waker,
    ) -> Box<dyn Connection> {
        let shared = Arc::new(AtomicU64::new(generation));
        let takes_over = spec.is_none();
        if let Some(link) = state.link.take_if(|_| takes_over) {
            // It said that there is nothing to go on with; the next one asks.
            state.greeted = false;
            link.close();
        }
        state.current = Some(Current {
            generation,
            shared: Arc::clone(&shared),
            spec,
            asked: takes_over,
            opened: false,
            outlives: false,
            outlet: Outlet::new(events, Arc::clone(&waker)),
            waker,
            seen: 0,
            waiting: VecDeque::new(),
            waiting_bytes: 0,
            behind: false,
            worked: false,
            actions: VecDeque::new(),
            numbered: 0,
            sent: 0,
        });
        drop(state);
        self.inner.changed.notify_all();
        Box::new(RemoteConnection {
            inner: Arc::clone(&self.inner),
            generation: shared,
            closed: false,
        })
    }

    /// Ask the server. The window is woken when the answer is there; it also
    /// comes after a lost connection returned.
    pub fn ask(&self, question: Question) -> Receiver<Answer> {
        self.inner.ask(question)
    }

    /// For questions from another thread.
    pub fn asker(&self) -> Asker {
        Asker(Arc::downgrade(&self.inner))
    }

    /// Whether a part of the conversation is missing, because more happened
    /// than the server keeps. It is to be opened again when the agent rests.
    /// One that was too large while it only opened would be so again, so that
    /// does not count before the agent has worked.
    pub fn is_behind(&self) -> bool {
        let state = self.inner.state();
        let current = state.current.as_ref();
        current.is_some_and(|current| {
            // What the window has not taken could tell of new work.
            current.behind && current.worked && current.waiting.is_empty()
        })
    }

    /// The session on the server is gone, and the agent with it.
    pub fn lose(&self) {
        let mut state = self.inner.state();
        if let Some(link) = state.link.take() {
            link.close();
        }
        state.greeted = false;
        state.closing.clear();
        state.asked.clear();
        let current = state.current.take();
        drop(state);
        if let Some(current) = current {
            current.end();
        }
        self.inner.changed.notify_all();
    }
}

/// Asks the server from another thread, for as long as the tab has the panel.
#[derive(Clone)]
pub struct Asker(Weak<Inner>);

impl Asker {
    /// The answer, once it is there. `None` when the tab has closed or the
    /// session on the server is gone.
    pub fn ask(&self, question: Question) -> Option<Answer> {
        let answer = self.0.upgrade()?.ask(question);
        answer.recv().ok()
    }

    /// What names files or has images in the conversation that the terminal
    /// shows. `None` where that cannot be read.
    pub fn find(&self, folder: &RemotePath, conversation: &ConversationId) -> Option<Found> {
        let mut arriving = Arriving::default();
        let mut offset = 0;
        let mut all = None;
        loop {
            let question = Question::Found {
                folder: folder.clone(),
                conversation: conversation.clone(),
                offset: offset as u64,
            };
            let Answer::Found(Some(piece)) = self.ask(question)? else {
                return None;
            };
            let content = all.get_or_insert_with(|| piece.content.clone());
            offset += piece.bytes.len();
            if *content != piece.content || offset > content.size() {
                return None;
            }
            if offset == content.size() {
                return arriving.finish(content, &piece.bytes);
            }
            if piece.bytes.is_empty() || !arriving.add(&piece.bytes) {
                return None;
            }
        }
    }
}

impl Drop for ChatPanel {
    fn drop(&mut self) {
        let mut state = self.inner.state();
        state.ended = true;
        state.greeted = false;
        // Whoever waits for an answer learns that none comes.
        state.asked.clear();
        if let Some(link) = state.link.take() {
            link.close();
        }
        drop(state);
        self.inner.changed.notify_all();
    }
}

impl Current {
    fn end(&self) {
        let ended = Activity::Ended(Reason::Ended.into());
        self.outlet.send(Event::Activity(ended));
    }
}

impl State {
    fn say(&self, message: &ToHost) {
        if let Some(link) = &self.link {
            link.send(message);
        }
    }

    /// The server said what it knows: tell it what it may not have heard.
    fn begin(&mut self) {
        for (generation, limit) in &self.closing {
            self.say(&close_message(*generation, *limit));
        }
        for (id, (question, _)) in &self.asked {
            self.say(&ToHost::Ask {
                id: *id,
                question: question.clone(),
            });
        }
        self.greeted = true;
    }

    fn current(&mut self, generation: u64) -> Option<&mut Current> {
        self.current
            .as_mut()
            .filter(|current| current.generation == generation)
    }

    /// The next message with a content, in the order in which the user acted.
    /// A conversation opens when its earlier processes have ended.
    fn next(&mut self) -> Option<(Arc<Packed>, u64, Option<u64>)> {
        if !self.greeted {
            return None;
        }
        let closing = !self.closing.is_empty();
        let current = self.current.as_mut()?;
        if !current.asked {
            if closing {
                return None;
            }
            current.asked = true;
            let spec = current.spec.clone()?;
            return Some((spec, current.generation, None));
        }
        let mut actions = current.actions.iter();
        let (number, action) = actions.find(|(number, _)| *number > current.sent)?;
        current.sent = *number;
        Some((Arc::clone(action), current.generation, Some(*number)))
    }
}

impl Inner {
    fn ask(&self, question: Question) -> Receiver<Answer> {
        let (sender, answer) = mpsc::channel();
        let mut state = self.state();
        state.questions += 1;
        let id = state.questions;
        if state.greeted {
            state.say(&ToHost::Ask {
                id,
                question: question.clone(),
            });
        }
        state.asked.insert(id, (question, sender));
        answer
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send_all(&self) {
        let mut state = self.state();
        while !state.ended {
            let Some((packed, generation, number)) = state.next() else {
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let link = state.link.clone();
            drop(state);
            if let Some(link) = link {
                packed.send(&link, &ToHost::Part, |content| match number {
                    Some(number) => ToHost::Action {
                        generation,
                        number,
                        content,
                    },
                    None => ToHost::Open {
                        generation,
                        content,
                    },
                });
            }
            state = self.state();
        }
    }

    fn receive(&self, link: &PanelLink) {
        {
            let state = self.state();
            link.send(&match &state.current {
                Some(current) if current.generation == 0 => ToHost::TakeOver,
                current => ToHost::Hello {
                    generation: current.as_ref().map_or(0, |current| current.generation),
                    seen: current.as_ref().map_or(0, |current| current.seen),
                },
            });
        }
        let mut arriving = Arriving::default();
        let mut unconfirmed = 0;
        loop {
            let next = if unconfirmed > 0 {
                link.receive_timeout(CONFIRM_WITHIN)
            } else {
                link.receive()
            };
            let arrived = next.is_some();
            if let Some((message, data)) = next {
                let is_event = matches!(message, ToPanel::Event { .. });
                if !self.take(link, message, &data, &mut arriving) {
                    link.end();
                }
                unconfirmed += u64::from(is_event);
            }
            if link.is_closed() {
                break;
            }
            if unconfirmed >= CONFIRM_AFTER || (unconfirmed > 0 && !arrived) {
                unconfirmed = 0;
                if let Some(current) = &self.state().current {
                    link.send(&ToHost::Seen {
                        generation: current.generation,
                        number: current.seen,
                    });
                }
            }
        }
        let mut state = self.state();
        if state.link.as_ref().is_some_and(|known| known.is(link)) {
            state.link = None;
            state.greeted = false;
        }
        drop(state);
        self.changed.notify_all();
        (self.wake)();
    }

    /// Take a message of the server. False for one that makes no sense.
    fn take(
        &self,
        link: &PanelLink,
        message: ToPanel,
        data: &[u8],
        arriving: &mut Arriving,
    ) -> bool {
        // Read before the window has to wait for it.
        let mut event = None;
        let mut size = 0;
        if let ToPanel::Event { content, .. } = &message {
            size = content.size();
            event = arriving.finish::<Event>(content, data);
            if event.is_none() {
                return false;
            }
        }
        let mut state = self.state();
        if !state.link.as_ref().is_some_and(|known| known.is(link)) {
            return false;
        }
        match message {
            ToPanel::Part => return arriving.add(data),
            ToPanel::Hello { generation, taken } => {
                // One to go on with that is not there ends too.
                let lost = state
                    .current
                    .take_if(|it| it.generation == 0 || it.opened && it.generation != generation);
                if let Some(current) = state.current.as_mut() {
                    current.asked = current.generation == generation;
                    current.sent = if current.asked { taken } else { 0 };
                    if current.asked {
                        current.actions.retain(|(number, _)| *number > taken);
                    }
                }
                state.begin();
                drop(state);
                if let Some(lost) = lost {
                    // The server knows nothing of it any more.
                    lost.end();
                }
                self.changed.notify_all();
                (self.wake)();
            }
            ToPanel::TakenOver {
                generation,
                taken,
                seen,
            } => {
                let Some(current) = state.current(0) else {
                    // It was closed meanwhile, and goes on there.
                    return true;
                };
                current.generation = generation;
                current.shared.store(generation, Ordering::Release);
                current.seen = seen;
                current.numbered = taken;
                current.sent = taken;
                state.generation = state.generation.max(generation);
                state.begin();
                drop(state);
                self.changed.notify_all();
                (self.wake)();
            }
            ToPanel::Opened {
                generation,
                outlives,
            } => {
                if let Some(current) = state.current(generation) {
                    current.opened = true;
                    current.outlives = outlives;
                    (current.waker)(Why::Status);
                }
            }
            ToPanel::Event {
                generation,
                number,
                after,
                ..
            } => {
                let (Some(event), Some(current)) = (event, state.current(generation)) else {
                    // Of a connection that the user closed.
                    return true;
                };
                if number <= current.seen {
                    return true;
                }
                if after != current.seen || current.waiting_bytes > MAX_WAITING {
                    return false;
                }
                current.seen = number;
                current.worked |= matches!(event, Event::Activity(Activity::Working));
                current.waiting.push_back(size);
                current.waiting_bytes += size;
                current.outlet.send(event);
                if current.waiting_bytes > TAKE_NOW {
                    (current.waker)(Why::Status);
                }
            }
            ToPanel::Taken { generation, number } => {
                if let Some(current) = state.current(generation) {
                    current.actions.retain(|(known, _)| *known > number);
                }
            }
            ToPanel::Behind { generation } => {
                if let Some(current) = state.current(generation) {
                    current.behind = true;
                }
            }
            ToPanel::Closed { generation } => {
                state.closing.retain(|(closing, _)| *closing != generation);
                drop(state);
                self.changed.notify_all();
            }
            ToPanel::Answer { id, mut answer } => {
                if let Some(bytes) = answer.bytes() {
                    *bytes = data.to_vec();
                }
                if let Some((_, sender)) = state.asked.remove(&id) {
                    let _ = sender.send(answer);
                }
                drop(state);
                (self.wake)();
            }
        }
        true
    }

    fn begin_close(&self, generation: u64, limit: Duration) {
        let mut state = self.state();
        let current = state
            .current
            .take_if(|current| current.generation == generation);
        // The server never heard of one that it was not asked for.
        if current.is_some_and(|current| current.asked && generation != 0) {
            state.closing.push((generation, limit));
            if state.greeted {
                state.say(&close_message(generation, limit));
            }
        }
    }
}

fn close_message(generation: u64, limit: Duration) -> ToHost {
    ToHost::Close {
        generation,
        limit: u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
    }
}

/// The tab's connection to the agent on its server.
struct RemoteConnection {
    inner: Arc<Inner>,
    generation: Arc<AtomicU64>,
    closed: bool,
}

impl RemoteConnection {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}

impl Connection for RemoteConnection {
    /// It is sent when the server is reached, once.
    fn send(&self, action: Action) -> Result<(), ChatError> {
        let mut state = self.inner.state();
        let generation = self.generation();
        // Before it is taken over nothing can be numbered.
        let current = state.current(generation).filter(|_| generation != 0);
        let current = current.ok_or(Reason::Ended)?;
        current.numbered += 1;
        let number = current.numbered;
        current
            .actions
            .push_back((number, Arc::new(Packed::new(action))));
        drop(state);
        self.inner.changed.notify_all();
        Ok(())
    }

    fn outlives_tab(&self) -> bool {
        let mut state = self.inner.state();
        state
            .current(self.generation())
            .is_some_and(|current| current.outlives)
    }

    fn took(&self, events: usize) {
        let mut state = self.inner.state();
        if let Some(current) = state.current(self.generation()) {
            let count = events.min(current.waiting.len());
            let taken: usize = current.waiting.drain(..count).sum();
            current.waiting_bytes -= taken;
        }
    }

    /// Without a connection to the server it waits for one, or for the end of
    /// the tab.
    fn close(mut self: Box<Self>, limit: Duration) {
        self.closed = true;
        let generation = self.generation();
        self.inner.begin_close(generation, limit);
        let mut state = self.inner.state();
        let mut deadline: Option<Instant> = None;
        while !state.ended && state.closing.iter().any(|(it, _)| *it == generation) {
            // The time runs only while the server can answer.
            deadline = state
                .greeted
                .then(|| deadline.unwrap_or_else(|| Instant::now() + limit + CLOSE_GRACE));
            state = match deadline {
                None => self
                    .inner
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        state.closing.retain(|(it, _)| *it != generation);
                        break;
                    }
                    self.inner
                        .changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
        drop(state);
        self.inner.changed.notify_all();
    }
}

impl Drop for RemoteConnection {
    fn drop(&mut self) {
        if !self.closed {
            self.inner.begin_close(self.generation(), Duration::ZERO);
        }
    }
}
