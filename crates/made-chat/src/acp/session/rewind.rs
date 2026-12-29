//! Taking back messages, for an agent that has requests for it, and branches.

use serde_json::{json, Value};

use super::{code, words, Asked, Known, Ours, Session};
use crate::acp::{list, string};
use crate::items::Items;
use crate::text::moment;
use crate::{
    Activity, Branch, ChatError, ContextUse, Cost, Event, Function, ItemKind, OptionKind, Outcome,
    Part, Point, PointId, Points, Preview, Reason, Rewound, Scope, TaskId, TaskState, UserMessage,
};

/// Messages that a list offers.
const POINTS: usize = 100;

/// The protocol's errors for a request that was refused as it is, before
/// anything was done: not known, not valid, or about nothing there is.
const REFUSED: [i64; 4] = [-32600, -32601, -32602, -32002];

/// What is on its way with the agent.
#[derive(Default)]
pub(super) struct Rewind {
    /// The newest message when the list was made.
    newest: Option<PointId>,
    taken: Option<Taken>,
    /// Whether messages come before the one that is being taken back.
    follows: bool,
    /// The highest number of a message while the conversation is read again.
    highest: Option<u64>,
}

impl Rewind {
    /// The history has a message with this number.
    pub(super) fn saw(&mut self, number: Option<u64>) {
        self.highest = self.highest.max(number);
    }
}

/// A message that the agent took back, or may have.
struct Taken {
    number: u64,
    text: String,
    error: Option<ChatError>,
    follows: bool,
    /// What still ran.
    tasks: Vec<Known>,
}

impl Session {
    pub(super) fn list_points(&mut self) {
        let asks = self.agent.points(&self.id);
        match asks.filter(|_| self.is_free()) {
            Some((method, params)) => {
                self.ask(method, params, Ours::Points(None));
            }
            None => self.emit(Event::Points(Err(Reason::Refused.into()))),
        }
    }

    /// Files stay in any case.
    pub(super) fn preview(&mut self, point: PointId) {
        let preview = Ok(Preview {
            files: Some(Vec::new()),
            ..Preview::default()
        });
        self.emit(Event::Preview { point, preview });
    }

    pub(super) fn take_back(&mut self, point: Option<PointId>, scope: Scope) {
        let asks = self.agent.points(&self.id);
        let is_possible = self.is_free() && scope == Scope::Conversation;
        let asks = asks.zip(point).filter(|_| is_possible);
        match asks {
            // The numbers of messages begin again when some are taken back
            // elsewhere, so they are looked up first.
            Some(((method, params), point)) => {
                self.ask(method, params, Ours::Points(Some(point)));
            }
            None => {
                let refused = Rewound::refused(Function::TakeBack, scope, Reason::Refused.into());
                self.emit(Event::Rewound(refused));
            }
        }
    }

    fn is_free(&self) -> bool {
        self.own.is_none() && !self.working && self.replay.is_none()
    }

    pub(super) fn pointed(&mut self, wanted: Option<PointId>, answer: Result<&Value, &Value>) {
        let error = match answer {
            Ok(answer) if inner(answer).get("rewind_points").is_some() => None,
            Ok(_) => Some(Reason::Protocol.into()),
            Err(error) => Some(ChatError::with_detail(Reason::Refused, words(error))),
        };
        if let Some(error) = error {
            return match wanted {
                Some(_) => self.keep(error),
                None => self.emit(Event::Points(Err(error))),
            };
        }
        let stored = list(inner(answer.unwrap_or(&Value::Null)), "rewind_points");
        let mut points: Vec<(u64, Point)> = stored.iter().filter_map(point).collect();
        points.sort_by_key(|(number, _)| *number);
        let newest = points.last().map(|(_, point)| point.id.clone());
        let Some(wanted) = wanted else {
            self.rewind.newest = newest;
            let more = points.len() > POINTS;
            points.drain(..points.len().saturating_sub(POINTS));
            let points = points.into_iter().map(|(_, point)| point).collect();
            return self.emit(Event::Points(Ok(Points { points, more })));
        };
        let known = points.iter().find(|(_, point)| point.id == wanted);
        let Some((number, _)) = known.filter(|_| newest == self.rewind.newest) else {
            let words = "The conversation went on after the list was made.";
            return self.keep(ChatError::with_detail(Reason::Refused, words));
        };
        self.rewind.follows = points.iter().any(|(earlier, _)| earlier < number);
        let asks = self.agent.rewind(&self.id, *number);
        match asks.filter(|_| self.is_free()) {
            Some((method, params)) => {
                self.ask(method, params, Ours::Rewind(*number));
            }
            None => self.keep(Reason::Refused.into()),
        }
    }

