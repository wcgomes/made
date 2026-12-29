//! The private channel between the browser panel of an SSH tab and the
//! browsers on its server ([`crate::browser_host`]).
//!
//! It is a stream of bytes in each direction, carried in pieces by
//! [`crate::protocol::Operation::BrowserLink`] inside the tab's connection, and
//! has messages of its own: the tab's protocol knows nothing of them. Each side
//! has at most [`WINDOW`] bytes on the way that the other one did not take yet,
//! so that an image never keeps the terminal's output waiting for long.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::VecDeque,
    marker::PhantomData,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use crate::protocol::{Chunk, ProtocolError};

/// Most bytes on the way in one direction.
pub const WINDOW: usize = 128 * 1024;
/// Most bytes in one piece.
const PIECE: usize = 32 * 1024;
/// Most bytes of one message.
const MAX_MESSAGE: usize = 8 * 1024 * 1024;
/// Bytes that wait to be sent before a sender of bulk data has to wait too.
const MAX_WAITING: usize = 256 * 1024;
/// Bytes received and not taken before the other side has to wait.
const MAX_UNREAD: usize = 1024 * 1024;
/// How much raw data goes into one message, so that others get between.
pub const PART: usize = 32 * 1024;

/// A conversation of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Key {
    /// The key of the agent's integration.
    pub agent: String,
    pub id: String,
}

/// Where a connection to a browser leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Door {
    /// The stream of page images.
    Stream,
    /// Chrome's own debugging address.
    Chrome,
}

/// What the panel tells the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToHost {
    /// The first message.
    Hello {
        density: f32,
        /// The SHA-256 of the browser command that Made can send.
        offered: String,
        /// The conversations of the tab, the one on screen last.
        shown: Vec<Key>,
        nameless: Option<String>,
    },
    /// Pixels per point of the screen, for browsers that start from now on.
    Density(f32),
    /// The tab shows this conversation now.
    Show(Key),
    /// The agent that the tab was opened for, while it names no conversation.
    Nameless(Option<String>),
    /// Make a browser, of the conversation that the tab shows or of the next.
    Create {
        browser: u64,
        key: Option<Key>,
    },
    /// End a browser and discard what it kept.
    End {
        browser: u64,
    },
    /// End a browser's processes, which have no Chrome.
    EndProcesses {
        browser: u64,
    },
    /// Run the browser command.
    Run {
        call: u64,
        browser: u64,
        args: Vec<String>,
    },
    Connect {
        connection: u64,
        browser: u64,
        door: Door,
    },
    /// Raw bytes for a connection.
    Data {
        connection: u64,
    },
    Close {
        connection: u64,
    },
    /// The browser command follows in parts, with this size and SHA-256.
    Store {
        size: u64,
        sha256: String,
    },
    /// Raw bytes of it.
    StorePart,
    /// The user agreed: download a Chrome, once the browser command is stored.
    Download,
    /// Say again what there is: something outside this tab may have changed it.
    Look,
}

/// What the server tells the panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToPanel {
    State(HostState),
    /// The answer to a `Run`: raw standard output, `stdout` bytes long, and
    /// then the error output.
    Ran {
        call: u64,
        code: Option<i32>,
        stdout: usize,
    },
    /// The command of a `Run` did not start.
    NotRun {
        call: u64,
        reason: String,
    },
    Connected {
        connection: u64,
    },
    /// Raw bytes of a connection.
    Data {
        connection: u64,
    },
    /// It ended, or never came about.
    Close {
        connection: u64,
    },
    /// The browser command is stored, or why it is not.
    Stored {
        error: Option<String>,
    },
}

/// Everything the panel needs to know, sent when it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostState {
    /// The SHA-256 of the browser commands that the server has.
    pub stored: Vec<String>,
    pub chrome: ServerChrome,
    /// The command by which the user installs the system libraries that Chrome
    /// needs, where there is one.
    pub libraries: Option<String>,
    pub browsers: Vec<BrowserInfo>,
    /// Conversations of subagents, each with the one it belongs to.
    pub roots: Vec<(Key, Key)>,
}

