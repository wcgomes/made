//! A scripted agent for tests of the model, the view and the tab. It starts
//! no process.

use std::collections::HashSet;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::{
    Action, Activity, ChatError, Connection, Event, Open, Outlet, Reason, RequestId, Waker,
};

type Script = dyn FnMut(&Action) -> Result<Vec<Event>, ChatError> + Send;

/// The agent's side. A test keeps a clone to speak for the agent and to see
/// what reached it.
#[derive(Clone)]
pub struct FakeAgent(Arc<Mutex<State>>);

struct State {
    script: Box<Script>,
    outlet: Option<Outlet>,
    opened: Vec<Open>,
    taken: Vec<Action>,
    pending: HashSet<RequestId>,
}

impl FakeAgent {
    /// An agent that answers each action with the events that `script`
    /// returns, or refuses it.
    pub fn new(
        script: impl FnMut(&Action) -> Result<Vec<Event>, ChatError> + Send + 'static,
    ) -> Self {
        Self(Arc::new(Mutex::new(State {
            script: Box::new(script),
            outlet: None,
            opened: Vec::new(),
            taken: Vec::new(),
            pending: HashSet::new(),
        })))
    }

    /// An agent that says only what the test makes it say.
    pub fn silent() -> Self {
        Self::new(|_| Ok(Vec::new()))
    }

    /// Opens a connection as the function of a real agent does.
    pub fn open(
        &self,
        open: Open,
        events: Sender<Event>,
        waker: Waker,
    ) -> Result<Box<dyn Connection>, ChatError> {
        let mut state = self.state();
        state.opened.push(open);
        state.pending.clear();
        state.outlet = Some(Outlet::new(events, waker));
        Ok(Box::new(FakeConnection(self.clone())))
    }

    /// Reports an event. After `Activity::Ended`, or without a connection,
    /// nothing is reported.
    pub fn say(&self, event: Event) {
        let mut state = self.state();
        match &event {
            Event::Request(request) => {
                state.pending.insert(request.id.clone());
            }
            Event::RequestEnded(id) => {
                state.pending.remove(id);
            }
            _ => {}
        }
        let outlet = if matches!(event, Event::Activity(Activity::Ended(_))) {
            state.outlet.take()
        } else {
            state.outlet.clone()
        };
        drop(state);
        if let Some(outlet) = outlet {
            outlet.send(event);
        }
    }

    /// What each connection was opened with.
    pub fn opened(&self) -> Vec<Open> {
        self.state().opened.clone()
    }

    /// The actions that reached the agent, in order.
    pub fn taken(&self) -> Vec<Action> {
        self.state().taken.clone()
    }

    /// Whether a connection is open.
    pub fn is_open(&self) -> bool {
        self.state().outlet.is_some()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn take(&self, action: Action) -> Result<Vec<Event>, ChatError> {
        let mut state = self.state();
        if state.outlet.is_none() {
            return Err(Reason::Ended.into());
        }
        if let Action::Answer { request, .. } = &action {
            if !state.pending.contains(request) {
                return Err(Reason::Withdrawn.into());
            }
        }
        let events = (state.script)(&action)?;
        if let Action::Answer { request, .. } = &action {
            state.pending.remove(request);
        }
        state.taken.push(action);
        Ok(events)
    }
}

struct FakeConnection(FakeAgent);

impl Connection for FakeConnection {
    fn send(&self, action: Action) -> Result<(), ChatError> {
        for event in self.0.take(action)? {
            self.0.say(event);
        }
        Ok(())
    }

    fn close(self: Box<Self>, _limit: Duration) {
        self.0.state().outlet = None;
    }
}