    pub(super) fn rewound(&mut self, number: u64, answer: Result<&Value, &Value>) {
        let (text, error) = match answer.map(inner) {
            Ok(answer) if answer.get("success") == Some(&Value::Bool(true)) => {
                let text = string(answer, "prompt_text").unwrap_or_default();
                (self.agent.written(text).to_owned(), None)
            }
            // Its own word for having changed nothing.
            Ok(answer) if answer.get("success") == Some(&Value::Bool(false)) => {
                let words = string(answer, "error").filter(|words| !words.is_empty());
                return self.keep(match words {
                    Some(words) => ChatError::with_detail(Reason::Refused, words),
                    None => Reason::Refused.into(),
                });
            }
            Ok(_) => (String::new(), Some(Reason::Protocol.into())),
            Err(error) => {
                let is_refused = code(error).is_some_and(|code| REFUSED.contains(&code));
                let error = ChatError::with_detail(Reason::Refused, words(error));
                if is_refused {
                    return self.keep(error);
                }
                (String::new(), Some(error))
            }
        };
        let tasks = std::mem::take(&mut self.tasks);
        self.rewind.taken = Some(Taken {
            number,
            text,
            error,
            follows: self.rewind.follows,
            tasks: tasks
                .into_iter()
                .filter(|known| known.task.state == TaskState::Running)
                .collect(),
        });
        self.read_again();
    }

    /// Reads the conversation in place of what was reported.
    fn read_again(&mut self) {
        self.calls.clear();
        self.texts.clear();
        self.messages.clear();
        self.plans.clear();
        self.end_requests(|asked| asked.task.is_none());
        self.rewind.highest = None;
        self.used = None;
        self.replay = Some(Items::default());
        let params = json!({
            "sessionId": self.id, "cwd": self.start.folder, "mcpServers": [],
        });
        self.ask("session/load", params, Ours::Read);
    }

    pub(super) fn read_done(&mut self, answer: Result<&Value, &Value>) {
        let (Some(mut replay), Some(mut taken)) = (self.replay.take(), self.rewind.taken.take())
        else {
            return;
        };
        let loaded = match answer {
            Ok(loaded) => loaded,
            Err(error) => {
                let words = words(error);
                return self.unread(taken, ChatError::with_detail(Reason::Protocol, words));
            }
        };
        let is_empty = replay
            .list(None)
            .is_none_or(|list| list.items.iter().all(|item| !is_message(&item.kind)));
        if is_empty && taken.follows {
            // The messages before it must be there.
            return self.unread(taken, Reason::Protocol.into());
        }
        let was_working = self.working;
        let options = list(loaded, "configOptions");
        if !options.is_empty() {
            self.settings.configure(&*self.agent, options);
        }
        self.mode = None;
        // What was started by a message that is gone is gone too.
        let mut running: Vec<TaskId> = Vec::new();
        for live in taken.tasks.drain(..) {
            let stored = self.tasks.iter_mut().find(|known| {
                known.task.id == live.task.id && known.task.state == TaskState::Running
            });
            if let Some(stored) = stored {
                running.push(live.task.id.clone());
                *stored = live;
            }
        }
        self.followed.retain(|task| running.contains(task));
        let is_gone = |asked: &Asked| asked.task.as_ref().is_some_and(|id| !running.contains(id));
        for (_, asked) in self.requests.iter().filter(|(_, asked)| is_gone(asked)) {
            self.process.write(&asked.cancelled());
        }
        self.end_requests(is_gone);
        self.close_replay(&mut replay, &running);
        self.tell_history(&replay, true);
        self.tell_options();
        if let Some(commands) = self.commands.take() {
            self.emit(Event::Commands(commands));
        }
        if let Some(title) = self.title.take() {
            self.emit(Event::Title(title));
        }
        self.answer_early();
        let is_there = self.rewind.highest.map(|highest| highest >= taken.number);
        self.tell_rewound(taken, is_there);
        if was_working && !self.working {
            self.emit(Event::Activity(Activity::Idle(Outcome::Completed)));
        }
    }

    /// Nobody knows what the agent has now, so nothing goes on here.
    fn unread(&mut self, taken: Taken, error: ChatError) {
        self.tell_rewound(taken, None);
        self.fail(error);
    }