/// The Chrome of a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerChrome {
    Found,
    /// There is none, and why the last download failed.
    Missing {
        failure: Option<String>,
    },
    /// Megabytes so far and in all; zeros before the first is known.
    Downloading {
        done: u64,
        total: u64,
    },
}

impl Default for ServerChrome {
    fn default() -> Self {
        Self::Missing { failure: None }
    }
}

/// One browser of the tab.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserInfo {
    pub browser: u64,
    pub key: Option<Key>,
    /// The process of the browser command, while it runs.
    pub process: Option<u32>,
    /// It streams images.
    pub streams: bool,
    /// How many commands agents gave so far.
    pub commands: u64,
    /// An agent's command waits until the browser can start.
    pub waits: bool,
}

/// One end of the channel: sends `Out` and receives `In`. Clones share it.
pub struct Link<In, Out> {
    inner: Arc<Inner>,
    kinds: PhantomData<fn(Out) -> In>,
}

pub type PanelLink = Link<ToPanel, ToHost>;
pub type HostLink = Link<ToHost, ToPanel>;

impl<In, Out> Clone for Link<In, Out> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            kinds: PhantomData,
        }
    }
}

struct Inner {
    state: Mutex<State>,
    changed: Condvar,
    /// Tells whoever carries the pieces that there is one.
    wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct State {
    closed: bool,
    waiting: VecDeque<u8>,
    /// Sent and not taken by the other side yet.
    on_the_way: usize,
    /// The start of a message whose rest did not come yet.
    partial: Vec<u8>,
    /// Whole messages without their length.
    unread: VecDeque<Vec<u8>>,
    unread_bytes: usize,
    /// Received and not given back yet.
    owed: usize,
}

impl State {
    /// How many received bytes to give back now: in larger steps, and none
    /// while nobody takes the messages.
    fn credit(&self) -> usize {
        let room = self.unread_bytes < MAX_UNREAD;
        let due = self.owed >= WINDOW / 4;
        if room && due {
            self.owed
        } else {
            0
        }
    }
}

impl<In: DeserializeOwned, Out: Serialize> Link<In, Out> {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::default(),
                changed: Condvar::new(),
                wake: Box::new(wake),
            }),
            kinds: PhantomData,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Send a message without waiting. False once the channel is closed.
    pub fn send(&self, message: &Out) -> bool {
        self.queue(self.lock(), message, &[&[]])
    }

    /// Send a message with raw data, waiting while much is on its way already.
    pub fn send_data(&self, message: &Out, data: &[&[u8]]) -> bool {
        let state = self
            .inner
            .changed
            .wait_while(self.lock(), |state| {
                !state.closed && state.waiting.len() > MAX_WAITING
            })
            .unwrap_or_else(PoisonError::into_inner);
        self.queue(state, message, data)
    }

    fn queue(&self, mut state: MutexGuard<'_, State>, message: &Out, data: &[&[u8]]) -> bool {
        let Ok(header) = serde_json::to_vec(message) else {
            return false;
        };
        let length = header.len() + 1 + data.iter().map(|part| part.len()).sum::<usize>();
        let Some(length) = u32::try_from(length)
            .ok()
            .filter(|_| length <= MAX_MESSAGE && !state.closed)
        else {
            return false;
        };
        state.waiting.extend(length.to_be_bytes());
        // JSON has no zero byte.
        state.waiting.extend(header);
        state.waiting.push_back(0);
        for part in data {
            state.waiting.extend(*part);
        }
        drop(state);
        (self.inner.wake)();
        true
    }

    /// The next message and its raw data. `None` once the channel is closed.
    pub fn receive(&self) -> Option<(In, Vec<u8>)> {
        self.take(None)
    }

    /// The same, but also `None` when no message came in time.
    pub fn receive_timeout(&self, timeout: Duration) -> Option<(In, Vec<u8>)> {
        self.take(Some(Instant::now() + timeout))
    }

    fn take(&self, deadline: Option<Instant>) -> Option<(In, Vec<u8>)> {
        let mut state = self.lock();
        let message = loop {
            if let Some(message) = state.unread.pop_front() {
                break message;
            }
            if state.closed {
                return None;
            }
            state = match deadline {
                None => self
                    .inner
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.checked_duration_since(Instant::now())?;
                    self.inner
                        .changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        };
        let before = state.credit();
        state.unread_bytes -= message.len();
        let gives_back = before == 0 && state.credit() > 0;
        drop(state);
        if gives_back {
            (self.inner.wake)();
        }
        let end = message.iter().position(|byte| *byte == 0);
        let parsed = end.and_then(|end| {
            let header = serde_json::from_slice(&message[..end]).ok()?;
            Some((header, message[end + 1..].to_vec()))
        });
        if parsed.is_none() {
            self.end();
        }
        parsed
    }
}

