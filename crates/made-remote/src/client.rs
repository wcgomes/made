//! Bounded asynchronous client. A transport break invalidates queues, not the
//! remote session. Reconnection always constructs a fresh client/epoch.
use crate::browser_link::PanelLink;
use crate::chat_link;
use crate::protocol::*;
use made_platform::ssh::{SshEvent, SshProcess, SshSignal};
use made_platform::ssh_askpass::{PromptAnswer, PromptRequest};
use made_terminal::{PtyError, PtyEvent, TerminalTransport, TransportStatus};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    sync::{Arc, Condvar, Mutex, Weak},
    time::{Duration, Instant},
};

/// Nonblocking byte-stream seam; production uses installed OpenSSH. Test
/// implementations are not evidence of real SSH/TUI parity.
pub trait ClientStream: Send + 'static {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn poll(&mut self) -> Option<SshEvent>;
    fn detach(&mut self);
    fn poll_prompt(&mut self) -> Option<PromptRequest> {
        None
    }
    fn answer_prompt(&mut self, _: u64, _: Option<PromptAnswer>) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Block until `poll` or `poll_prompt` may have something new, the
    /// [`Self::signal`] fires, or `timeout` passes. The client calls it only
    /// after `poll` returned `None`. The default, for test streams, sleeps at
    /// most 1 ms.
    fn wait(&mut self, timeout: Duration) {
        std::thread::sleep(timeout.min(Duration::from_millis(1)));
    }
    /// Ends a [`Self::wait`] early. The client fires it when it has work for
    /// the transport: a request, input, a cancel, a prompt answer, room in a
    /// full queue, or a disconnect. `None` when `wait` returns on its own.
    fn signal(&self) -> Option<SshSignal> {
        None
    }
}
impl ClientStream for SshProcess {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        SshProcess::write(self, bytes)
    }
    fn poll(&mut self) -> Option<SshEvent> {
        SshProcess::poll(self)
    }
    fn detach(&mut self) {
        SshProcess::detach(self);
    }
    fn poll_prompt(&mut self) -> Option<PromptRequest> {
        SshProcess::poll_prompt(self)
    }
    fn answer_prompt(&mut self, id: u64, answer: Option<PromptAnswer>) -> io::Result<()> {
        SshProcess::answer_prompt(self, id, answer)
    }
    fn wait(&mut self, timeout: Duration) {
        SshProcess::wait(self, timeout)
    }
    fn signal(&self) -> Option<SshSignal> {
        Some(SshProcess::signal(self))
    }
}

/// How many cancelled or expired request ids are remembered. A peer answers
/// late within moments, so only the most recent ones matter.
const MAX_ABANDONED_IDS: usize = 256;
/// Terminal output that waits for the UI, in bytes: the rest waits on the
/// server, so that what follows a Ctrl-C shows soon.
const MAX_WAITING_OUTPUT: usize = 2 * 1024 * 1024;

/// The reply to a request nobody on the UI thread waits for, see
/// [`RemoteClient::request_background`].
struct Slot {
    answer: Mutex<BackgroundAnswer>,
    changed: Condvar,
}

impl Slot {
    fn put(&self, answer: BackgroundAnswer) {
        let mut held = self.answer.lock().unwrap_or_else(|e| e.into_inner());
        if *held == BackgroundAnswer::Waiting {
            *held = answer;
        }
        drop(held);
        self.changed.notify_all();
    }
}

/// What became of a request made with [`RemoteClient::request_background`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundAnswer {
    /// No answer yet.
    Waiting,
    /// The server answered (an `Error` operation included, and the timeout
    /// the client gives a request nobody answers).
    Replied(Box<Operation>),
    /// The connection ended, or the request was dropped with its root, before
    /// an answer came.
    Lost,
}

/// A request whose answer the caller takes itself, on its own thread, so the
/// UI neither sees nor is woken by it.
pub struct BackgroundReply {
    slot: Arc<Slot>,
}

impl BackgroundReply {
    /// The answer, waiting at most `timeout` for one to come.
    pub fn wait(&self, timeout: Duration) -> BackgroundAnswer {
        let held = self.slot.answer.lock().unwrap_or_else(|e| e.into_inner());
        let (held, _) = self
            .slot
            .changed
            .wait_timeout_while(held, timeout, |answer| *answer == BackgroundAnswer::Waiting)
            .unwrap_or_else(|e| e.into_inner());
        held.clone()
    }
}

struct Pending {
    request: WireEnvelope,
    deadline: Instant,
    progress: ReplyProgress,
}

/// One `TerminalOutput` frame. `done` is not implied by an empty poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFrame {
    pub bytes: Vec<u8>,
    pub done: bool,
}

enum QueuedTerminal {
    Output(TerminalFrame),
    Other(PtyEvent),
}
impl QueuedTerminal {
    fn size(&self) -> usize {
        match self {
            Self::Output(frame) => frame.bytes.len(),
            Self::Other(_) => 0,
        }
    }
}
struct State {
    identity: Identity,
    root: RemotePath,
    connected: bool,
    external_id: u64,
    internal_id: u64,
    /// External Open/Attach request id that owns unsolicited plugin events.
    attach_request: Option<u64>,
    discard_through: u64,
    discard_internal_through: u64,
    control: VecDeque<WireEnvelope>,
    data: VecDeque<WireEnvelope>,
    pending: HashMap<u64, Pending>,
    /// Ids this client sent and then cancelled or let expire, and those whose
    /// reply in parts an error ended, oldest first: an error overtakes the
    /// frames of its reply. A reply that arrives for one is the peer answering
    /// late, not a forgery.
    abandoned: VecDeque<u64>,
    terminal_pending: HashSet<u64>,
    /// The requests that say which root the server keeps for a document, until
    /// the root has changed.
    declared: HashSet<u64>,
    /// The root generation the server named when it refused a root request as
    /// stale: it changed the root and its answer was lost. Only what selects
    /// the next root goes out under it, until that root is set.
    server_generation: Option<u64>,
    replies: VecDeque<WireEnvelope>,
    roots: VecDeque<RootResolution>,
    sessions: VecDeque<WireEnvelope>,
    terminal: VecDeque<QueuedTerminal>,
    /// Set only when a `done: true` frame is accepted. An empty poll does not set it.
    resnapshot_done: bool,
    status: TransportStatus,
    prompt: Option<PromptRequest>,
    answer: Option<(u64, Option<PromptAnswer>)>,
    /// Called after anything the UI takes arrives or the transport drops, so
    /// the UI can paint without waiting for its next idle poll.
    wake: Option<Arc<dyn Fn(Delivery) + Send + Sync>>,
    /// What the next wake announces, once something arrived.
    wake_pending: Option<Delivery>,
    /// How long a request other than a close waits for its answer.
    rpc_timeout: Duration,
    /// Ends the transport loop's wait. Fired outside the lock.
    signal: Option<SshSignal>,
    /// The transport loop waits for room in a queue the UI drains.
    drain_wanted: bool,
    /// Requests whose single reply goes to a caller, not to the UI queue.
    background: HashMap<u64, Arc<Slot>>,
    /// How many times a root change discarded the pending work.
    resets: u64,
    /// The browser's channel, once the tab asked for it.
    browser: Option<PanelLink>,
    /// The same for the chat.
    chat: Option<chat_link::Carried<chat_link::ToPanel, chat_link::ToHost>>,
    /// The number of the last one.
    chats: u32,
}
/// Fire what [`State::kick`] or [`State::drained`] returned, outside the lock.
fn fire(signal: Option<SshSignal>) {
    if let Some(signal) = signal {
        signal.notify();
    }
}
/// What a wake from the transport thread announces, so the UI can coalesce
/// the output of a tab nobody sees and still answer everything else at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Terminal output, and nothing else since the last wake.
    TerminalOutput,
    /// Anything else the UI takes (a reply, root, session, plugin or URL
    /// message, a prompt, a terminal exit), possibly with output, or the
    /// transport dropped.
    Other,
}