    /// `is_there` says whether the conversation still has the message.
    fn tell_rewound(&mut self, taken: Taken, is_there: Option<bool>) {
        let (conversation, error) = match (taken.error, is_there) {
            (None, Some(true)) => (Part::Unknown, Some(Reason::Protocol.into())),
            (None, _) | (Some(_), Some(false)) => (Part::Changed, None),
            (error, Some(true)) => (Part::Unchanged, error),
            (error, None) => (Part::Unknown, error),
        };
        let message = UserMessage {
            text: taken.text.into(),
            ..UserMessage::default()
        };
        let is_told = conversation == Part::Changed && !message.text.is_empty();
        self.emit(Event::Rewound(Rewound {
            function: Function::TakeBack,
            conversation,
            files: Part::NotAsked,
            changed: Vec::new(),
            skipped: 0,
            message: is_told.then_some(message),
            error,
        }));
    }

    /// Nothing was taken back.
    fn keep(&mut self, error: ChatError) {
        let rewound = Rewound::refused(Function::TakeBack, Scope::Conversation, error);
        self.emit(Event::Rewound(rewound));
    }

    // Branches.

    pub(super) fn branch(&mut self) {
        if !self.is_free() {
            return self.emit(Event::Branched(Err(Reason::Refused.into())));
        }
        let (method, params) = self.agent.fork(&self.id, &self.start.folder);
        self.ask(method, params, Ours::Fork);
    }

    pub(super) fn forked(&mut self, answer: Result<&Value, &Value>) {
        let branch = match answer {
            Ok(answer) => self
                .agent
                .forked(inner(answer))
                .filter(|id| !id.is_empty() && *id != self.id)
                .map(str::to_owned)
                .ok_or_else(|| ChatError::from(Reason::Protocol)),
            Err(error) => Err(ChatError::with_detail(Reason::Refused, words(error))),
        };
        match branch {
            Ok(id) if self.closes_branch => {
                // The tab that will show it has a process of its own.
                let params = json!({ "sessionId": id });
                self.ask("session/close", params, Ours::Closed(id));
            }
            Ok(id) => self.branched(&id),
            Err(error) => self.emit(Event::Branched(Err(error))),
        }
    }

    pub(super) fn branched(&mut self, id: &str) {
        self.emit(Event::Branched(Ok(Branch {
            conversation: id.into(),
            of: None,
            message: None,
        })));
    }

    // How much context is in use.

    /// Takes over the counts that come with an update of the main session.
    pub(super) fn count(&mut self, params: &Value) {
        let update = params.get("update").unwrap_or(&Value::Null);
        let told = if string(update, "sessionUpdate") == Some("usage_update") {
            self.size = update["size"].as_u64().or(self.size);
            let cost = &update["cost"];
            let dollars = cost["amount"].as_f64();
            let dollars = dollars.filter(|_| string(cost, "currency") == Some("USD"));
            if let Some(cost) = dollars.and_then(|dollars| Cost::of(dollars, false)) {
                self.emit(Event::Cost(cost));
            }
            update["used"].as_u64()
        } else {
            self.agent.used(params)
        };
        // Before the first answer it says none, also for a stored one.
        if let Some(used) = told.filter(|used| *used > 0) {
            self.used = Some(used);
            self.tell_context();
        }
    }

    pub(super) fn tell_context(&mut self) {
        if self.replay.is_some() {
            return;
        }
        let model = self.settings.current(OptionKind::Model);
        let total = self.size.or_else(|| {
            let (_, size) = self
                .sizes
                .iter()
                .find(|(id, _)| Some(id.as_str()) == model)?;
            Some(*size)
        });
        let context = self
            .used
            .zip(total.filter(|total| *total > 0))
            .map(|(used, total)| ContextUse {
                used,
                total,
                parts: Vec::new(),
                cache: None,
            });
        if self.context != context {
            self.context.clone_from(&context);
            self.emit(Event::Context(context));
        }
    }
}

/// Some versions put an answer beyond the protocol into another.
fn inner(answer: &Value) -> &Value {
    answer
        .get("result")
        .filter(|inner| inner.is_object())
        .unwrap_or(answer)
}

fn point(stored: &Value) -> Option<(u64, Point)> {
    let number = stored.get("prompt_index")?.as_u64()?;
    let created = string(stored, "created_at").unwrap_or_default();
    let point = Point {
        id: format!("{number}@{created}").into(),
        item: None,
        text: string(stored, "prompt_preview").unwrap_or_default().into(),
        sent: moment(created),
        scopes: vec![Scope::Conversation],
        can_branch: false,
    };
    Some((number, point))
}

fn is_message(kind: &ItemKind) -> bool {
    matches!(kind, ItemKind::User(_))
}
