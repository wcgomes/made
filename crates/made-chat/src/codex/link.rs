//! How messages reach Codex: a process of its own, or the shared server.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use made_platform::LocalStream;
use serde_json::Value;
use tungstenite::protocol::frame::coding::{Data, OpCode};
use tungstenite::protocol::frame::Frame;
use tungstenite::protocol::Role;
use tungstenite::WebSocket;

use super::server::{config, Server};
use crate::process::{launch, lock, start, Input, Process};
use crate::wire::{Message, MAX_MESSAGE};
use crate::{Action, ChatError, Connection, Reason};

/// How long a server may take to answer before a process of its own is used.
const ANSWER: Duration = Duration::from_secs(5);

/// How long Codex may take to start the server.
const BEGIN: Duration = Duration::from_secs(10);

/// The most bytes of one message that the socket takes. The server cannot be
/// asked to send less, and a longer message would end the connection, so this
/// leaves room above [`MAX_MESSAGE`], from which on only the ends are used.
const LARGEST: usize = 16 * MAX_MESSAGE;

/// How much of the ends of a message over the limit is used.
const EDGE: usize = 4 * 1024;

/// The engine's side.
pub(super) enum Link {
    Own(Process),
    /// Complete frames for the server; `None` after goodbye.
    Shared(Option<Sender<Vec<u8>>>),
}

impl Link {
    /// Hands over one message without waiting. False when that is impossible.
    pub(super) fn write(&self, message: &Value) -> bool {
        match self {
            Self::Own(process) => process.write(message),
            Self::Shared(frames) => frames.as_ref().is_some_and(|frames| {
                let text = message.to_string().into_bytes();
                framed(Frame::message(text, OpCode::Data(Data::Text), true))
                    .is_some_and(|frame| frames.send(frame).is_ok())
            }),
        }
    }

    /// Ends the conversation with Codex after what was written.
    pub(super) fn leave(&mut self) {
        match self {
            Self::Own(process) => process.close_input(),
            Self::Shared(frames) => {
                let goodbye = framed(Frame::close(None));
                if let (Some(frames), Some(goodbye)) = (frames.take(), goodbye) {
                    let _ = frames.send(goodbye);
                }
            }
        }
    }

    /// The process that belongs to this conversation alone.
    pub(super) fn own(&self) -> Option<&Process> {
        match self {
            Self::Own(process) => Some(process),
            Self::Shared(_) => None,
        }
    }
}

/// The bytes of a frame, masked as a client has to.
fn framed(mut frame: Frame) -> Option<Vec<u8>> {
    let mut mask = [0; 4];
    getrandom::fill(&mut mask).ok()?;
    frame.header_mut().mask = Some(mask);
    let mut bytes = Vec::with_capacity(frame.len());
    frame.format(&mut bytes).ok()?;
    Some(bytes)
}