impl State {
    /// Something the UI takes arrived: wake it after this pass.
    fn note_wake(&mut self, delivery: Delivery) {
        self.wake_pending = Some(match (self.wake_pending, delivery) {
            (None | Some(Delivery::TerminalOutput), Delivery::TerminalOutput) => {
                Delivery::TerminalOutput
            }
            _ => Delivery::Other,
        });
    }
    /// The transport loop has new work: wake it once the lock is released.
    fn kick(&self) -> Option<SshSignal> {
        self.signal.clone()
    }
    /// The UI took something: wake the transport loop if it waits for room.
    fn drained(&mut self) -> Option<SshSignal> {
        std::mem::take(&mut self.drain_wanted)
            .then(|| self.signal.clone())
            .flatten()
    }
    /// No background request will be answered any more.
    fn lose_background(&mut self) {
        for (_, slot) in self.background.drain() {
            slot.put(BackgroundAnswer::Lost);
        }
    }
    /// The next piece of the channels of the chat and the browser, behind
    /// everything else.
    fn next_channel_piece(&mut self) -> Option<WireEnvelope> {
        let chat = self.chat.as_mut().and_then(|chat| chat.next_piece());
        let piece = match chat {
            Some(piece) => piece,
            None => {
                let (credit, data) = self.browser.as_ref()?.next_piece()?;
                Operation::BrowserLink { credit, data }
            }
        };
        let id = self.internal_id().ok()?;
        Some(WireEnvelope::new(self.identity.clone(), id, piece))
    }
    fn close_browser(&mut self) {
        if let Some(browser) = self.browser.take() {
            browser.close();
        }
    }
    fn close_channels(&mut self) {
        self.close_browser();
        if let Some(chat) = self.chat.take() {
            chat.close();
        }
    }
    fn disconnect(&mut self) {
        self.close_channels();
        self.lose_background();
        self.note_wake(Delivery::Other);
        self.connected = false;
        self.status = TransportStatus::Disconnected;
        self.control.clear();
        self.data.clear();
        self.pending.clear();
        self.abandoned.clear();
        self.terminal_pending.clear();
        self.declared.clear();
        self.server_generation = None;
        self.replies.clear();
        self.roots.clear();
        self.sessions.clear();
        self.terminal.clear();
        self.resnapshot_done = false;
        self.prompt.take();
        self.answer.take();
        self.attach_request = None;
    }
    /// Drop what was asked under the old root, but for what is `declared`.
    fn reset_pending(&mut self) {
        self.discard_through = self.external_id;
        self.discard_internal_through = self.internal_id;
        if self
            .attach_request
            .is_some_and(|id| self.pending.contains_key(&id))
        {
            self.attach_request = None;
        }
        let declared = &self.declared;
        self.control.retain(|f| declared.contains(&f.request_id));
        self.data.clear();
        self.pending.retain(|id, _| declared.contains(id));
        self.terminal_pending.clear();
        self.replies
            .retain(|f| declared.contains(&f.request_id) || is_shell_cwd(f));
        self.roots.clear();
        self.sessions.clear();
        self.resnapshot_done = false;
        self.resets += 1;
        self.lose_background();
    }
    /// A new child runs in this terminal: the old child's exit is history,
    /// and the terminal takes input and resizes again.
    fn child_replaced(&mut self) {
        if matches!(self.status, TransportStatus::Exited(_)) {
            self.status = TransportStatus::Connected;
        }
        self.terminal
            .retain(|queued| !matches!(queued, QueuedTerminal::Other(PtyEvent::Exited(_))));
    }
    fn internal_id(&mut self) -> Result<u64, ProtocolError> {
        self.internal_id = self
            .internal_id
            .checked_add(1)
            .ok_or(ProtocolError::Limit)?;
        Ok(self.internal_id)
    }
    /// Who a request is from. What selects a root, with what is said about the
    /// root it leaves, is of the generation the server is at; everything else
    /// is of the root this client holds, and refused by the server otherwise.
    fn request_identity(&self, operation: &Operation) -> Identity {
        let mut identity = self.identity.clone();
        if let Some(generation) = self.server_generation.filter(|_| {
            matches!(
                operation,
                Operation::RootSelect { .. }
                    | Operation::RetainRoot { .. }
                    | Operation::ReleaseRoot
            )
        }) {
            identity.generation = generation;
        }
        identity
    }
    fn submit(
        &mut self,
        frame: WireEnvelope,
        grant: Option<&RemotePath>,
        now: Instant,
    ) -> Result<(), ProtocolError> {
        if !self.connected
            || !frame
                .identity
                .matches(&self.request_identity(&frame.operation))
            || frame.request_id <= self.external_id
            || frame.request_id >= (1u64 << 63)
        {
            return Err(ProtocolError::Identity);
        }
        frame.validate_request(&self.root, grant)?;
        // A close has room of its own behind a full queue.
        let room = MAX_IN_FLIGHT
            + usize::from(matches!(
                frame.operation,
                Operation::Close | Operation::Leave
            ));
        if self.pending.len() >= room || self.control.len() >= room {
            return Err(ProtocolError::Limit);
        }
        let _ = encode(&frame)?;
        self.external_id = frame.request_id;
        let attach_request = matches!(
            &frame.operation,
            Operation::Open { .. } | Operation::Attach { .. } | Operation::TakeOver { .. }
        );
        self.pending.insert(
            frame.request_id,
            Pending {
                request: frame.clone(),
                deadline: now
                    + if matches!(frame.operation, Operation::Close | Operation::Leave) {
                        CLOSE_TIMEOUT
                    } else {
                        self.rpc_timeout
                    },
                progress: ReplyProgress::new(frame.clone())?,
            },
        );
        if attach_request {
            self.attach_request = Some(frame.request_id);
        }
        if matches!(
            frame.operation,
            Operation::RetainRoot { .. } | Operation::ReleaseRoot
        ) {
            self.declared.insert(frame.request_id);
        }
        self.control.push_back(frame);
        Ok(())
    }
    fn deliver(&mut self, frame: WireEnvelope) -> Result<(), ProtocolError> {
        // The reply of a background request goes to its caller: nothing is
        // queued for the UI and nothing wakes it.
        if let Some(slot) = self.background.remove(&frame.request_id) {
            slot.put(BackgroundAnswer::Replied(Box::new(frame.operation)));
            return Ok(());
        }
        if self.replies.len() >= MAX_QUEUED_CHUNKS
            || self.roots.len() >= MAX_IN_FLIGHT
            || self.sessions.len() >= MAX_IN_FLIGHT
        {
            return Err(ProtocolError::Limit);
        }
        let queued = self.replies.len() + self.roots.len() + self.sessions.len();
        self.route(frame);
        if self.replies.len() + self.roots.len() + self.sessions.len() != queued {
            self.note_wake(Delivery::Other);
        }
        Ok(())
    }
    /// Put a delivered frame on the queues of the ports that take it.
    fn route(&mut self, frame: WireEnvelope) {
        // A GrokSnapshot/GrokEvent is a reply only when it completes a pending
        // GrokState request; every other Grok frame is an unsolicited
        // session-sink event for the owning tab.
        let grok_state_reply = matches!(
            frame.operation,
            Operation::GrokSnapshot { .. } | Operation::GrokEvent { .. }
        ) && self
            .pending
            .get(&frame.request_id)
            .is_some_and(|pending| matches!(pending.request.operation, Operation::GrokState));
        match &frame.operation {
            Operation::RootResult {
                path, generation, ..
            } => self.roots.push_back(RootResolution {
                identity: frame.identity.clone(),
                request_id: frame.request_id,
                result: Ok(path.clone()),
                generation: *generation,
            }),
            Operation::SessionSnapshot { .. } | Operation::FocusResult { .. } => {
                self.sessions.push_back(frame.clone())
            }
            Operation::GrokSnapshot { .. } | Operation::GrokEvent { .. } if !grok_state_reply => {
                self.sessions.push_back(frame.clone())
            }
            // Claude Code events and listings are always unsolicited pushes;
            // a ClaudeSnapshot is the reply to a pending ClaudeState and keeps
            // the generic reply queue.
            Operation::CodexEvent { .. }
            | Operation::ClaudeEvent { .. }
            | Operation::ClaudeListing { .. } => self.sessions.push_back(frame.clone()),
            Operation::Error { code } => {
                if let Some(p) = self.pending.get(&frame.request_id) {
                    match p.request.operation {
                        Operation::RootValidate { .. } | Operation::RootSelect { .. } => {
                            self.roots.push_back(RootResolution {
                                identity: frame.identity.clone(),
                                request_id: frame.request_id,
                                result: Err(*code),
                                generation: self
                                    .server_generation
                                    .unwrap_or(frame.identity.generation),
                            })
                        }
                        Operation::SessionState | Operation::Focus { .. } => {
                            self.sessions.push_back(frame.clone())
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        // Dedicated ports consume their own replies: do not require draining a
        // duplicate generic queue for normal root/session/heartbeat operation.
        // Unsolicited Grok pushes belong to the session sink only; a Grok
        // snapshot reply to a pending GrokState request keeps the generic
        // reply queue for the workspace id map.
        if !matches!(
            frame.operation,
            Operation::RootResult { .. }
                | Operation::SessionSnapshot { .. }
                | Operation::FocusResult { .. }
        ) && !(matches!(
            frame.operation,
            Operation::GrokSnapshot { .. } | Operation::GrokEvent { .. }
        ) && !grok_state_reply)
            && !matches!(
                frame.operation,
                Operation::CodexEvent { .. }
                    | Operation::ClaudeEvent { .. }
                    | Operation::ClaudeListing { .. }
            )
            && !self.pending.get(&frame.request_id).is_some_and(|p| {
                matches!(
                    p.request.operation,
                    Operation::Heartbeat
                        | Operation::RootValidate { .. }
                        | Operation::RootSelect { .. }
                        | Operation::SessionState
                        | Operation::Focus { .. }
                )
            })
        {
            self.replies.push_back(frame);
        }
    }
    fn receive(&mut self, frame: WireEnvelope) -> Result<(), ProtocolError> {
        frame.validate()?;
        if !transport_current(&frame.identity, &self.identity) {
            return Err(ProtocolError::Identity);
        }
        // Filesystem generation/root must not drop the attachment or discard
        // terminal bytes. Stale non-terminal events are ignored.
        let generation_current = frame.identity.generation == self.identity.generation;
        match &frame.operation {
            Operation::TerminalOutput { data, done } => {
                // A second terminator before the next attach is malformed and
                // is not applied. This is not ReplyProgress completion.
                if *done && self.resnapshot_done {
                    return Ok(());
                }
                // A tab that closes takes no more output. What waits would
                // hold back the answer to the close behind it.
                if self.pending.values().any(|pending| {
                    matches!(
                        pending.request.operation,
                        Operation::Close | Operation::Leave
                    )
                }) {
                    self.terminal.clear();
                    return Ok(());
                }
                // Output that waits is joined, so that the window takes a
                // burst in few steps.
                if let (false, Some(QueuedTerminal::Output(last))) =
                    (*done, self.terminal.back_mut())
                {
                    let bytes = data.as_bytes();
                    if !last.done && last.bytes.len() + bytes.len() <= MAX_CHUNK_BYTES {
                        last.bytes.extend_from_slice(bytes);
                        self.note_wake(Delivery::TerminalOutput);
                        return Ok(());
                    }
                }
                let waiting: usize = self.terminal.iter().map(QueuedTerminal::size).sum();
                if self.terminal.len() >= MAX_QUEUED_CHUNKS || waiting >= MAX_WAITING_OUTPUT {
                    return Err(ProtocolError::Limit);
                }
                if *done {
                    self.resnapshot_done = true;
                }
                self.note_wake(Delivery::TerminalOutput);
                self.terminal
                    .push_back(QueuedTerminal::Output(TerminalFrame {
                        bytes: data.as_bytes().to_vec(),
                        done: *done,
                    }));
                return Ok(());
            }
            Operation::TerminalExit { code } => {
                if self.terminal.len() >= MAX_QUEUED_CHUNKS {
                    return Err(ProtocolError::Limit);
                }
                let status = made_platform::ExitStatus {
                    code: *code,
                    signal: None,
                };
                self.status = TransportStatus::Exited(status.clone());
                self.note_wake(Delivery::Other);
                self.terminal
                    .push_back(QueuedTerminal::Other(PtyEvent::Exited(status)));
                return Ok(());
            }
            Operation::BrowserLink { credit, data } => {
                if let Some(browser) = &self.browser {
                    // Nonsense in it ends the channel, not the tab.
                    let _ = browser.accept(*credit, data.as_bytes());
                }
                return Ok(());
            }
            Operation::ChatLink {
                channel,
                credit,
                data,
            } => {
                if let Some(chat) = &mut self.chat {
                    chat.accept(*channel, *credit, data.as_bytes());
                }
                return Ok(());
            }
            _ => {}
        }
        // A reset or accepted root transition deliberately abandons old-root
        // work. Late replies for those request ids are drained, not treated as
        // forged replies that would disconnect the new root. The shell's folder
        // and unsolicited SessionSnapshot, Grok and Claude Code push events
        // reuse the current Open/Attach request id, so only that event source survives the discard window;
        // downstream revision/identity validation still rejects stale or
        // foreign state.
        let unsolicited_plugin = matches!(
            frame.operation,
            Operation::SessionSnapshot { .. }
                | Operation::GrokSnapshot { .. }
                | Operation::GrokEvent { .. }
                | Operation::ClaudeEvent { .. }
                | Operation::ClaudeListing { .. }
                | Operation::CodexEvent { .. }
                | Operation::OpenUrlRequest { .. }
                | Operation::ShellCwd { .. }
        ) && self.attach_request == Some(frame.request_id);
        if !unsolicited_plugin
            && !self.pending.contains_key(&frame.request_id)
            && ((frame.request_id != 0 && frame.request_id <= self.discard_through)
                || (frame.request_id >= (1u64 << 63)
                    && frame.request_id <= self.discard_internal_through))
        {
            return Ok(());
        }
        match &frame.operation {
            Operation::ShellCwd { .. } => return self.deliver(frame),
            // A URL request is never a reply and rides only the attach id.
            Operation::OpenUrlRequest { .. } => {
                if self.attach_request != Some(frame.request_id)
                    || self.pending.contains_key(&frame.request_id)
                {
                    return Ok(());
                }
                return self.deliver(frame);
            }
            Operation::Changed { path } if !self.pending.contains_key(&frame.request_id) => {
                if !generation_current || !path.is_within(&self.root) {
                    return Ok(());
                }
                return self.deliver(frame);
            }
            // The Git state of the watched root changed; like `Changed`, only
            // ever a push under the root subscription's request id.
            Operation::GitChanged if !self.pending.contains_key(&frame.request_id) => {
                if !generation_current {
                    return Ok(());
                }
                return self.deliver(frame);
            }
            Operation::SessionSnapshot { .. } if !self.pending.contains_key(&frame.request_id) => {
                return self.deliver(frame);
            }
            // Genuine Grok pushes are session-sink events, never replies to a
            // pending workspace request. When the attach is still in flight, a
            // push riding its id must not consume it; a reply to a pending
            // GrokState request keeps the normal correlation path below.
            Operation::GrokSnapshot { .. } | Operation::GrokEvent { .. }
                if !self.pending.get(&frame.request_id).is_some_and(|pending| {
                    matches!(pending.request.operation, Operation::GrokState)
                }) =>
            {
                return self.deliver(frame);
            }
            Operation::CodexEvent { .. } => {
                if !self.resnapshot_done || self.attach_request != Some(frame.request_id) {
                    return Ok(());
                }
                return self.deliver(frame);
            }
            // Claude Code events and listings are never replies; they ride the
            // attach id, which must not be consumed while it is pending.
            Operation::ClaudeEvent { .. } | Operation::ClaudeListing { .. } => {
                return self.deliver(frame);
            }
            _ => {}
        }
        if !generation_current && !self.pending.contains_key(&frame.request_id) {
            return Ok(());
        }
        if self.replies.len() >= MAX_QUEUED_CHUNKS {
            return Err(ProtocolError::Limit);
        }
        if let Some(pending) = self.pending.get(&frame.request_id) {
            if frame.identity.generation > self.identity.generation
                && matches!(
                    frame.operation,
                    Operation::Error {
                        code: ErrorCode::Stale
                    }
                )
                && matches!(
                    pending.request.operation,
                    Operation::RootSelect { .. } | Operation::RootValidate { .. }
                )
            {
                self.server_generation = Some(frame.identity.generation);
            }
        }
        let mut correlated = frame;
        if let Some(pending) = self.pending.get(&correlated.request_id) {
            // A root change must not leave the in-flight heartbeat Ack unmatched.
            if transport_current(&correlated.identity, &pending.request.identity)
                && correlated.identity.generation != pending.request.identity.generation
            {
                correlated.identity.generation = pending.request.identity.generation;
            }
        }
        if matches!(correlated.operation, Operation::Ack)
            && self.terminal_pending.remove(&correlated.request_id)
        {
            return Ok(());
        }
        let Some(pending) = self.pending.get_mut(&correlated.request_id) else {
            // Every frame of a reply that was still on its way when the
            // request was cancelled, expired or ended by an error is dropped;
            // any other id was never issued, or has been answered, and ends
            // the attachment.
            return if self.abandoned.contains(&correlated.request_id) {
                Ok(())
            } else {
                Err(ProtocolError::Identity)
            };
        };
        pending.progress.accept(&correlated)?;
        if matches!(
            pending.request.operation,
            Operation::RetainRoot { .. } | Operation::ReleaseRoot
        ) {
            // Asked under the generation the server is at, for this client's.
            correlated.identity.generation = self.identity.generation;
        }
        let done = pending.progress.is_done();
        if done {
            pending.progress.finish()?;
        }
        let attachment_failed =
            done && matches!(
                pending.request.operation,
                Operation::Open { .. } | Operation::Attach { .. } | Operation::TakeOver { .. }
            ) && !matches!(correlated.operation, Operation::Attached);
        let id = correlated.request_id;
        let closed = matches!(
            correlated.operation,
            Operation::Closed { .. } | Operation::Left
        );
        // An error overtakes the frames of a reply in parts. A reply of one
        // frame has none on its way.
        let overtaken = matches!(correlated.operation, Operation::Error { .. })
            && answered_in_parts(&pending.request.operation);
        if matches!(correlated.operation, Operation::ShellStarted { .. }) {
            self.child_replaced();
        }
        self.deliver(correlated)?;
        if done {
            self.pending.remove(&id);
            if overtaken {
                self.note_abandoned(id);
            }
            if attachment_failed {
                self.attach_request = None;
            }
        }
        if closed {
            self.close_channels();
            self.lose_background();
            self.note_wake(Delivery::Other);
            self.connected = false;
            self.status = TransportStatus::Disconnected;
            self.pending.clear();
            self.control.clear();
            self.data.clear();
            self.terminal_pending.clear();
            self.attach_request = None;
        }
        Ok(())
    }
    fn note_abandoned(&mut self, id: u64) {
        if self.abandoned.len() >= MAX_ABANDONED_IDS {
            self.abandoned.pop_front();
        }
        self.abandoned.push_back(id);
    }
    fn cancel(&mut self, id: u64) {
        let Some(pending) = self.pending.remove(&id) else {
            return;
        };
        if self.attach_request == Some(id) {
            self.attach_request = None;
        }
        let unsent = self.control.iter().any(|f| f.request_id == id);
        // A request that never left cannot be answered, late or otherwise.
        if !unsent {
            self.note_abandoned(id);
        }
        self.control.retain(|f| f.request_id != id);
        if !unsent
            && self.control.len() < MAX_IN_FLIGHT
            && self.terminal_pending.len() < MAX_QUEUED_CHUNKS
        {
            if let Ok(request_id) = self.internal_id() {
                self.control.push_back(WireEnvelope::new(
                    pending.request.identity,
                    request_id,
                    Operation::Cancel { request_id: id },
                ));
                self.terminal_pending.insert(request_id);
            }
        }
    }
}

/// Whether the reply to a request can take more than one frame.
const fn answered_in_parts(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::List { .. }
            | Operation::Preview { .. }
            | Operation::Refresh { .. }
            | Operation::GitRead { .. }
            | Operation::DocumentOpen { .. }
            | Operation::MediaRead { .. }
            | Operation::DocumentImageRead { .. }
            | Operation::DiffRead { .. }
            | Operation::BranchRead
            | Operation::HistoryRead { .. }
    )
}

/// Whether an operation completes or stops a write that the user confirmed.
/// The steps before it, such as the chunks of a save, are no use alone: what
/// follows them is asked for when they are answered.
pub const fn confirmed_write(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::SaveCommit { .. }
            | Operation::FileCreate { .. }
            | Operation::FileRename { .. }
            | Operation::FileMove { .. }
            | Operation::DeletePermanent { .. }
            | Operation::BranchWriteStart { .. }
            | Operation::DiscardStart { .. }
            | Operation::DiscardCancel { .. }
            // A manual sync; an automatic fetch is the client's own.
            | Operation::SyncStart {
                automatic_bound_secs: None,
                ..
            }
    )
}

/// Cloneable handles share exactly one tab, one transport and bounded queues.
#[derive(Clone)]
pub struct RemoteClient {
    state: Arc<Mutex<State>>,
    /// Dropped with the last handle, after `state`: ends the transport loop's
    /// wait so that it sees the client is gone and lets the stream go.
    _owner: Arc<Owner>,
}
struct Owner(Option<SshSignal>);
impl Drop for Owner {
    fn drop(&mut self) {
        fire(self.0.take());
    }
}
impl std::fmt::Debug for RemoteClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteClient(<private>)")
    }
}
impl RemoteClient {
    pub fn new(
        stream: impl ClientStream,
        identity: Identity,
        root: RemotePath,
    ) -> Result<Self, ProtocolError> {
        Self::with_timing(stream, identity, root, HEARTBEAT_INTERVAL, RPC_TIMEOUT)
    }
    /// [`Self::new`] with the heartbeat interval and request timeout given, so
    /// that tests can see them fire.
    fn with_timing(
        stream: impl ClientStream,
        identity: Identity,
        root: RemotePath,
        heartbeat: Duration,
        rpc_timeout: Duration,
    ) -> Result<Self, ProtocolError> {
        identity.validate()?;
        let signal = stream.signal();
        let state = Arc::new(Mutex::new(State {
            identity,
            root,
            connected: true,
            external_id: 0,
            internal_id: 1u64 << 63,
            attach_request: None,
            discard_through: 0,
            discard_internal_through: 0,
            control: VecDeque::new(),
            data: VecDeque::new(),
            pending: HashMap::new(),
            abandoned: VecDeque::new(),
            terminal_pending: HashSet::new(),
            declared: HashSet::new(),
            server_generation: None,
            replies: VecDeque::new(),
            roots: VecDeque::new(),
            sessions: VecDeque::new(),
            terminal: VecDeque::new(),
            resnapshot_done: false,
            status: TransportStatus::Connected,
            prompt: None,
            answer: None,
            wake: None,
            wake_pending: None,
            rpc_timeout,
            signal: signal.clone(),
            drain_wanted: false,
            background: HashMap::new(),
            resets: 0,
            browser: None,
            chat: None,
            chats: 0,
        }));
        let weak = Arc::downgrade(&state);
        std::thread::spawn(move || run(stream, weak, heartbeat));
        Ok(Self {
            state,
            _owner: Arc::new(Owner(signal)),
        })
    }
    /// Register a callback run on the transport thread, outside the state lock,
    /// after a reply, root, session, plugin or URL message, a prompt, terminal
    /// output or exit arrives, or the transport drops. It must be cheap and
    /// must not call back into this client.
    pub fn set_wake(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.set_delivery_wake(move |_| wake());
    }
    /// [`Self::set_wake`], told whether the wake announces terminal output
    /// only ([`Delivery::TerminalOutput`]) or anything else.
    pub fn set_delivery_wake(&self, wake: impl Fn(Delivery) + Send + Sync + 'static) {
        if let Ok(mut state) = self.state.lock() {
            state.wake = Some(Arc::new(wake));
        }
    }
    pub fn identity(&self) -> Identity {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .identity
            .clone()
    }
    pub fn request(
        &self,
        operation: Operation,
        grant: Option<&RemotePath>,
    ) -> Result<u64, ProtocolError> {
        let mut state = self.state.lock().map_err(|_| ProtocolError::Identity)?;
        let id = state
            .external_id
            .checked_add(1)
            .ok_or(ProtocolError::Limit)?;
        let frame = WireEnvelope::new(state.request_identity(&operation), id, operation);
        state.submit(frame, grant, Instant::now())?;
        let kick = state.kick();
        drop(state);
        fire(kick);
        Ok(id)
    }

