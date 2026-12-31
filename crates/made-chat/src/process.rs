//! An agent that runs as a child process and exchanges one JSON message per
//! line: the part that every such connection has in common.
//!
//! Each connection has one thread that knows the conversation, its engine. It
//! takes what the agent says and what the user does from one [`Input`]
//! channel, so nothing needs a lock and events keep their order. Three more
//! threads only move bytes: one reads messages, one reads what the agent
//! writes about errors, one writes. All of them sleep while nothing happens.

use std::io::{BufReader, Read, Write};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use made_platform::{AgentChild, AgentPipes};

use crate::wire::{Message, MessageReader};
use crate::{Action, ChatError, Connection, Reason};

/// How much of the agent's error output is kept, to tell why it ended.
const ERRORS: usize = 8 * 1024;

/// What an engine reacts to.
pub(crate) enum Input {
    Message(Message),
    /// The agent closed its output, which it does by ending.
    Ended,
    Action(Action),
    /// The connection is being closed or was dropped: say goodbye and report
    /// nothing more.
    Close,
}

/// The engine's side of the agent's process.
pub(crate) struct Process {
    child: Arc<Mutex<Held>>,
    /// The process of `child`, which is held for long at times.
    id: Arc<AtomicU32>,
    lines: Option<Sender<Vec<u8>>>,
    errors: Arc<Mutex<Vec<u8>>>,
    inputs: Sender<Input>,
    leaving: Arc<Leaving>,
}

/// Whether the agent goes on when the connection is left.
#[derive(Default)]
struct Leaving {
    /// The engine knows an agent that does.
    can: AtomicBool,
    /// The owner wants it.
    asked: AtomicBool,
}

/// The agent's process, which its engine may replace.
struct Held {
    child: AgentChild,
    /// The connection is closed: nothing may start any more.
    closed: bool,
    /// Ends when everything for the agent was written.
    written: Receiver<()>,
}

/// Starts `command` and gives its process to `engine`, which runs on a thread
/// of its own until it returns. The program is started directly, never through
/// a shell.
pub(crate) fn connect(
    command: &mut Command,
    engine: impl FnOnce(Process, Receiver<Input>) + Send + 'static,
) -> Result<Box<dyn Connection>, ChatError> {
    let (inputs, inbox) = channel();
    let (process, connection) = launch(command, inputs)?;
    start("made-chat", move || engine(process, inbox))?;
    Ok(connection)
}

/// Starts `command` for an engine that already runs and takes from the other
/// end of `inputs`.
pub(crate) fn launch(
    command: &mut Command,
    inputs: Sender<Input>,
) -> Result<(Process, Box<dyn Connection>), ChatError> {
    let failed = |_| ChatError::from(Reason::NotStarted);
    let (child, pipes) = AgentChild::spawn(command).map_err(failed)?;
    let id = Arc::new(AtomicU32::new(child.id()));
    let (lines, errors, written) = attend(pipes, inputs.clone())?;
    let child = Arc::new(Mutex::new(Held {
        child,
        closed: false,
        written,
    }));
    let leaving = Arc::new(Leaving::default());
    let process = Process {
        child: child.clone(),
        id: id.clone(),
        lines: Some(lines),
        errors,
        inputs: inputs.clone(),
        leaving: leaving.clone(),
    };
    let connection = ProcessConnection {
        inputs,
        child,
        id,
        leaving,
        closed: false,
    };
    Ok((process, Box::new(connection)))
}

/// Starts the threads that move the bytes of one process.
fn attend(pipes: AgentPipes, messages: Sender<Input>) -> Result<Attended, ChatError> {
    let errors = Arc::new(Mutex::new(Vec::new()));
    let (lines, to_write) = channel::<Vec<u8>>();
    let (writes, written) = channel::<()>();
    start("made-chat-read", move || {
        let mut reader = MessageReader::new(BufReader::with_capacity(64 * 1024, pipes.output));
        while let Ok(Some(message)) = reader.read() {
            if messages.send(Input::Message(message)).is_err() {
                return;
            }
        }
        let _ = messages.send(Input::Ended);
    })?;
    let kept = errors.clone();
    start("made-chat-errors", move || {
        let mut input = pipes.errors;
        let mut chunk = [0; 1024];
        while let Ok(read @ 1..) = input.read(&mut chunk) {
            let mut kept = lock(&kept);
            kept.extend_from_slice(&chunk[..read]);
            let excess = kept.len().saturating_sub(ERRORS);
            kept.drain(..excess);
        }
    })?;
    start("made-chat-write", move || {
        let _writes = writes;
        let mut output = pipes.input;
        for line in to_write {
            // The reader notices when the agent has ended.
            if output
                .write_all(&line)
                .and_then(|()| output.flush())
                .is_err()
            {
                return;
            }
        }
    })?;
    Ok((lines, errors, written))
}

/// What is to be written, what was read of the errors, and what ends when all
/// was written.
type Attended = (Sender<Vec<u8>>, Arc<Mutex<Vec<u8>>>, Receiver<()>);

