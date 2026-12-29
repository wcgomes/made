//! The connection to OpenCode, over the HTTP interface and the event stream of
//! the service that all its interfaces share.
//!
//! A thread owns the state of the conversation. It takes the actions of the
//! user and the events of the service one after the other and asks the service
//! itself, so nothing that it reports is out of order. What it has to know it
//! reads after it has begun to receive events; so nothing is missed between
//! the two, and what arrives twice changes nothing.
//!
//! The service belongs to the user and serves other conversations. Closing the
//! connection leaves it, and an answer in progress, as they are.

mod actions;
mod ask;
mod content;
mod events;
mod http;
mod rewind;
mod servers;
mod service;
mod settings;
mod stream;
mod usage;
mod worker;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::{Action, ChatError, Connection, Event, Found, Open, Outlet, Reason, RequestId, Waker};
use http::Sockets;
use service::Finder;
use worker::{Input, Worker};

/// A standing instruction for the agent, which the service keeps with the
/// conversation and does not show as a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instruction {
    /// Another one with the same name takes its place.
    pub key: &'static str,
    pub text: String,
}

/// Opens a conversation of OpenCode.
pub fn open(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    open_instructed(open, Vec::new(), events, waker)
}

/// Like [`open`], and gives the conversation `instructions` before the next
/// message. When the service refuses one, the conversation goes on without it.
pub fn open_instructed(
    open: Open,
    instructions: Vec<Instruction>,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    open_with_usage(open, instructions, None, events, waker)
}

/// Opens the chat with the app-owned usage plugin available to a new service.
/// Services that already run keep their existing plugin configuration.
pub fn open_with_usage(
    open: Open,
    instructions: Vec<Instruction>,
    usage_plugin: Option<PathBuf>,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    let (inputs, receiver) = channel();
    let (ended, end) = channel();
    let sockets = Sockets::default();
    let pending = Pending::default();
    let worker = Worker::new(
        open,
        instructions,
        Outlet::new(events, waker),
        sockets.clone(),
        pending.clone(),
        inputs.clone(),
        receiver,
    )
    .with_usage_plugin(usage_plugin);
    std::thread::Builder::new()
        .name("opencode-chat".into())
        .spawn(move || {
            worker.run();
            let _ = ended.send(());
        })
        .map_err(|_| Reason::NotStarted)?;
    Ok(Box::new(OpenCode {
        inputs,
        pending,
        sockets,
        end: Mutex::new(end),
    }))
}

/// The files and images in the conversation `open` names, which another window
/// may show. `None` where no service runs: none is started for it.
pub fn look(open: &Open) -> Option<Found> {
    let session = open.conversation.as_ref()?.as_str();
    let service = Finder::new(open).running(&Sockets::default()).ok()??;
    let path = worker::Worker::session_path(session, "");
    let info = service.client.get(&path).ok()?;
    let reverted = info["data"]["revert"]["messageID"].as_str();
    let folder = &open.folder;
    let found = worker::found_from(&service.client, session, None, reverted, folder);
    Some(found)
}

/// The requests that wait for an answer; `None` after the end.
#[derive(Clone)]
struct Pending(Arc<Mutex<Option<HashSet<RequestId>>>>);

impl Default for Pending {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Some(HashSet::new()))))
    }
}

impl Pending {
    fn lock(&self) -> MutexGuard<'_, Option<HashSet<RequestId>>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn add(&self, id: &RequestId) {
        if let Some(pending) = self.lock().as_mut() {
            pending.insert(id.clone());
        }
    }

    fn remove(&self, id: &RequestId) {
        if let Some(pending) = self.lock().as_mut() {
            pending.remove(id);
        }
    }
}

struct OpenCode {
    inputs: Sender<Input>,
    pending: Pending,
    sockets: Sockets,
    end: Mutex<Receiver<()>>,
}

impl Connection for OpenCode {
    fn send(&self, action: Action) -> Result<(), ChatError> {
        let mut pending = self.pending.lock();
        let pending = pending.as_mut().ok_or(Reason::Ended)?;
        if let Action::Answer { request, .. } = &action {
            // One answer is enough; a refused one waits again.
            if !pending.remove(request) {
                return Err(Reason::Withdrawn.into());
            }
        }
        self.inputs
            .send(Input::Action(action))
            .map_err(|_| Reason::Ended.into())
    }

    fn outlives_tab(&self) -> bool {
        true
    }

    fn close(self: Box<Self>, limit: Duration) {
        self.leave();
        let end = self.end.lock().unwrap_or_else(|error| error.into_inner());
        let _ = end.recv_timeout(limit);
    }
}

impl OpenCode {
    fn leave(&self) {
        self.sockets.close();
        let _ = self.inputs.send(Input::Close);
    }
}

impl Drop for OpenCode {
    fn drop(&mut self) {
        self.leave();
    }
}