    /// Request bounded whole-working-tree change counts for non-bare worktrees
    /// listed by the current root's repository (`Operation::WorktreeCountsRead`).
    /// Callers MUST only invoke this when the server advertised
    /// `Capabilities::git_worktrees`.
    pub fn read_worktree_counts(&self) -> Result<u64, ProtocolError> {
        self.request(Operation::WorktreeCountsRead, None)
    }
    /// Like [`Self::request`], but the single reply goes to the returned
    /// handle: it is never queued for the UI and never wakes it. For work the
    /// UI shows nothing of until it ends, such as an automatic fetch, whose
    /// polling must not run a frame. Only for operations answered by one frame.
    pub fn request_background(
        &self,
        operation: Operation,
    ) -> Result<BackgroundReply, ProtocolError> {
        let mut state = self.state.lock().map_err(|_| ProtocolError::Identity)?;
        let id = state
            .external_id
            .checked_add(1)
            .ok_or(ProtocolError::Limit)?;
        let frame = WireEnvelope::new(state.request_identity(&operation), id, operation);
        state.submit(frame, None, Instant::now())?;
        let slot = Arc::new(Slot {
            answer: Mutex::new(BackgroundAnswer::Waiting),
            changed: Condvar::new(),
        });
        state.background.insert(id, Arc::clone(&slot));
        let kick = state.kick();
        drop(state);
        fire(kick);
        Ok(BackgroundReply { slot })
    }
    /// Discard every queued and pending old-root request without sending
    /// Cancel frames. A root transition resets here before RootSelect so the
    /// old root's full in-flight queue cannot starve the transition. What the
    /// server is told to keep and to drop for a document that outlives its root
    /// is about the change, not of the old root: sent or not, it goes out once,
    /// in order and ahead of the RootSelect, and is answered.
    pub fn reset_pending(&self) -> Result<(), ProtocolError> {
        let mut state = self.state.lock().map_err(|_| ProtocolError::Identity)?;
        state.reset_pending();
        Ok(())
    }