pub(crate) fn start(name: &str, run: impl FnOnce() + Send + 'static) -> Result<(), ChatError> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map(drop)
        .map_err(|_| Reason::NotStarted.into())
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Process {
    /// Starts `command` in the place of an agent that has ended. The engine
    /// and the connection keep what they have.
    pub(crate) fn replace(&mut self, command: &mut Command) -> Result<(), ChatError> {
        let mut held = lock(&self.child);
        if held.closed {
            return Err(Reason::Ended.into());
        }
        let failed = |_| ChatError::from(Reason::NotStarted);
        let (child, pipes) = AgentChild::spawn(command).map_err(failed)?;
        self.id.store(child.id(), Ordering::Relaxed);
        held.child = child;
        let (lines, errors, written) = attend(pipes, self.inputs.clone())?;
        held.written = written;
        self.lines = Some(lines);
        self.errors = errors;
        Ok(())
    }

    /// Hands over one message without waiting. False when input was closed.
    pub(crate) fn write(&self, message: &serde_json::Value) -> bool {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        self.lines
            .as_ref()
            .is_some_and(|lines| lines.send(line).is_ok())
    }

    /// Ends the agent's input after what was written.
    pub(crate) fn close_input(&mut self) {
        self.lines = None;
    }

    /// Says that this agent finishes its work when its input ends.
    pub(crate) fn finishes_alone(&self) {
        let can = made_platform::AGENTS_OUTLIVE_OWNER;
        self.leaving.can.store(can, Ordering::Release);
    }

    /// Lets the agent go on when the owner wants that. Whether it does.
    pub(crate) fn let_go(&self) -> bool {
        self.leaving.asked.load(Ordering::Acquire) && lock(&self.child).child.let_go()
    }

    /// Notes what the agent has started, see [`AgentChild::remember`]. For
    /// moments at which it starts or ends something.
    pub(crate) fn remember(&self) {
        lock(&self.child).child.remember();
    }

    /// Waits for the exit of an agent that closed its output.
    pub(crate) fn exit(&self, limit: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + limit;
        loop {
            if let Ok(Some(status)) = lock(&self.child).child.try_wait() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The end of what the agent wrote about errors: content, not for a log.
    pub(crate) fn errors(&self) -> String {
        String::from_utf8_lossy(&lock(&self.errors)).into_owned()
    }

    /// Ends whatever is left of the agent and of what it started.
    pub(crate) fn end(&self) {
        lock(&self.child).child.end();
    }
}

struct ProcessConnection {
    inputs: Sender<Input>,
    child: Arc<Mutex<Held>>,
    /// The process of `child`, which is held for long at times.
    id: Arc<AtomicU32>,
    leaving: Arc<Leaving>,
    closed: bool,
}

impl Connection for ProcessConnection {
    fn send(&self, action: Action) -> Result<(), ChatError> {
        self.inputs
            .send(Input::Action(action))
            .map_err(|_| Reason::Ended.into())
    }

    fn process(&self) -> Option<u32> {
        Some(self.id.load(Ordering::Relaxed))
    }

    fn can_leave(&self) -> bool {
        self.leaving.can.load(Ordering::Acquire)
    }

    fn leave_at_work(self: Box<Self>, limit: Duration) {
        let began = Instant::now();
        self.leaving.asked.store(true, Ordering::Release);
        let child = self.child.clone();
        // The engine lets it go instead of ending it, and `close` returns.
        self.close(limit);
        // Nothing is ever sent: this waits until the last line was written.
        let left = limit.saturating_sub(began.elapsed());
        let _ = lock(&child).written.recv_timeout(left);
    }

    /// The agent gets two fifths of the time to end by itself and as much
    /// again after it was asked to. The rest is for ending it by force.
    fn close(mut self: Box<Self>, limit: Duration) {
        self.closed = true;
        let began = Instant::now();
        let _ = self.inputs.send(Input::Close);
        let mut asked = false;
        let mut looked = None;
        loop {
            let mut held = lock(&self.child);
            let child = &mut held.child;
            let gone = child.is_free() || !matches!(child.try_wait(), Ok(None));
            if gone || began.elapsed() >= limit * 4 / 5 {
                break;
            }
            if looked.is_none_or(|at: Instant| at.elapsed() >= Duration::from_millis(100)) {
                child.remember();
                looked = Some(Instant::now());
            }
            if !asked && began.elapsed() >= limit * 2 / 5 {
                child.terminate();
                asked = true;
            }
            drop(held);
            thread::sleep(Duration::from_millis(5));
        }
        end(&self.child);
    }
}

/// For good: nothing takes its place.
fn end(held: &Mutex<Held>) {
    let mut held = lock(held);
    held.closed = true;
    held.child.end();
}

impl Drop for ProcessConnection {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.inputs.send(Input::Close);
            end(&self.child);
        }
    }
}