impl<In, Out> Link<In, Out> {
    /// Whether `other` is this same end.
    #[must_use]
    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn is_closed(&self) -> bool {
        let state = self.inner.state.lock();
        state.unwrap_or_else(PoisonError::into_inner).closed
    }

    /// End the channel on this side: nothing more is sent or received.
    pub fn close(&self) {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *state = State {
            closed: true,
            ..State::default()
        };
        drop(state);
        self.inner.changed.notify_all();
    }

    /// The same, and whoever carries the pieces learns it. Not for that one
    /// itself.
    pub fn end(&self) {
        self.close();
        (self.inner.wake)();
    }

    /// For whoever carries the pieces: the next one, if one may go now.
    pub(crate) fn next_piece(&self) -> Option<(u32, Chunk)> {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let room = WINDOW.saturating_sub(state.on_the_way).min(PIECE);
        let length = state.waiting.len().min(room);
        let credit = state.credit();
        if length == 0 && credit == 0 {
            return None;
        }
        let data: Vec<u8> = state.waiting.drain(..length).collect();
        state.on_the_way += length;
        state.owed -= credit;
        drop(state);
        self.inner.changed.notify_all();
        Some((u32::try_from(credit).ok()?, Chunk::new(data).ok()?))
    }

    /// For whoever carries the pieces: one came.
    pub(crate) fn accept(&self, credit: u32, data: &[u8]) -> Result<(), ProtocolError> {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return Ok(());
        }
        let accepted = Self::add(&mut state, credit, data);
        let sends = credit > 0 && !state.waiting.is_empty() || state.credit() > 0;
        drop(state);
        self.inner.changed.notify_all();
        if accepted.is_err() {
            self.close();
        } else if sends {
            (self.inner.wake)();
        }
        accepted
    }

    fn add(state: &mut State, credit: u32, data: &[u8]) -> Result<(), ProtocolError> {
        state.on_the_way = state
            .on_the_way
            .checked_sub(credit as usize)
            .ok_or(ProtocolError::Malformed)?;
        state.owed += data.len();
        // With what waits to be given back, the other side kept to its window.
        if state.owed > WINDOW {
            return Err(ProtocolError::Limit);
        }
        state.partial.extend_from_slice(data);
        let mut start = 0;
        while let Some(length) = state.partial[start..].first_chunk::<4>() {
            let length = u32::from_be_bytes(*length) as usize;
            if length > MAX_MESSAGE {
                return Err(ProtocolError::Limit);
            }
            let Some(message) = state.partial.get(start + 4..start + 4 + length) else {
                break;
            };
            state.unread.push_back(message.to_vec());
            state.unread_bytes += length;
            start += 4 + length;
        }
        state.partial.drain(..start);
        Ok(())
    }
}