    /// Discard everything before a Close, except for the writes the user
    /// confirmed that were not sent yet: they go out once, in order and ahead
    /// of it. Nothing waits for their answers, or for any other.
    pub fn reset_for_close(&self) -> Result<(), ProtocolError> {
        let mut state = self.state.lock().map_err(|_| ProtocolError::Identity)?;
        let mut writes = std::mem::take(&mut state.control);
        writes.retain(|frame| confirmed_write(&frame.operation));
        state.declared.clear();
        state.reset_pending();
        state.control = writes;
        Ok(())
    }

    /// Applying an accepted RootSelect is explicit and discards all old-root
    /// work. The caller must first validate/consume its RootResolution.
    pub fn set_root(&self, root: RemotePath, generation: u64) -> Result<(), ProtocolError> {
        let mut state = self.state.lock().map_err(|_| ProtocolError::Identity)?;
        if generation <= state.identity.generation {
            return Err(ProtocolError::Identity);
        }
        state.discard_through = state.external_id;
        state.discard_internal_through = state.internal_id;
        if state
            .attach_request
            .is_some_and(|id| state.pending.contains_key(&id))
        {
            state.attach_request = None;
        }
        state.control.clear();
        state.data.clear();
        state.pending.clear();
        state.terminal_pending.clear();
        state.declared.clear();
        state.replies.retain(is_shell_cwd);
        state.roots.clear();
        state.sessions.clear();
        state.root = root;
        state.server_generation = None;
        state.identity.generation = generation;
        Ok(())
    }
    pub fn poll_reply(&self) -> Option<WireEnvelope> {
        let mut state = self.state.lock().ok()?;
        let reply = state.replies.pop_front()?;
        let kick = state.drained();
        drop(state);
        fire(kick);
        Some(reply)
    }
    pub fn poll_prompt(&self) -> Option<PromptRequest> {
        self.state.lock().ok()?.prompt.take()
    }
    pub fn answer_prompt(&self, id: u64, answer: Option<PromptAnswer>) -> io::Result<()> {
        let mut state = self.state.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
        if !state.connected {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if state.answer.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        state.answer = Some((id, answer));
        let kick = state.kick();
        drop(state);
        fire(kick);
        Ok(())
    }
    pub fn cancel_request(&self, id: u64) {
        let kick = self.state.lock().ok().and_then(|mut s| {
            s.cancel(id);
            s.replies.retain(|f| f.request_id != id);
            s.roots.retain(|f| f.request_id != id);
            s.sessions.retain(|f| f.request_id != id);
            s.kick()
        });
        fire(kick);
    }
    pub fn disconnect(&self) {
        let kick = self.state.lock().ok().and_then(|mut s| {
            s.disconnect();
            s.kick()
        });
        fire(kick);
    }
    /// A new channel to the browsers of this tab, in place of an earlier one.
    /// It is closed when the connection ends. Only for a server that announced
    /// `Capabilities::browser`.
    pub fn browser_link(&self) -> Option<PanelLink> {
        let mut state = self.state.lock().ok()?;
        if !state.connected {
            return None;
        }
        state.close_browser();
        let signal = state.signal.clone();
        let link = PanelLink::new(move || fire(signal.clone()));
        state.browser = Some(link.clone());
        Some(link)
    }
    /// The same for the chat of this tab, and only for a server that announced
    /// this [`chat_link::VERSION`] in `Capabilities::chat`.
    pub fn chat_link(&self) -> Option<chat_link::PanelLink> {
        let mut state = self.state.lock().ok()?;
        if !state.connected {
            return None;
        }
        if let Some(chat) = state.chat.take() {
            chat.close();
        }
        let signal = state.signal.clone();
        let link = chat_link::PanelLink::new(move || fire(signal.clone()));
        state.chats += 1;
        state.chat = Some(chat_link::Carried::new(state.chats, link.clone()));
        Some(link)
    }
    pub fn is_connected(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.connected)
    }
    /// How many times pending work was discarded for a root change or a
    /// close: a background request that ended while this moved was cancelled,
    /// not lost with the connection.
    pub fn reset_count(&self) -> u64 {
        self.state.lock().map_or(0, |s| s.resets)
    }
    pub fn root_resolver(&self) -> RemoteRootResolver {
        RemoteRootResolver(self.clone())
    }
    pub fn session_sink(&self) -> RemoteSessionSink {
        RemoteSessionSink(self.clone())
    }
    pub fn terminal_transport(&self) -> RemoteTerminalTransport {
        RemoteTerminalTransport(self.clone())
    }
    /// The terminal's child was replaced by a shell the companion started:
    /// the tab learned it from something other than the `ShellStarted` reply
    /// (a client reset can discard that reply). The old child's exit is
    /// history and the terminal takes input and resizes again.
    pub fn child_replaced(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.child_replaced();
        }
    }
}