/// Uses the server at `socket` when it answers `greeting`, also after
/// `begin` started it, else `command`. `engine` also gets the server's answer.
pub(super) fn connect(
    socket: PathBuf,
    begin: Option<Command>,
    greeting: (&'static str, Value),
    mut command: Command,
    engine: impl FnOnce(Link, Option<Value>, Receiver<Input>) + Send + 'static,
    failed: impl FnOnce(ChatError) + Send + 'static,
) -> Result<Box<dyn Connection>, ChatError> {
    let (inputs, inbox) = channel();
    let (finished, done) = channel();
    let stage = Arc::new(Mutex::new(Stage::Choosing));
    let connection = Chosen {
        inputs: inputs.clone(),
        stage: stage.clone(),
        done,
    };
    start("made-chat", move || {
        let _finished: Sender<()> = finished;
        let server = greet(&socket, &greeting).or_else(|| {
            super::server::begin(begin?, BEGIN)
                .then(|| greet(&socket, &greeting))
                .flatten()
        });
        let mut now = lock(&stage);
        if matches!(*now, Stage::Closed) {
            return;
        }
        if let Some((server, answer)) = server {
            if let Ok((stream, frames)) = attend(server, inputs.clone()) {
                *now = Stage::Shared(stream);
                drop(now);
                return engine(Link::Shared(Some(frames)), Some(answer), inbox);
            }
        }
        match launch(&mut command, inputs) {
            Ok((process, own)) => {
                *now = Stage::Own(own);
                drop(now);
                engine(Link::Own(process), None, inbox);
            }
            Err(error) => {
                drop(now);
                failed(error);
            }
        }
    })?;
    Ok(Box::new(connection))
}

fn greet(socket: &std::path::Path, greeting: &(&str, Value)) -> Option<(Server, Value)> {
    let mut server = Server::connect(socket, Instant::now() + ANSWER, LARGEST).ok()??;
    let answer = server.ask(greeting.0, greeting.1.clone()).ok()??;
    Some((server, answer))
}

/// Starts the two threads that move bytes. One owner of the writing side, so
/// that a frame is never inside another.
fn attend(server: Server, inputs: Sender<Input>) -> io::Result<(LocalStream, Sender<Vec<u8>>)> {
    let stream = server.into_stream()?;
    let (frames, to_write) = channel::<Vec<u8>>();
    let mut output = stream.try_clone()?;
    let half = Half {
        stream: stream.try_clone()?,
        frames: frames.clone(),
        frame: Vec::new(),
    };
    let started = |_| io::Error::from(io::ErrorKind::Other);
    start("made-chat-write", move || {
        for frame in to_write {
            // The reader notices when the server has ended.
            if output.write_all(&frame).is_err() {
                return;
            }
        }
    })
    .map_err(started)?;
    start("made-chat-read", move || {
        let mut socket = WebSocket::from_raw_socket(half, Role::Client, Some(config(LARGEST)));
        while let Ok(message) = socket.read() {
            let tungstenite::Message::Text(text) = message else {
                continue;
            };
            let bytes = text.as_bytes();
            let message = if bytes.len() > MAX_MESSAGE {
                Message::TooLong {
                    start: bytes[..EDGE].to_vec(),
                    end: bytes[bytes.len() - EDGE..].to_vec(),
                }
            } else {
                Message::Whole(bytes.to_vec())
            };
            if inputs.send(Input::Message(message)).is_err() {
                break;
            }
        }
        let _ = inputs.send(Input::Ended);
    })
    .map_err(started)?;
    Ok((stream, frames))
}

/// The reading side of the socket. What the protocol itself has to answer goes
/// to the writing side as complete frames.
struct Half {
    stream: LocalStream,
    frames: Sender<Vec<u8>>,
    frame: Vec<u8>,
}

impl Read for Half {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buffer)
    }
}

impl Write for Half {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.frame.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.frame.is_empty() {
            let _ = self.frames.send(std::mem::take(&mut self.frame));
        }
        Ok(())
    }
}

enum Stage {
    Choosing,
    Own(Box<dyn Connection>),
    Shared(LocalStream),
    Closed,
}

struct Chosen {
    inputs: Sender<Input>,
    stage: Arc<Mutex<Stage>>,
    /// Ends with the engine.
    done: Receiver<()>,
}

impl Chosen {
    fn end(&self) -> Stage {
        std::mem::replace(&mut *lock(&self.stage), Stage::Closed)
    }
}

impl Connection for Chosen {
    fn send(&self, action: Action) -> Result<(), ChatError> {
        self.inputs
            .send(Input::Action(action))
            .map_err(|_| Reason::Ended.into())
    }

    fn outlives_tab(&self) -> bool {
        matches!(*lock(&self.stage), Stage::Shared(_))
    }

    fn close(self: Box<Self>, limit: Duration) {
        match self.end() {
            Stage::Own(own) => own.close(limit),
            Stage::Shared(stream) => {
                let _ = self.inputs.send(Input::Close);
                let _ = self.done.recv_timeout(limit);
                let _ = stream.shutdown(Shutdown::Both);
            }
            Stage::Choosing | Stage::Closed => {}
        }
    }
}

impl Drop for Chosen {
    fn drop(&mut self) {
        // Leaving the socket leaves the conversation; dropping a process ends
        // it.
        if let Stage::Shared(stream) = self.end() {
            let _ = self.inputs.send(Input::Close);
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}