/// Carry the pieces between two ends in this process until one closes. For
/// tests, in place of a connection.
#[doc(hidden)]
pub fn carry<A: Send + 'static, B: Send + 'static>(panel: Link<A, B>, host: Link<B, A>) {
    std::thread::spawn(move || {
        while !panel.is_closed() && !host.is_closed() {
            while let Some((credit, data)) = panel.next_piece() {
                let _ = host.accept(credit, data.as_bytes());
            }
            while let Some((credit, data)) = host.next_piece() {
                let _ = panel.accept(credit, data.as_bytes());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panel.close();
        host.close();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn pair() -> (PanelLink, HostLink) {
        (Link::new(|| {}), Link::new(|| {}))
    }

    /// Carry pieces both ways until none is left. Returns the most bytes that
    /// one direction had on the way.
    fn carry(panel: &PanelLink, host: &HostLink) -> usize {
        let mut most = 0;
        loop {
            let there: Vec<_> = std::iter::from_fn(|| panel.next_piece()).collect();
            let back: Vec<_> = std::iter::from_fn(|| host.next_piece()).collect();
            if there.is_empty() && back.is_empty() {
                return most;
            }
            for (pieces, link) in [(there, None), (back, Some(panel))] {
                most = most.max(pieces.iter().map(|(_, data)| data.as_bytes().len()).sum());
                for (credit, data) in pieces {
                    match link {
                        Some(panel) => panel.accept(credit, data.as_bytes()).unwrap(),
                        None => host.accept(credit, data.as_bytes()).unwrap(),
                    }
                }
            }
        }
    }

    #[test]
    fn messages_arrive_whole_and_in_order_within_the_window() {
        let (panel, host) = pair();
        let image: Vec<u8> = (0..1_000_000_u32).map(|n| n as u8).collect();
        assert!(host.send_data(&ToPanel::Data { connection: 1 }, &[&image]));
        assert!(host.send(&ToPanel::Close { connection: 1 }));
        assert!(panel.send(&ToHost::Close { connection: 2 }));
        assert!(carry(&panel, &host) <= WINDOW);
        assert_eq!(
            panel.receive(),
            Some((ToPanel::Data { connection: 1 }, image))
        );
        assert_eq!(
            panel.receive(),
            Some((ToPanel::Close { connection: 1 }, Vec::new()))
        );
        assert_eq!(
            host.receive(),
            Some((ToHost::Close { connection: 2 }, Vec::new()))
        );
        assert!(host.receive_timeout(Duration::from_millis(1)).is_none());
    }

    #[test]
    fn a_receiver_that_takes_nothing_holds_the_sender_and_then_frees_it() {
        let (panel, host) = pair();
        let part = vec![7; 64 * 1024];
        let mut sent = 0;
        while !host.lock().waiting.iter().any(|_| true) && sent < 100 {
            host.send(&ToPanel::Close { connection: 0 });
            host.send_data(&ToPanel::Data { connection: 1 }, &[&part]);
            carry(&panel, &host);
            sent += 1;
        }
        assert!(sent < 100, "nothing held it");
        assert!(panel.lock().unread_bytes < MAX_UNREAD + 2 * WINDOW);
        let mut received = 0;
        while received < 2 * sent {
            assert!(panel.receive_timeout(Duration::from_secs(1)).is_some());
            received += 1;
            carry(&panel, &host);
        }
    }

    #[test]
    fn whoever_carries_is_woken_for_every_side_that_can_go_on() {
        let woken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&woken);
        let host: HostLink = Link::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        host.send_data(&ToPanel::Data { connection: 1 }, &[&[0; 2 * WINDOW]]);
        assert_eq!(woken.load(Ordering::Relaxed), 1);
        while host.next_piece().is_some() {}
        host.accept(PIECE as u32, &[]).unwrap();
        assert_eq!(woken.load(Ordering::Relaxed), 2);
        assert!(host.next_piece().is_some());
    }

    #[test]
    fn nonsense_closes_the_channel_and_frees_those_who_wait() {
        let (panel, host) = pair();
        assert!(host.accept(1, &[]).is_err(), "credit for nothing");
        assert!(host.is_closed() && !host.send(&ToPanel::Close { connection: 1 }));
        assert!(panel.accept(0, &[255; 8]).is_err(), "too long");
        assert_eq!(panel.receive(), None);

        let (panel, host) = pair();
        host.accept(0, &[0, 0, 0, 2, b'x', 0]).unwrap();
        assert_eq!(host.receive(), None);
        let waits = panel.clone();
        let waiting = std::thread::spawn(move || waits.receive());
        std::thread::sleep(Duration::from_millis(20));
        panel.close();
        assert_eq!(waiting.join().unwrap(), None);
    }
}