/// Due heartbeats are not blocked by a full user queue, and a single in-flight
/// heartbeat is enough — a second one would sit behind the first forever.
pub fn heartbeat_ready(due: bool, inflight: bool, control_len: usize, pending_len: usize) -> bool {
    due && !inflight && control_len <= MAX_IN_FLIGHT && pending_len <= MAX_IN_FLIGHT
}

/// The folder the shell reported: an event of the attachment, said once, that
/// no root change makes old.
fn is_shell_cwd(frame: &WireEnvelope) -> bool {
    matches!(frame.operation, Operation::ShellCwd { .. })
}
fn transport_current(frame: &Identity, current: &Identity) -> bool {
    frame.authority == current.authority
        && frame.tab.authenticates(&current.tab)
        && frame.epoch == current.epoch
}

/// How long the transport loop waits for the stream to take a write it
/// refused for lack of room. Only while it holds such a write.
const WRITE_RETRY: Duration = Duration::from_millis(1);

/// One transport thread per client. It does not wake on a period: after a pass
/// that did nothing it waits on the stream until data or its end may have
/// come, until the next deadline (heartbeat or request expiry), or until the
/// client's signal says there is work: a request, input, a cancel, a prompt
/// answer, room in a full queue, a disconnect or the last handle dropped.
fn run(mut stream: impl ClientStream, weak: Weak<Mutex<State>>, heartbeat_interval: Duration) {
    let mut decoder = FrameDecoder::new();
    let mut inbound = Vec::new();
    let mut sending: Option<(Vec<u8>, usize)> = None;
    let mut heartbeat = Instant::now() + heartbeat_interval;
    let mut held: Option<WireEnvelope> = None;
    loop {
        let Some(shared) = weak.upgrade() else { break };
        let Ok(mut state) = shared.lock() else { break };
        if !state.connected {
            break;
        }
        let now = Instant::now();
        // This pass changed something: the next one runs without waiting.
        let mut busy = false;
        // A write waits for room in the stream.
        let mut blocked = false;
        // Something waits for the UI to take from a full queue.
        let mut full = false;
        if let Some((id, answer)) = state.answer.take() {
            busy = true;
            if stream.answer_prompt(id, answer).is_err() {
                state.disconnect();
                break;
            }
        }
        if state.prompt.is_none() {
            state.prompt = stream.poll_prompt();
            if state.prompt.is_some() {
                state.note_wake(Delivery::Other);
            }
        }
        let expired: Vec<_> = state
            .pending
            .iter()
            .filter(|(_, p)| now >= p.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            let stop = state.pending.get(&id).is_some_and(|p| {
                matches!(p.request.operation, Operation::Close | Operation::Leave)
            });
            let frame = WireEnvelope::new(
                state.identity.clone(),
                id,
                Operation::Error {
                    code: ErrorCode::Timeout,
                },
            );
            if let Err(error) = state.deliver(frame) {
                // A full reply queue is backpressure, not a dead transport.
                if error != ProtocolError::Limit {
                    state.disconnect();
                }
                full = true;
                break;
            }
            busy = true;
            state.cancel(id);
            if stop {
                state.close_channels();
                state.lose_background();
                state.connected = false;
                state.status = TransportStatus::Disconnected;
                state.control.clear();
                state.data.clear();
                state.pending.clear();
                state.terminal_pending.clear();
                break;
            }
        }
        let heartbeat_inflight = state
            .pending
            .values()
            .any(|pending| matches!(pending.request.operation, Operation::Heartbeat));
        if heartbeat_ready(
            now >= heartbeat,
            heartbeat_inflight,
            state.control.len(),
            state.pending.len(),
        ) {
            busy = true;
            if let Ok(id) = state.internal_id() {
                let frame = WireEnvelope::new(state.identity.clone(), id, Operation::Heartbeat);
                let progress = match ReplyProgress::new(frame.clone()) {
                    Ok(p) => p,
                    Err(_) => {
                        state.disconnect();
                        break;
                    }
                };
                let deadline = now + state.rpc_timeout;
                state.pending.insert(
                    id,
                    Pending {
                        request: frame.clone(),
                        deadline,
                        progress,
                    },
                );
                state.control.push_back(frame);
            }
            heartbeat = now + heartbeat_interval;
        }
        // Finish the current frame before priority changes; never interleave
        // frame bytes or terminal chunks midway through an escape sequence.
        if sending.is_none() {
            let frame = state.control.pop_front();
            let frame = frame.or_else(|| state.data.pop_front());
            if let Some(frame) = frame.or_else(|| state.next_channel_piece()) {
                match encode(&frame) {
                    Ok(bytes) => sending = Some((bytes, 0)),
                    Err(_) => state.disconnect(),
                }
            }
        }
        if let Some((bytes, offset)) = sending.as_mut() {
            let end = (*offset + made_platform::ssh::SSH_CHUNK_BYTES).min(bytes.len());
            match stream.write(&bytes[*offset..end]) {
                Ok(()) => {
                    busy = true;
                    *offset = end;
                    if end == bytes.len() {
                        sending = None;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => blocked = true,
                Err(_) => state.disconnect(),
            }
        }
        if let Some(frame) = held.take() {
            match state.receive(frame.clone()) {
                Ok(()) => busy = true,
                Err(ProtocolError::Limit) => held = Some(frame),
                Err(_) => state.disconnect(),
            }
        }
        // The stream ended in this pass: what it delivered before the end is
        // decoded first, and nothing is read after it.
        let mut ended = false;
        // Only once what was read before is decoded: while the UI takes less
        // than arrives, the rest waits on the server and not in memory here.
        if held.is_none() && state.connected && inbound.is_empty() {
            for _ in 0..16 {
                match stream.poll() {
                    None => break,
                    Some(SshEvent::Data(bytes)) => inbound.extend_from_slice(&bytes),
                    Some(_) => {
                        ended = true;
                        break;
                    }
                }
                busy = true;
            }
        }
        if held.is_none() && state.connected && !inbound.is_empty() {
            let mut offset = 0;
            while offset < inbound.len() && state.connected && held.is_none() {
                match decoder.push(&inbound[offset..]) {
                    Ok((n, parsed)) if n > 0 => {
                        offset += n;
                        if let Some(frame) = parsed {
                            match state.receive(frame.clone()) {
                                Ok(()) => {}
                                Err(ProtocolError::Limit) => held = Some(frame),
                                Err(_) => state.disconnect(),
                            }
                        }
                    }
                    _ => {
                        state.disconnect();
                        break;
                    }
                }
            }
            busy |= offset > 0;
            inbound.drain(..offset);
        }
        // A `Closed` reply already ended the session and kept its reply.
        if ended && state.connected {
            state.disconnect();
        }
        if held.is_some() {
            full = true;
        }
        if full {
            state.drain_wanted = true;
        }
        // The next deadline. A heartbeat that is due but cannot go yet waits
        // for what holds it back; an expiry that could not be delivered waits
        // for the UI to make room.
        let wait = if busy || !state.connected {
            None
        } else if blocked {
            Some(WRITE_RETRY)
        } else {
            let next = state
                .pending
                .values()
                .map(|pending| pending.deadline)
                .filter(|deadline| *deadline > now)
                .chain((heartbeat > now).then_some(heartbeat))
                .min();
            Some(next.map_or(heartbeat_interval, |next| {
                next.saturating_duration_since(Instant::now())
            }))
        };
        let wake = state
            .wake_pending
            .take()
            .and_then(|delivery| Some((state.wake.clone()?, delivery)));
        drop(state);
        drop(shared);
        if let Some((wake, delivery)) = wake {
            wake(delivery);
        }
        if let Some(timeout) = wait {
            stream.wait(timeout);
        }
    }
    // Discard partially sent frames and all uncertain input. There is no retry
    // or replay path; a new epoch requires a new transport/client instance.
    stream.detach();
    let wake = weak
        .upgrade()
        .and_then(|shared| shared.lock().ok().and_then(|state| state.wake.clone()));
    if let Some(wake) = wake {
        wake(Delivery::Other);
    }
}

pub struct RemoteRootResolver(RemoteClient);
impl RootResolver for RemoteRootResolver {
    fn resolve(&mut self, request: RootRequest) -> Result<(), ProtocolError> {
        let grant = request.path.clone();
        let mut state = self.0.state.lock().map_err(|_| ProtocolError::Identity)?;
        state.submit(request.into_envelope(), Some(&grant), Instant::now())?;
        let kick = state.kick();
        drop(state);
        fire(kick);
        Ok(())
    }
    fn poll(&mut self) -> Option<RootResolution> {
        let mut state = self.0.state.lock().ok()?;
        let root = state.roots.pop_front()?;
        let kick = state.drained();
        drop(state);
        fire(kick);
        Some(root)
    }
    fn cancel(&mut self, id: u64) {
        self.0.cancel_request(id);
    }
}
pub struct RemoteSessionSink(RemoteClient);
impl SessionCommandSink for RemoteSessionSink {
    fn submit(&mut self, request: SessionCommandRequest) -> Result<(), ProtocolError> {
        let mut state = self.0.state.lock().map_err(|_| ProtocolError::Identity)?;
        state.submit(request.into_envelope(), None, Instant::now())?;
        let kick = state.kick();
        drop(state);
        fire(kick);
        Ok(())
    }
    fn poll(&mut self) -> Option<WireEnvelope> {
        let mut state = self.0.state.lock().ok()?;
        let session = state.sessions.pop_front()?;
        let kick = state.drained();
        drop(state);
        fire(kick);
        Some(session)
    }
    fn cancel(&mut self, id: u64) {
        self.0.cancel_request(id);
    }
}
pub struct RemoteTerminalTransport(RemoteClient);
impl RemoteTerminalTransport {
    /// Next output frame, including `done`. `None` is an empty poll, not the
    /// end of a resnapshot.
    pub fn poll_output(&mut self) -> Option<TerminalFrame> {
        let mut state = self.0.state.lock().ok()?;
        let Some(QueuedTerminal::Output(_)) = state.terminal.front() else {
            return None;
        };
        let Some(QueuedTerminal::Output(frame)) = state.terminal.pop_front() else {
            return None;
        };
        let kick = state.drained();
        drop(state);
        fire(kick);
        Some(frame)
    }

    /// True only after a completing frame was accepted. An empty poll does not
    /// set this, and a later `done: false` frame does not clear it.
    pub fn resnapshot_complete(&self) -> bool {
        self.0.state.lock().is_ok_and(|state| state.resnapshot_done)
    }

    fn enqueue(&self, operation: Operation) -> Result<(), PtyError> {
        let mut state = self.0.state.lock().map_err(|_| PtyError::Closed)?;
        if !state.connected || !matches!(state.status, TransportStatus::Connected) {
            return Err(PtyError::Closed);
        }
        if state.data.len() >= MAX_QUEUED_CHUNKS
            || state.terminal_pending.len() >= MAX_QUEUED_CHUNKS
        {
            return Err(PtyError::WouldBlock);
        }
        operation.validate().map_err(|_| PtyError::WouldBlock)?;
        let id = state.internal_id().map_err(|_| PtyError::Closed)?;
        let frame = WireEnvelope::new(state.identity.clone(), id, operation);
        state.terminal_pending.insert(id);
        state.data.push_back(frame);
        let kick = state.kick();
        drop(state);
        fire(kick);
        Ok(())
    }
}
impl TerminalTransport for RemoteTerminalTransport {
    fn poll(&mut self) -> Option<PtyEvent> {
        // Byte view only. `done` stays on [`Self::poll_output`]; an empty poll
        // is not completion.
        let mut state = self.0.state.lock().ok()?;
        let queued = state.terminal.pop_front()?;
        let kick = state.drained();
        drop(state);
        fire(kick);
        match queued {
            QueuedTerminal::Output(frame) => Some(PtyEvent::Data(frame.bytes)),
            QueuedTerminal::Other(event) => Some(event),
        }
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let chunks = bytes.len().div_ceil(MAX_CHUNK_BYTES);
        let mut state = self.0.state.lock().map_err(|_| PtyError::Closed)?;
        if !state.connected || !matches!(state.status, TransportStatus::Connected) {
            return Err(PtyError::Closed);
        }
        if chunks > MAX_QUEUED_CHUNKS.saturating_sub(state.data.len())
            || chunks > MAX_QUEUED_CHUNKS.saturating_sub(state.terminal_pending.len())
            || state.internal_id.checked_add(chunks as u64).is_none()
        {
            return Err(PtyError::WouldBlock);
        }
        for bytes in bytes.chunks(MAX_CHUNK_BYTES) {
            let data = Chunk::new(bytes.to_vec()).map_err(|_| PtyError::WouldBlock)?;
            let id = state.internal_id().map_err(|_| PtyError::Closed)?;
            let frame = WireEnvelope::new(
                state.identity.clone(),
                id,
                Operation::TerminalInput { data },
            );
            state.terminal_pending.insert(id);
            state.data.push_back(frame);
        }
        let kick = state.kick();
        drop(state);
        fire(kick);
        Ok(())
    }
    fn resize(&mut self, rows: u16, cols: u16) -> Result<(), PtyError> {
        self.enqueue(Operation::TerminalResize { rows, cols })
    }
    fn status(&self) -> TransportStatus {
        self.0
            .state
            .lock()
            .map(|s| s.status.clone())
            .unwrap_or(TransportStatus::Failed)
    }
    fn detach(&mut self) -> Result<(), PtyError> {
        self.0.disconnect();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_platform::ssh::SshEvent;
    use std::io;

    struct NullStream;

    impl ClientStream for NullStream {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> Option<SshEvent> {
            None
        }
        fn detach(&mut self) {}
    }

    /// Counts the transport loop's passes and waits on a signal, as
    /// `SshProcess` does. What is queued in `inbound` is read after a notify.
    #[derive(Clone, Default)]
    struct Counting {
        polls: Arc<std::sync::atomic::AtomicUsize>,
        sent: Arc<Mutex<Vec<u8>>>,
        inbound: Arc<Mutex<VecDeque<SshEvent>>>,
        signal: SshSignal,
    }
    struct CountingStream(Counting, u64);
    impl ClientStream for CountingStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.sent.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn poll(&mut self) -> Option<SshEvent> {
            self.0
                .polls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.0.inbound.lock().unwrap().pop_front()
        }
        fn detach(&mut self) {}
        fn wait(&mut self, timeout: Duration) {
            self.0.signal.wait(&mut self.1, timeout);
        }
        fn signal(&self) -> Option<SshSignal> {
            Some(self.0.signal.clone())
        }
    }
    impl Counting {
        fn polls(&self) -> usize {
            self.polls.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn feed(&self, frame: &WireEnvelope) {
            let bytes = encode(frame).unwrap();
            self.inbound
                .lock()
                .unwrap()
                .push_back(SshEvent::Data(bytes));
            self.signal.notify();
        }
        fn sent(&self) -> Vec<WireEnvelope> {
            let bytes = self.sent.lock().unwrap().clone();
            let mut decoder = FrameDecoder::new();
            let mut frames = Vec::new();
            let mut offset = 0;
            while offset < bytes.len() {
                let (n, frame) = decoder.push(&bytes[offset..]).unwrap();
                offset += n;
                frames.extend(frame);
            }
            frames
        }
    }

    fn until(what: &str, mut ready: impl FnMut() -> bool) {
        let started = Instant::now();
        while !ready() {
            assert!(started.elapsed() < Duration::from_secs(3), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// RE-05: an idle client does not wake on a fixed short period.
    #[test]
    fn an_idle_client_waits_for_its_next_deadline() {
        let stream = Counting::default();
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let hour = Duration::from_secs(3600);
        let _client = RemoteClient::with_timing(
            CountingStream(stream.clone(), 0),
            identity(),
            root,
            hour,
            hour,
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let before = stream.polls();
        std::thread::sleep(Duration::from_secs(1));
        let passes = stream.polls() - before;
        assert!(passes <= 3, "{passes} loop passes in an idle second");
    }

    /// The deadlines an idle client waits for still come: heartbeats go out,
    /// and a request nobody answers times out, with no other wake.
    #[test]
    fn heartbeats_and_request_timeouts_fire_while_idle() {
        let stream = Counting::default();
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::with_timing(
            CountingStream(stream.clone(), 0),
            identity(),
            root,
            Duration::from_millis(150),
            Duration::from_millis(400),
        )
        .unwrap();
        let id = client
            .request(
                Operation::GitRead {
                    command: GitRead::Status,
                },
                None,
            )
            .unwrap();
        let started = Instant::now();
        let mut reply = None;
        until("the request never timed out", || {
            reply = client.poll_reply();
            reply.is_some()
        });
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(350), "{elapsed:?}");
        let reply = reply.unwrap();
        assert_eq!(reply.request_id, id);
        assert_eq!(
            reply.operation,
            Operation::Error {
                code: ErrorCode::Timeout
            }
        );
        let heartbeats = || {
            stream
                .sent()
                .iter()
                .filter(|frame| matches!(frame.operation, Operation::Heartbeat))
                .count()
        };
        until("heartbeats stopped", || heartbeats() >= 3);
        assert!(client.is_connected());
        let passes = stream.polls();
        assert!(
            passes < 60,
            "{passes} loop passes for a few heartbeats and one timeout"
        );
    }

    /// Every kind of message the UI takes wakes it, not terminal output alone.
    #[test]
    fn every_delivered_message_kind_wakes_the_ui() {
        let stream = Counting::default();
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client =
            RemoteClient::new(CountingStream(stream.clone(), 0), identity(), root.clone()).unwrap();
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = wakes.clone();
        client.set_wake(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        let woke = || wakes.load(std::sync::atomic::Ordering::Relaxed);
        let identity = client.identity();
        let git = client
            .request(
                Operation::GitRead {
                    command: GitRead::Status,
                },
                None,
            )
            .unwrap();
        let validate = client
            .request(Operation::RootValidate { path: root.clone() }, Some(&root))
            .unwrap();
        let session = client.request(Operation::SessionState, None).unwrap();
        until("requests never went out", || stream.sent().len() == 3);
        let replies = [
            Operation::GitResult {
                command: GitRead::Status,
                offset: 0,
                data: Chunk::new(Vec::new()).unwrap(),
                done: true,
            },
            Operation::RootResult {
                requested: root.clone(),
                path: root.clone(),
                generation: 1,
            },
            Operation::SessionSnapshot {
                snapshot: snapshot(1),
            },
        ];
        let mut sink = client.session_sink();
        let mut resolver = client.root_resolver();
        for (id, operation) in [git, validate, session].into_iter().zip(replies) {
            let before = woke();
            stream.feed(&WireEnvelope::new(identity.clone(), id, operation));
            until("a reply did not wake the UI", || woke() > before);
        }
        assert!(client.poll_reply().is_some());
        assert!(resolver.poll().is_some());
        assert!(sink.poll().is_some());
        let before = woke();
        stream.feed(&WireEnvelope::new(
            identity.clone(),
            1u64 << 63,
            Operation::TerminalExit { code: 0 },
        ));
        until("a terminal exit did not wake the UI", || woke() > before);
        let before = woke();
        client.disconnect();
        until("a disconnect did not wake the UI", || woke() > before);
    }

    /// A UI that takes output slowly holds the stream back: what it did not
    /// take is not gathered in memory.
    #[test]
    fn output_the_ui_does_not_take_is_not_read_from_the_stream() {
        const FRAMES: usize = 400;
        let stream = Counting::default();
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client =
            RemoteClient::new(CountingStream(stream.clone(), 0), identity(), root).unwrap();
        let frame = WireEnvelope::new(
            client.identity(),
            1u64 << 63,
            Operation::TerminalOutput {
                data: Chunk::new(vec![b'x'; MAX_CHUNK_BYTES]).unwrap(),
                done: false,
            },
        );
        for _ in 0..FRAMES {
            stream.feed(&frame);
        }
        let left = || stream.inbound.lock().unwrap().len();
        let settled = || {
            let mut before = usize::MAX;
            until("the client went on reading", || {
                std::mem::replace(&mut before, left()) == left()
            });
            left()
        };
        // The queue, and at most two reads of 16 pieces.
        let queue = MAX_WAITING_OUTPUT / MAX_CHUNK_BYTES;
        assert!(FRAMES - settled() <= queue + 32, "{} left", left());
        let mut transport = client.terminal_transport();
        for _ in 0..40 {
            assert!(transport.poll().is_some());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(FRAMES - settled() <= 40 + queue + 32, "{} left", left());
        // Everything arrives.
        let mut taken = 40;
        until("output was lost", || {
            while transport.poll().is_some() {
                taken += 1;
            }
            taken == FRAMES
        });
    }

    /// Nobody takes the output of a tab that closes: the answer to the close
    /// comes through all the same.
    #[test]
    fn output_nobody_takes_does_not_hold_back_the_answer_to_a_close() {
        let stream = Counting::default();
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client =
            RemoteClient::new(CountingStream(stream.clone(), 0), identity(), root).unwrap();
        let identity = client.identity();
        let output = WireEnvelope::new(
            identity.clone(),
            1u64 << 63,
            Operation::TerminalOutput {
                data: Chunk::new(vec![b'x'; MAX_CHUNK_BYTES]).unwrap(),
                done: false,
            },
        );
        for _ in 0..400 {
            stream.feed(&output);
        }
        client.reset_for_close().unwrap();
        let id = client.request(Operation::Close, None).unwrap();
        stream.feed(&WireEnvelope::new(
            identity,
            id,
            Operation::Closed {
                confirmed: true,
                write_continues: false,
            },
        ));
        until("the close was not answered", || {
            client.poll_reply().is_some_and(|reply| {
                matches!(
                    reply.operation,
                    Operation::Closed {
                        confirmed: true,
                        ..
                    }
                )
            })
        });
    }

    /// A wake says whether it announces terminal output alone, so the UI can
    /// coalesce a hidden tab's output and still answer everything else.
    #[test]
    fn a_wake_says_whether_it_announces_terminal_output_only() {
        let stream = Counting::default();
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client =
            RemoteClient::new(CountingStream(stream.clone(), 0), identity(), root.clone()).unwrap();
        let kinds: Arc<Mutex<Vec<Delivery>>> = Arc::default();
        let seen = kinds.clone();
        client.set_delivery_wake(move |delivery| seen.lock().unwrap().push(delivery));
        let count = || kinds.lock().unwrap().len();
        let last = || kinds.lock().unwrap().last().copied();
        let identity = client.identity();
        stream.feed(&WireEnvelope::new(
            identity.clone(),
            1u64 << 63,
            Operation::TerminalOutput {
                data: Chunk::new(b"x".to_vec()).unwrap(),
                done: false,
            },
        ));
        until("terminal output did not wake the UI", || count() == 1);
        assert_eq!(last(), Some(Delivery::TerminalOutput));
        let session = client.request(Operation::SessionState, None).unwrap();
        until("the request never went out", || stream.sent().len() == 1);
        stream.feed(&WireEnvelope::new(
            identity.clone(),
            session,
            Operation::SessionSnapshot {
                snapshot: snapshot(1),
            },
        ));
        until("a reply did not wake the UI", || count() == 2);
        assert_eq!(last(), Some(Delivery::Other));
        let before = count();
        client.disconnect();
        until("a disconnect did not wake the UI", || count() > before);
        assert_eq!(last(), Some(Delivery::Other));
    }

    fn identity() -> Identity {
        Identity {
            authority: AuthorityId([7; 16]),
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        }
    }

    fn snapshot(revision: u64) -> made_bridge::state::SessionSnapshot {
        made_bridge::state::SessionSnapshot {
            revision,
            active_session_id: None,
            tabs_enabled: true,
            view_directory: None,
            sessions: Vec::new(),
        }
    }

    /// The generation a server named is of its connection.
    #[test]
    fn the_generation_a_server_named_goes_with_the_connection() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root.clone()).unwrap();
        let operation = Operation::RootSelect { path: root.clone() };
        let id = client.request(operation.clone(), Some(&root)).unwrap();
        let mut state = client.state.lock().unwrap();
        let named = Identity {
            generation: 4,
            ..state.identity.clone()
        };
        let stale = Operation::Error {
            code: ErrorCode::Stale,
        };
        state.receive(WireEnvelope::new(named, id, stale)).unwrap();
        assert_eq!(state.request_identity(&operation).generation, 4);
        state.disconnect();
        assert_eq!(state.request_identity(&operation).generation, 1);
    }

    #[test]
    fn reset_pending_frees_the_in_flight_queue_for_root_select() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        for _ in 0..MAX_IN_FLIGHT {
            client
                .request(
                    Operation::GitRead {
                        command: GitRead::Status,
                    },
                    None,
                )
                .unwrap();
        }
        assert!(matches!(
            client.request(
                Operation::GitRead {
                    command: GitRead::Status,
                },
                None,
            ),
            Err(ProtocolError::Limit)
        ));
        client.reset_pending().unwrap();
        let next = RemotePath::new(b"/next".to_vec()).unwrap();
        client
            .request(Operation::RootSelect { path: next.clone() }, Some(&next))
            .unwrap();
    }

    #[test]
    fn reset_pending_discards_late_old_replies() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        let old_id = client
            .request(
                Operation::GitRead {
                    command: GitRead::Status,
                },
                None,
            )
            .unwrap();
        client.reset_pending().unwrap();
        let mut state = client.state.lock().unwrap();
        let late = WireEnvelope::new(state.identity.clone(), old_id, Operation::Ack);
        assert!(
            state.receive(late).is_ok(),
            "late old-root replies must be drained, not disconnect the new root"
        );
        let late_internal =
            WireEnvelope::new(state.identity.clone(), state.internal_id, Operation::Ack);
        assert!(
            state.receive(late_internal).is_ok(),
            "late heartbeat/cancel replies must also be drained"
        );
    }

    /// The shell's folder rides the attach id, which every root change leaves
    /// behind: it is an event of the attachment, not an old-root reply.
    #[test]
    fn shell_folders_are_delivered_after_and_across_root_changes() {
        let path = |name: &str| RemotePath::new(name.as_bytes().to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), path("/project")).unwrap();
        let attach = client.request(Operation::SessionState, None).unwrap();
        {
            let mut state = client.state.lock().unwrap();
            state.pending.remove(&attach);
            state.attach_request = Some(attach);
        }
        let report = |folder: &str| {
            let mut state = client.state.lock().unwrap();
            let frame = WireEnvelope::new(
                state.identity.clone(),
                attach,
                Operation::ShellCwd { path: path(folder) },
            );
            state.receive(frame).unwrap();
        };
        let next = || client.poll_reply().map(|reply| reply.operation);
        for (generation, folder) in [(2, "/a"), (3, "/b")] {
            client.reset_pending().unwrap();
            client.set_root(path(folder), generation).unwrap();
            report("/after");
            assert_eq!(
                next(),
                Some(Operation::ShellCwd {
                    path: path("/after")
                })
            );
        }
        // Received but not yet read when the root changes.
        report("/during");
        client.reset_pending().unwrap();
        client.set_root(path("/c"), 4).unwrap();
        assert_eq!(
            next(),
            Some(Operation::ShellCwd {
                path: path("/during")
            })
        );
        assert_eq!(next(), None);
    }

    #[test]
    fn a_cancelled_request_frees_its_place_and_its_late_reply_is_drained() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        let ask = || {
            client.request(
                Operation::GitRead {
                    command: GitRead::Status,
                },
                None,
            )
        };
        let ids: Vec<_> = (0..MAX_IN_FLIGHT).map(|_| ask().unwrap()).collect();
        assert_eq!(ask(), Err(ProtocolError::Limit));
        // They have gone out: what never left has no late reply.
        let started = Instant::now();
        while !client.state.lock().unwrap().control.is_empty() {
            assert!(started.elapsed() < Duration::from_secs(2), "never sent");
            std::thread::sleep(Duration::from_millis(2));
        }
        client.cancel_request(ids[0]);
        let mut state = client.state.lock().unwrap();
        let reply = |request_id, identity: &Identity| {
            WireEnvelope::new(
                identity.clone(),
                request_id,
                Operation::GitResult {
                    command: GitRead::Status,
                    offset: 0,
                    data: Chunk::new(Vec::new()).unwrap(),
                    done: true,
                },
            )
        };
        let identity = state.identity.clone();
        for _ in 0..2 {
            assert_eq!(state.receive(reply(ids[0], &identity)), Ok(()));
        }
        assert!(state.replies.is_empty(), "drained");
        state.receive(reply(ids[1], &identity)).unwrap();
        assert_eq!(state.replies.len(), 1);
        // One that was never asked stays forged.
        let never = reply(ids[ids.len() - 1] + 1, &identity);
        assert_eq!(state.receive(never), Err(ProtocolError::Identity));
    }

    /// An error is sent on the lane of its own and overtakes frames of the same
    /// reply: what comes after it is drained, and the next reply is taken.
    #[test]
    fn frames_that_an_error_of_their_reply_overtook_are_drained() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        let read = |name: &str| {
            client
                .request(
                    Operation::DocumentImageRead {
                        document: RemotePath::new(b"/project/a.md".to_vec()).unwrap(),
                        target: LinkBytes::new(name).unwrap(),
                        owner: None,
                        grant: None,
                    },
                    None,
                )
                .unwrap()
        };
        let (first, second) = (read("a.png"), read("b.png"));
        let mut state = client.state.lock().unwrap();
        let identity = state.identity.clone();
        let frame = |id, name: &str, offset| {
            WireEnvelope::new(
                identity.clone(),
                id,
                Operation::DocumentImageResult {
                    document: RemotePath::new(b"/project/a.md".to_vec()).unwrap(),
                    target: LinkBytes::new(name).unwrap(),
                    state: MediaState::Loaded,
                    size: 100,
                    offset,
                    data: Chunk::new(vec![7]).unwrap(),
                    done: false,
                },
            )
        };
        for offset in 0..7 {
            state.receive(frame(first, "a.png", offset)).unwrap();
        }
        let stale = Operation::Error {
            code: ErrorCode::Stale,
        };
        state
            .receive(WireEnvelope::new(identity.clone(), first, stale))
            .unwrap();
        assert_eq!(state.replies.len(), 8);
        assert_eq!(state.receive(frame(first, "a.png", 7)), Ok(()));
        assert_eq!(state.replies.len(), 8, "drained");
        state.receive(frame(second, "b.png", 0)).unwrap();
        assert_eq!(state.replies.len(), 9);
        // A reply that ended as it should is not continued.
        let mut whole = frame(second, "b.png", 1);
        if let Operation::DocumentImageResult { data, done, .. } = &mut whole.operation {
            *data = Chunk::new(vec![7; 99]).unwrap();
            *done = true;
        }
        state.receive(whole).unwrap();
        assert_eq!(
            state.receive(frame(second, "b.png", 2)),
            Err(ProtocolError::Identity)
        );
    }

    #[test]
    fn a_late_reply_to_an_expired_request_is_dropped() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        let id = client
            .request(
                Operation::GitRead {
                    command: GitRead::Status,
                },
                None,
            )
            .unwrap();
        // The request has gone out before it expires.
        let started = Instant::now();
        while !client.state.lock().unwrap().control.is_empty() {
            assert!(started.elapsed() < Duration::from_secs(2), "never sent");
            std::thread::sleep(Duration::from_millis(2));
        }
        client
            .state
            .lock()
            .unwrap()
            .pending
            .get_mut(&id)
            .unwrap()
            .deadline = Instant::now();
        let started = Instant::now();
        while client.state.lock().unwrap().pending.contains_key(&id) {
            assert!(started.elapsed() < Duration::from_secs(2), "never expired");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(matches!(
            client.poll_reply().map(|reply| reply.operation),
            Some(Operation::Error {
                code: ErrorCode::Timeout
            })
        ));
        let mut state = client.state.lock().unwrap();
        let late = WireEnvelope::new(state.identity.clone(), id, Operation::Ack);
        assert!(state.receive(late).is_ok());
        assert!(state.connected);
        assert!(state.replies.is_empty());
    }

    #[test]
    fn only_the_most_recent_abandoned_ids_are_remembered_and_a_disconnect_forgets_them() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        // Holding the lock keeps the transport thread from sending anything;
        // taking each frame off the queue stands for it having been sent.
        let mut state = client.state.lock().unwrap();
        let mut ids = Vec::new();
        for _ in 0..=MAX_ABANDONED_IDS {
            let id = state.external_id + 1;
            let request = WireEnvelope::new(state.identity.clone(), id, Operation::Capabilities);
            state.submit(request, None, Instant::now()).unwrap();
            state.control.pop_front();
            state.cancel(id);
            state.control.clear();
            ids.push(id);
        }
        let identity = state.identity.clone();
        let late = |id| {
            WireEnvelope::new(
                identity.clone(),
                id,
                Operation::Error {
                    code: ErrorCode::Io,
                },
            )
        };
        assert_eq!(
            state.receive(late(ids[0])),
            Err(ProtocolError::Identity),
            "the oldest id was evicted"
        );
        assert!(state.receive(late(ids[1])).is_ok());
        assert!(state.receive(late(ids[MAX_ABANDONED_IDS])).is_ok());
        state.disconnect();
        assert!(state.abandoned.is_empty());
    }

    #[test]
    fn a_request_cancelled_before_it_was_sent_is_not_a_late_reply_to_tolerate() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        // The lock keeps the request queued: cancelling it drops it unsent.
        let mut state = client.state.lock().unwrap();
        let id = state.external_id + 1;
        let request = WireEnvelope::new(state.identity.clone(), id, Operation::Capabilities);
        state.submit(request, None, Instant::now()).unwrap();
        state.cancel(id);
        assert!(state.abandoned.is_empty());
        let reply = WireEnvelope::new(
            state.identity.clone(),
            id,
            Operation::Error {
                code: ErrorCode::Io,
            },
        );
        assert_eq!(state.receive(reply), Err(ProtocolError::Identity));
    }

    #[test]
    fn failed_attach_clears_the_unsolicited_event_source() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        let attach = client
            .request(Operation::Attach { rows: 24, cols: 80 }, None)
            .unwrap();
        let mut state = client.state.lock().unwrap();
        assert_eq!(state.attach_request, Some(attach));
        let identity = state.identity.clone();
        state
            .receive(WireEnvelope::new(
                identity,
                attach,
                Operation::Error {
                    code: ErrorCode::Unavailable,
                },
            ))
            .unwrap();
        assert_eq!(state.attach_request, None);
    }

    #[test]
    fn new_attachment_replaces_the_unsolicited_event_source() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root.clone()).unwrap();
        let first = client
            .request(
                Operation::Open {
                    resume: None,
                    directory: root,
                    target: LaunchTarget::Shell,
                    rows: 24,
                    cols: 80,
                    chat: false,
                },
                None,
            )
            .unwrap();
        {
            let mut state = client.state.lock().unwrap();
            let identity = state.identity.clone();
            state
                .receive(WireEnvelope::new(identity, first, Operation::Attached))
                .unwrap();
            assert_eq!(state.attach_request, Some(first));
        }

        let second = client
            .request(Operation::Attach { rows: 24, cols: 80 }, None)
            .unwrap();
        {
            let mut state = client.state.lock().unwrap();
            let identity = state.identity.clone();
            state
                .receive(WireEnvelope::new(identity, second, Operation::Attached))
                .unwrap();
            assert_eq!(state.attach_request, Some(second));
        }

        client.reset_pending().unwrap();
        let mut state = client.state.lock().unwrap();
        let old = WireEnvelope::new(
            state.identity.clone(),
            first,
            Operation::SessionSnapshot {
                snapshot: snapshot(1),
            },
        );
        assert!(state.receive(old).is_ok());
        assert!(
            state.sessions.is_empty(),
            "an old attach id must not remain an authorized event source"
        );
        let current = WireEnvelope::new(
            state.identity.clone(),
            second,
            Operation::SessionSnapshot {
                snapshot: snapshot(2),
            },
        );
        assert!(state.receive(current).is_ok());
        assert_eq!(state.sessions.len(), 1);
    }

    #[test]
    fn url_requests_are_accepted_only_under_the_current_attach_id() {
        let url = || Operation::OpenUrlRequest {
            url: "https://example.com/login".into(),
        };
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let client = RemoteClient::new(NullStream, identity(), root).unwrap();
        let first = client
            .request(Operation::Attach { rows: 24, cols: 80 }, None)
            .unwrap();
        {
            let mut state = client.state.lock().unwrap();
            let identity = state.identity.clone();
            // While the attach is still pending the push is dropped.
            state
                .receive(WireEnvelope::new(identity.clone(), first, url()))
                .unwrap();
            assert!(state.replies.is_empty());
            state
                .receive(WireEnvelope::new(identity, first, Operation::Attached))
                .unwrap();
        }
        let second = client
            .request(Operation::Attach { rows: 24, cols: 80 }, None)
            .unwrap();
        let mut state = client.state.lock().unwrap();
        let identity = state.identity.clone();
        state
            .receive(WireEnvelope::new(
                identity.clone(),
                second,
                Operation::Attached,
            ))
            .unwrap();
        state.replies.clear();
        // An earlier attach id and an unrelated id are not URL sources.
        for id in [first, second + 100] {
            state
                .receive(WireEnvelope::new(identity.clone(), id, url()))
                .unwrap();
            assert!(state.replies.is_empty(), "request id {id} must be dropped");
        }
        state
            .receive(WireEnvelope::new(identity, second, url()))
            .unwrap();
        assert!(matches!(
            state.replies.pop_front().map(|frame| frame.operation),
            Some(Operation::OpenUrlRequest { .. })
        ));
    }

    #[test]
    fn read_worktree_counts_sends_request_and_accepts_reply() {
        let root = RemotePath::new(b"/project".to_vec()).unwrap();
        let stream = Counting::default();
        let client =
            RemoteClient::new(CountingStream(stream.clone(), 0), identity(), root.clone()).unwrap();
        let id = client.read_worktree_counts().unwrap();
        // The transport thread may take it from the queue at any time: what
        // counts is that it is written.
        let mut sent = None;
        until("the request", || {
            let frame = stream.sent().into_iter().find(|it| it.request_id == id);
            sent = frame.map(|frame| frame.operation);
            sent.is_some()
        });
        assert_eq!(sent, Some(Operation::WorktreeCountsRead));
        {
            let mut state = client.state.lock().unwrap();
            let identity = state.identity.clone();
            state
                .receive(WireEnvelope::new(
                    identity,
                    id,
                    Operation::WorktreeCountsResult {
                        entries: vec![WorktreeCountEntry {
                            path: root.clone(),
                            counts: Some(crate::git::ChangeCounts {
                                conflicted: 0,
                                staged: 1,
                                modified: 2,
                                untracked: 3,
                            }),
                        }],
                        truncated: false,
                    },
                ))
                .unwrap();
        }
        let reply = client.poll_reply().unwrap();
        assert_eq!(reply.request_id, id);
        assert!(matches!(
            reply.operation,
            Operation::WorktreeCountsResult {
                ref entries,
                truncated: false
            } if entries.len() == 1 && entries[0].path == root
        ));
    }
}
