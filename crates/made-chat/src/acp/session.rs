//! The engine of one conversation: what the agent says becomes events, what
//! the user does becomes messages to it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use super::Query;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde_json::{json, Value};

use super::beside::Beside;
use super::calls::{self, Call};
use super::options::{self, Settings};
use super::requests::{self, Asked, Form};
use super::{is_supported, list, string, text_block, Agent, Change, Extra, Role, Started};
use crate::items::Items;
use crate::look::Finds;
use crate::process::{Input, Process};
use crate::watch::{refused, Watch};
use crate::wire::Message;
use crate::{
    Action, Activity, Answer, AnswerText, Capabilities, ChatError, Command, ContextUse, Effect,
    Event, FilePath, Function, ImageLimits, ImageSource, Item, ItemId, ItemKind, ItemState, Made,
    Mention, Notice, NoticeKind, Opened, OptionKind, Outcome, Outlet, Output, OwnFunctions, Plan,
    PlanStep, PointId, Prompt, PromptId, QuestionRecord, Reason, Request, RequestId, RequestKind,
    Rewound, Scope, ServerId, StepState, Task, TaskId, TaskKind, TaskState, Text, Thinking,
    ToolUse, Unknown, UserMessage, ValueId,
};

/// How often the output of a background command is read while it is open.
const OUTPUT_EVERY: Duration = Duration::from_secs(1);

/// The most of it that is read at once.
const OUTPUT_PIECE: u64 = 256 * 1024;

/// The protocol's error for an agent without a sign-in.
const SIGNED_OUT: i64 = -32000;

const TOO_LARGE: &str = "The result is too large to show.";

mod rewind;
mod servers;
mod usage;

/// What a session begins with.
pub(super) struct Start {
    pub folder: PathBuf,
    pub conversation: Option<String>,
    pub options: Vec<(OptionKind, ValueId)>,
    pub usage_enabled: bool,
}

/// Runs until the agent ends or the connection is closed.
pub(super) fn run(
    agent: Box<dyn Agent>,
    start: Start,
    outlet: Outlet,
    process: Process,
    beside: Beside,
    inbox: Receiver<Input>,
) {
    let mut session = Session {
        usage: usage::Usage::default(),
        agent,
        id: start.conversation.clone().unwrap_or_default(),
        start,
        outlet,
        process,
        beside,
        phase: Phase::Opening,
        version: String::new(),
        replay: Some(Items::default()),
        early: Vec::new(),
        early_too_long: Vec::new(),
        title: None,
        mode: None,
        settings: Settings::default(),
        commands: None,
        reported_commands: Vec::new(),
        sent: 0,
        named: 0,
        answer: None,
        ours: HashMap::new(),
        requests: Vec::new(),
        calls: HashMap::new(),
        texts: HashMap::new(),
        messages: HashMap::new(),
        plans: HashMap::new(),
        tasks: Vec::new(),
        followed: HashSet::new(),
        own: None,
        working: false,
        finished: HashSet::new(),
        offers: OwnFunctions::default(),
        closes_branch: false,
        rewind: rewind::Rewind::default(),
        used: None,
        size: None,
        sizes: Vec::new(),
        context: None,
        servers: Watch::default(),
        switched: HashMap::new(),
        switches: VecDeque::new(),
        moment: None,
    };
    let hello = json!({
        "protocolVersion": 1,
        "clientCapabilities": { "elicitation": { "form": {} } },
        "clientInfo": { "name": "made", "version": env!("CARGO_PKG_VERSION") },
    });
    session.ask("initialize", hello, Ours::Hello);
    let mut reads = true;
    while !matches!(session.phase, Phase::Over) {
        session.look_at_servers();
        session.look_at_usage();
        let look = session
            .servers
            .wait()
            .into_iter()
            .chain(session.usage.wait())
            .min();
        let look = look.map(|at| at.saturating_duration_since(Instant::now()));
        let poll = (!session.followed.is_empty()).then_some(OUTPUT_EVERY);
        let input = match look.into_iter().chain(poll).min() {
            Some(pause) => match inbox.recv_timeout(pause) {
                Err(RecvTimeoutError::Timeout) => {
                    session.poll();
                    continue;
                }
                input => input.ok(),
            },
            None => inbox.recv().ok(),
        };
        match input {
            Some(Input::Message(message)) => session.message(message),
            Some(Input::Action(action)) => session.action(action),
            Some(Input::Ended) => {
                reads = false;
                session.ended();
            }
            Some(Input::Close) | None => session.close(),
        }
    }
    drop(session);
    // The agent may still write while it ends, and a pipe that nobody reads
    // would disturb it.
    while reads {
        reads = !matches!(inbox.recv(), Ok(Input::Ended) | Err(_));
    }
}

enum Phase {
    Opening,
    Open,
    /// `Ended` was reported, or nobody listens any more.
    Over,
}

/// What Made asked the agent.
enum Ours {
    Hello,
    Open,
    Prompt,
    Set {
        option: OptionKind,
        value: String,
    },
    /// The messages that can be taken back; the one to take back, if any.
    Points(Option<PointId>),
    /// Taking back the message with this number.
    Rewind(u64),
    /// The conversation once more, after messages were taken back.
    Read,
    Fork,
    /// Letting go of the branch, which the agent opened too.
    Closed(String),
    /// Which model scope the usage response belongs to.
    Usage(u64),
    UsageScope(u64),
    UsageBilling(u64),
    /// The MCP servers.
    Servers,
    /// Turning one on or off.
    Server(ServerId, bool),
    /// The effect shows elsewhere.
    Other,
}

/// A text of the agent that is still arriving.
struct Live {
    id: ItemId,
    thinking: bool,
    /// The agent's identifier of the message.
    message: Option<String>,
    /// When its last piece was written, in the history.
    at: Option<SystemTime>,
}

/// A message of the user that arrives in parts, from the history.
struct Written {
    id: ItemId,
    number: Option<u64>,
    /// As the agent has it.
    text: String,
    message: UserMessage,
}

struct Known {
    task: Task,
    /// The session of a subagent.
    session: Option<String>,
    /// Where the output of a command goes, and how much of it was read.
    file: Option<PathBuf>,
    read: u64,
}

/// The list of a subagent, or the main one.
type Parent = Option<TaskId>;

struct Session {
    agent: Box<dyn Agent>,
    start: Start,
    outlet: Outlet,
    process: Process,
    beside: Beside,
    phase: Phase,
    /// The agent's identifier of the conversation; empty until it named one.
    id: String,
    version: String,

    /// The history while it is collected, before the conversation is open or
    /// after messages were taken back.
    replay: Option<Items>,
    /// Requests that came before the conversation was open.
    early: Vec<Value>,
    /// Those over the limit, as their ends.
    early_too_long: Vec<(Vec<u8>, Vec<u8>)>,
    title: Option<Text>,
    /// The last mode that the history changed to.
    mode: Option<String>,
    settings: Settings,
    commands: Option<Vec<Command>>,
    reported_commands: Vec<Command>,

    sent: u64,
    /// The last text of this answer.
    answer: Option<ItemId>,
    /// Counts the identifiers of items without one of the agent.
    named: u64,
    ours: HashMap<u64, Ours>,
    requests: Vec<(RequestId, Asked)>,

    /// `None` for a call that has ended.
    calls: HashMap<String, Option<Call>>,
    texts: HashMap<Parent, Live>,
    messages: HashMap<Parent, Written>,
    /// The plan of the current answer.
    plans: HashMap<Parent, ItemId>,
    tasks: Vec<Known>,
    followed: HashSet<TaskId>,

    /// The message of the user whose answer has not ended.
    own: Option<u64>,
    working: bool,
    /// Answers that have ended, by the agent's identifiers.
    finished: HashSet<String>,

    /// What the agent offers beside the conversation.
    offers: OwnFunctions,
    /// A branch is open in this process too, until it is closed.
    closes_branch: bool,
    rewind: rewind::Rewind,
    /// Tokens in the context, and how many it takes: as told with them, or
    /// per model.
    used: Option<u64>,
    size: Option<u64>,
    sizes: Vec<(String, u64)>,
    /// As last reported.
    context: Option<ContextUse>,

    usage: usage::Usage,
    servers: Watch,
    /// Servers that were turned on or off here, until the agent shows it.
    switched: HashMap<ServerId, bool>,
    /// What the agent was asked to turn on or off, and what waits for that.
    switches: VecDeque<(Query, ServerId, bool)>,
    /// When what the history is telling was, where the agent says so.
    moment: Option<SystemTime>,
}

impl Session {
    /// Reports an event, or adds it to the history that is being collected.
    fn emit(&mut self, event: Event) {
        // The servers are no part of the history.
        let is_apart = matches!(event, Event::Servers(_) | Event::ServerRefused { .. });
        if let Some(replay) = self.replay.as_mut().filter(|_| !is_apart) {
            match event {
                Event::Item(item) => {
                    let id = item.id.clone();
                    replay.put(item);
                    replay.date(&id, self.moment);
                }
                Event::Append { id, text } => drop(replay.append(&id, &text)),
                Event::ItemState { id, state } => {
                    replay.set_state(&id, state);
                    replay.date(&id, self.moment);
                }
                // The rest is reported from its own field when it is open.
                _ => {}
            }
        } else if !matches!(self.phase, Phase::Over) && !self.outlet.send(event) {
            self.close();
        }
    }

    fn put(&mut self, id: impl Into<ItemId>, parent: &Parent, kind: ItemKind, state: ItemState) {
        let mut item = Item::new(id, kind, state);
        item.parent = parent.clone();
        if parent.is_none() && self.replay.is_none() && matches!(item.kind, ItemKind::Answer(_)) {
            self.answer = Some(item.id.clone());
        }
        self.emit(Event::Item(item));
    }

    fn name(&mut self, kind: &str) -> String {
        self.named += 1;
        format!("{kind}-{}", self.named)
    }

    fn notice(&mut self, kind: NoticeKind, text: impl Into<Text>) {
        let text = text.into();
        let id = self.name("notice");
        let notice = ItemKind::Notice(Notice { kind, text });
        self.put(id, &None, notice, ItemState::Done);
    }

    fn unknown(&mut self, parent: &Parent, name: &str) {
        let id = self.name("unknown");
        let unknown = ItemKind::Unknown(Unknown { name: name.into() });
        self.put(id, parent, unknown, ItemState::Done);
    }

    /// Asks the agent for something; its answer comes with the number.
    fn ask(&mut self, method: &str, params: Value, what: Ours) -> Option<u64> {
        self.sent += 1;
        let id = self.sent;
        let sent = self.process.write(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        }));
        self.ours.insert(id, what);
        sent.then_some(id)
    }

    fn tell(&self, method: &str, params: Value) {
        self.process
            .write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Lets the agent end by itself. An answer in progress would go on after
    /// its input ended, so it is stopped.
    fn close(&mut self) {
        if matches!(self.phase, Phase::Over) {
            return;
        }
        self.phase = Phase::Over;
        if self.working {
            self.tell("session/cancel", json!({ "sessionId": self.id }));
        }
        self.process.close_input();
    }

    fn fail(&mut self, error: ChatError) {
        self.replay = None;
        self.emit(Event::Activity(Activity::Ended(error)));
        self.phase = Phase::Over;
        self.process.close_input();
        self.process.end();
    }

    /// The agent closed its output.
    fn ended(&mut self) {
        let status = self.process.exit(Duration::from_secs(2));
        let mut errors = self.process.errors();
        if errors.is_empty() {
            // It is read beside the messages and may be a little behind.
            std::thread::sleep(Duration::from_millis(50));
            errors = self.process.errors();
        }
        let errors = errors.trim();
        // What a program says that does not know the arguments yet.
        let is_old = ["unexpected argument", "unrecognized", "unknown command"]
            .iter()
            .any(|words| errors.contains(words));
        let reason = match self.phase {
            Phase::Opening if is_old => self.too_old(""),
            Phase::Opening => Reason::NotStarted,
            _ => Reason::Ended,
        };
        let well = status.is_some_and(|status| status.success());
        self.fail(if errors.is_empty() || well {
            reason.into()
        } else {
            ChatError::with_detail(reason, errors)
        });
    }

    fn too_old(&self, installed: &str) -> Reason {
        Reason::TooOld {
            needed: self.agent.needed(),
            installed: installed.into(),
        }
    }
}

/// What the agent says.
impl Session {
    fn message(&mut self, message: Message) {
        let message = match message {
            Message::Whole(text) => match serde_json::from_slice::<Value>(&text) {
                Ok(message) => message,
                // Something a hook or a library printed.
                Err(_) => return,
            },
            Message::TooLong { start, end } => return self.too_long(&start, &end),
        };
        let params = message.get("params").unwrap_or(&Value::Null);
        self.moment = self.agent.moment(params);
        match (string(&message, "method"), message.get("id")) {
            (Some(method), Some(id)) => self.request(id, method, params, &message),
            (Some("session/update"), None) => self.update(params),
            (Some(method), None) => {
                let extra = self.agent.extra(method, params);
                self.extra(params, extra);
            }
            (None, Some(id)) => {
                if let Some(what) = id.as_u64().and_then(|id| self.ours.remove(&id)) {
                    let error = message.get("error").filter(|error| !error.is_null());
                    let result = message.get("result").unwrap_or(&Value::Null);
                    self.response(what, error.map_or(Ok(result), Err));
                }
            }
            (None, None) => {}
        }
    }

    /// Of a message over the limit only the ends are known.
    fn too_long(&mut self, start: &[u8], end: &[u8]) {
        let first = |name: &str| {
            let name = format!("\"{name}\":");
            let at = find(start, name.as_bytes()).next()?;
            read(&start[at..])
        };
        let last = |name: &str| {
            let name = format!("\"{name}\":");
            let at = find(end, name.as_bytes()).last()?;
            read(&end[at..])
        };
        let text = |name: &str| first(name)?.as_str().map(str::to_owned);
        let method = text("method");
        self.moment = None;
        let ends = [first("id"), last("id")];
        if method.is_none() && ends.iter().any(|id| self.servers_too_long(id.as_ref())) {
            return;
        }
        if method.is_none() && ends.iter().any(|id| self.usage_too_long(id.as_ref())) {
            return;
        }
        let session = text("sessionId");
        let Some(parent) = self.parent(session.as_deref()) else {
            return;
        };
        let id = first("id").or_else(|| last("id"));
        match (method.as_deref(), id) {
            (Some(method), Some(id)) if self.replay.is_some() => {
                // Of one of the agent's own the content is missing that says
                // whether it is known.
                if method.starts_with('_') || self.is_known(method, &Value::Null) {
                    self.early_too_long.push((start.to_vec(), end.to_vec()));
                } else {
                    // See `request`.
                    self.process.write(&requests::message(&id, None));
                }
            }
            (Some("session/request_permission"), Some(id)) => {
                let options = last("options").unwrap_or_default();
                let name = text("title");
                let (form, kind) = requests::too_large(&*self.agent, name.as_deref(), &options);
                self.wait(id, parent, text("toolCallId"), form, kind);
            }
            (Some(_), Some(id)) => {
                let (form, kind) = requests::unknown("Request over 8 MB");
                self.wait(id, parent, None, form, kind);
            }
            (Some(_), None) => match text("toolCallId") {
                Some(call) => {
                    let status = text("status").unwrap_or_else(|| "completed".to_owned());
                    let content = json!([{ "type": "content", "content": text_block(TOO_LARGE) }]);
                    let update = json!({
                        "toolCallId": call, "status": status, "content": content,
                        "rawOutput": { "output": TOO_LARGE },
                    });
                    self.call(&parent, &update);
                }
                None => self.unknown(&parent, "Message over 8 MB"),
            },
            // A reply for a request that already expired is ignored just like a normal-sized reply.
            (None, Some(id)) if id.as_u64().is_some_and(|id| !self.ours.contains_key(&id)) => {}
            // An answer that Made waits for.
            (None, _) => self.fail(Reason::Protocol.into()),
        }
    }

    fn response(&mut self, what: Ours, answer: Result<&Value, &Value>) {
        match (what, answer) {
            (Ours::Hello, Ok(hello)) => {
                let version = self.agent.version(hello).unwrap_or_default().to_owned();
                if !is_supported(&version, self.agent.needed()) {
                    return self.fail(self.too_old(&version).into());
                }
                self.version = version;
                self.offers = self.agent.own(hello);
                self.closes_branch = self.agent.closes_branch(hello);
                self.open_session();
            }
            (Ours::Hello, Err(error)) => {
                self.fail(ChatError::with_detail(Reason::Protocol, words(error)));
            }
            (Ours::Open, Ok(opened)) => self.opened(opened),
            (Ours::Open, Err(error)) => {
                let reason = if code(error) == Some(SIGNED_OUT) {
                    Reason::SignedOut
                } else if self.start.conversation.is_some() && self.agent.is_missing(error) {
                    Reason::NotFound
                } else {
                    Reason::NotStarted
                };
                self.fail(ChatError::with_detail(reason, words(error)));
            }
            (Ours::Prompt, answer) => self.prompt_ended(answer),
            (Ours::Set { option, value }, Ok(result)) => {
                let options = list(result, "configOptions");
                if options.is_empty() {
                    self.settings.took(option, &value);
                } else {
                    self.settings.configure(&*self.agent, options);
                }
                self.tell_options();
                if self.settings.current(option) != Some(&value) {
                    let error = Reason::Refused.into();
                    self.emit(Event::OptionRefused { option, error });
                }
            }
            (Ours::Set { option, .. }, Err(error)) => {
                let error = ChatError::with_detail(Reason::Refused, words(error));
                self.emit(Event::OptionRefused { option, error });
            }
            (Ours::Points(wanted), answer) => self.pointed(wanted, answer),
            (Ours::Rewind(number), answer) => self.rewound(number, answer),
            (Ours::Read, answer) => self.read_done(answer),
            (Ours::Fork, answer) => self.forked(answer),
            // Without it the branch is there too.
            (Ours::Closed(branch), _) => self.branched(&branch),
            (Ours::Usage(scope), answer) => self.usage_told(scope, answer),
            (Ours::UsageScope(scope), answer) => self.usage_scope_told(scope, answer),
            (Ours::UsageBilling(scope), answer) => self.billing_told(scope, answer),
            (Ours::Servers, answer) => self.servers_told(answer),
            (Ours::Server(server, on), answer) => self.server_switched(server, on, answer),
            (Ours::Other, _) => {}
        }
    }

    fn open_session(&mut self) {
        let mut params = json!({ "cwd": self.start.folder, "mcpServers": [] });
        let method = match &self.start.conversation {
            Some(id) => {
                params["sessionId"] = id.as_str().into();
                "session/load"
            }
            None => "session/new",
        };
        self.ask(method, params, Ours::Open);
    }

    /// The conversation is there, and so is its history.
    fn opened(&mut self, opened: &Value) {
        if let Some(id) = string(opened, "sessionId") {
            self.id = id.to_owned();
        }
        if self.id.is_empty() {
            return self.fail(Reason::Protocol.into());
        }
        let Some(mut replay) = self.replay.take() else {
            return;
        };
        self.phase = Phase::Open;
        self.sizes = self.agent.sizes(opened);
        let mode = self.mode.take();
        self.settings.begin(&*self.agent, opened, mode.as_deref());
        self.emit(Event::Opened(Opened {
            conversation: Some(self.id.as_str().into()),
            version: Some(self.version.as_str().into()),
            capabilities: Capabilities {
                images: Some(self.agent.images()),
                prompt_during_answer: false,
                own: self.offers.clone(),
            },
        }));
        let is_stored = self.start.conversation.is_some();
        if is_stored {
            self.emit(Event::Activity(Activity::Loading));
        }
        self.close_replay(&mut replay, &[]);
        self.tell_history(&replay, is_stored);
        self.emit(Event::Directory(self.start.folder.clone().into()));
        let title = self.agent.title(opened).map(Text::from);
        if let Some(title) = title.or(self.title.take()) {
            self.emit(Event::Title(title));
        }
        self.tell_options();
        self.tell_commands();
        for (option, value) in std::mem::take(&mut self.start.options) {
            if self.settings.current(option) != Some(value.as_str()) {
                self.set_option(option, &value);
            }
        }
        self.answer_early();
        self.emit(Event::Activity(Activity::Idle(Outcome::None)));
        self.servers.ask();
    }

    /// Turns to the requests that came while the history was collected.
    fn answer_early(&mut self) {
        for message in std::mem::take(&mut self.early) {
            let params = message.get("params").unwrap_or(&Value::Null);
            if let (Some(id), Some(method)) = (message.get("id"), string(&message, "method")) {
                self.request(id, method, params, &message);
            }
        }
        for (start, end) in std::mem::take(&mut self.early_too_long) {
            self.too_long(&start, &end);
        }
    }

    /// Ends what was collected, except for the tasks that are `running`.
    /// Nothing else of what is stored goes on.
    fn close_replay(&mut self, replay: &mut Items, running: &[TaskId]) {
        let runs = |task: &TaskId| running.contains(task);
        let ends = |parent: &Parent| !parent.as_ref().is_some_and(runs);
        let texts = std::mem::take(&mut self.texts).into_iter();
        let (ended, open): (HashMap<_, _>, _) = texts.partition(|(parent, _)| ends(parent));
        self.texts = open;
        self.messages.clear();
        self.plans.clear();
        for call in self.calls.values_mut() {
            call.take_if(|call| !call.parent.as_ref().is_some_and(runs));
        }
        replay.close(None, true, runs);
        replay.close(None, false, runs);
        for known in &mut self.tasks {
            if runs(&known.task.id) {
                continue;
            }
            replay.close(Some(&known.task.id), true, runs);
            replay.close(Some(&known.task.id), false, runs);
            // The list of models came after the history.
            let model = known.task.model.take();
            known.task.model = model.map(|model| self.settings.model_name(model.as_str()));
            if known.task.state == TaskState::Running {
                known.task.state = TaskState::Lost;
                known.task.can_stop = false;
            }
        }
        for text in ended.values() {
            replay.date(&text.id, text.at);
        }
    }

    /// Reports what was collected.
    fn tell_history(&mut self, replay: &Items, is_stored: bool) {
        let tasks: Vec<_> = self.tasks.iter().map(|known| known.task.clone()).collect();
        let items = |parent: Option<&TaskId>| -> Vec<Item> {
            let list = replay.list(parent);
            list.map_or_else(Vec::new, |list| list.items.iter().cloned().collect())
        };
        if is_stored {
            self.emit(Event::History {
                parent: None,
                items: items(None),
                more: false,
            });
        } else {
            for item in items(None) {
                self.emit(Event::Item(item));
            }
        }
        for task in tasks {
            let id = task.id.clone();
            self.emit(Event::Task(task));
            let items = items(Some(&id));
            if !items.is_empty() {
                self.emit(Event::History {
                    parent: Some(id),
                    items,
                    more: false,
                });
            }
        }
    }

    /// The list for a session. `None` for a session that is not known.
    fn parent(&self, session: Option<&str>) -> Option<Parent> {
        match session {
            Some(session) if session != self.id && !self.id.is_empty() => self
                .tasks
                .iter()
                .find(|known| known.session.as_deref() == Some(session))
                .map(|known| Some(known.task.id.clone())),
            _ => Some(None),
        }
    }

    fn update(&mut self, params: &Value) {
        let update = params.get("update").unwrap_or(&Value::Null);
        let Some(parent) = self.parent(string(params, "sessionId")) else {
            return;
        };
        let is_live = self.replay.is_none();
        if parent.is_none() {
            self.count(params);
        }
        let kind = string(update, "sessionUpdate").unwrap_or_default();
        if parent.is_none() && is_live && !self.working {
            // The agent went on by itself, for example after a background
            // command ended.
            let begins = matches!(
                kind,
                "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "plan"
            );
            let turn = self.agent.turn(params).filter(|_| begins);
            if turn.is_some_and(|turn| !self.finished.contains(turn)) {
                self.working = true;
                self.emit(Event::Activity(Activity::Working));
            }
        }
        match kind {
            "user_message_chunk" => self.written(&parent, update),
            "agent_message_chunk" => self.piece(&parent, false, update),
            "agent_thought_chunk" => self.piece(&parent, true, update),
            "tool_call" | "tool_call_update" => self.call(&parent, update),
            "plan" => self.plan(&parent, list(update, "entries")),
            // Settings of a subagent are its own.
            _ if parent.is_some() => {}
            "available_commands_update" => {
                let commands = list(update, "availableCommands");
                let commands = options::commands(&*self.agent, commands);
                if is_live {
                    if commands != self.reported_commands {
                        self.reported_commands = commands.clone();
                        self.emit(Event::Commands(commands));
                    }
                } else {
                    self.commands = Some(commands);
                }
            }
            "current_mode_update" if !is_live => {
                self.mode = string(update, "currentModeId").map(str::to_owned);
            }
            "current_mode_update" => {
                if let Some(mode) = string(update, "currentModeId") {
                    self.settings.mode_is(mode);
                    self.tell_options();
                }
            }
            // The answer that opens the conversation has them too.
            "config_option_update" if is_live => {
                let options = list(update, "configOptions");
                self.settings.configure(&*self.agent, options);
                self.tell_options();
            }
            "session_info_update" => {
                if let Some(title) = string(update, "title") {
                    if is_live {
                        self.emit(Event::Title(title.into()));
                    } else {
                        self.title = Some(title.into());
                    }
                }
            }
            // Counts. After work that no message of the user began they are
            // the only sign of its end.
            "usage_update" => {
                if !self.working {
                    self.finish_text(&parent);
                }
            }
            kind => {
                let says = |key| update.get(key).is_some_and(|said| !said.is_null());
                if says("content") || says("text") || says("message") {
                    self.unknown(&parent, kind);
                }
            }
        }
    }

    fn finish_text(&mut self, parent: &Parent) {
        if let Some(live) = self.texts.remove(parent) {
            let (id, state) = (live.id, ItemState::Done);
            let now = std::mem::replace(&mut self.moment, live.at);
            self.emit(Event::ItemState { id, state });
            self.moment = now;
        }
    }

    /// A piece of an answer or of thinking.
    fn piece(&mut self, parent: &Parent, thinking: bool, update: &Value) {
        self.messages.remove(parent);
        let content = update.get("content").unwrap_or(&Value::Null);
        let Some(text) = string(content, "text") else {
            self.finish_text(parent);
            match calls::image(content) {
                Some(image) => {
                    let id = self.name("image");
                    let answer = ItemKind::Answer(AnswerText {
                        text: Text::default(),
                        images: vec![image],
                    });
                    self.put(id, parent, answer, ItemState::Done);
                }
                None => self.unknown(parent, string(content, "type").unwrap_or("content")),
            }
            return;
        };
        if text.is_empty() {
            return;
        }
        let message = string(update, "messageId");
        if let Some(live) = self.texts.get_mut(parent) {
            if live.thinking == thinking && live.message.as_deref() == message {
                live.at = self.moment;
                let (id, text) = (live.id.clone(), text.into());
                return self.emit(Event::Append { id, text });
            }
        }
        self.finish_text(parent);
        let id = ItemId::from(self.name("text"));
        let live = Live {
            id: id.clone(),
            thinking,
            message: message.map(str::to_owned),
            at: self.moment,
        };
        self.texts.insert(parent.clone(), live);
        let text = text.into();
        let kind = if thinking {
            ItemKind::Thinking(Thinking { text })
        } else {
            let images = Vec::new();
            ItemKind::Answer(AnswerText { text, images })
        };
        self.put(id, parent, kind, ItemState::Running);
    }

    /// A message of the user. In the main list only the history has one that
    /// is new: the others come from here.
    fn written(&mut self, parent: &Parent, update: &Value) {
        if parent.is_none() && self.replay.is_none() {
            return;
        }
        self.finish_text(parent);
        if self.agent.is_synthetic(update) {
            self.messages.remove(parent);
            return;
        }
        let content = update.get("content").unwrap_or(&Value::Null);
        if let Some(task) = parent {
            // The first one is what the subagent was told to do.
            let known = self.tasks.iter_mut().find(|known| known.task.id == *task);
            if let Some(known) = known.filter(|known| known.task.prompt.is_none()) {
                known.task.prompt = string(content, "text").map(Text::from);
                let task = known.task.clone();
                return self.emit(Event::Task(task));
            }
        }
        let number = self.agent.message_number(update);
        if parent.is_none() {
            self.rewind.saw(number);
        }
        let is_same = self
            .messages
            .get(parent)
            .is_some_and(|written| written.number == number);
        if !is_same {
            self.plans.remove(parent);
            let written = Written {
                id: self.name("user").into(),
                number,
                text: String::new(),
                message: UserMessage::default(),
            };
            self.messages.insert(parent.clone(), written);
        }
        let Some(written) = self.messages.get_mut(parent) else {
            return;
        };
        if let Some(text) = string(content, "text") {
            written.text.push_str(text);
            written.message.text = self.agent.written(&written.text).into();
        } else if let Some(image) = calls::image(content) {
            written.message.images.push(image);
        } else if let Some(mention) = mention(content, &written.message.text) {
            written.message.mentions.push(mention);
        }
        if written.message != UserMessage::default() {
            let (id, message) = (written.id.clone(), written.message.clone());
            self.put(id, parent, ItemKind::User(message), ItemState::Done);
        }
    }

    fn plan(&mut self, parent: &Parent, entries: &[Value]) {
        let step = |entry: &Value| PlanStep {
            text: string(entry, "content").unwrap_or_default().into(),
            state: match string(entry, "status") {
                Some("in_progress") => StepState::Running,
                Some("completed") => StepState::Done,
                Some("cancelled") => StepState::Dropped,
                _ => StepState::Open,
            },
        };
        let plan = Plan {
            text: Text::default(),
            steps: entries.iter().map(step).collect(),
        };
        let id = match self.plans.get(parent) {
            Some(id) => id.clone(),
            None if plan.steps.is_empty() => return,
            None => {
                self.finish_text(parent);
                let id = ItemId::from(self.name("plan"));
                self.plans.insert(parent.clone(), id.clone());
                id
            }
        };
        self.put(id, parent, ItemKind::Plan(plan), ItemState::Done);
    }

    /// Something about a tool call.
    fn call(&mut self, parent: &Parent, update: &Value) {
        let Some(id) = string(update, "toolCallId") else {
            return;
        };
        self.messages.remove(parent);
        match self.calls.get_mut(id) {
            // What comes after its end adds nothing.
            Some(None) => return,
            Some(Some(call)) => call.learn(update),
            None => {
                self.finish_text(parent);
                let mut call = Call::new(parent.clone());
                call.learn(update);
                self.calls.insert(id.to_owned(), Some(call));
            }
        }
        self.show(id);
    }

    /// Reports what is new about a call.
    fn show(&mut self, id: &str) {
        let Some(mut call) = self.calls.get_mut(id).and_then(Option::take) else {
            return;
        };
        let is_settled = call.is_settled();
        if let Some((mut kind, mut state, output)) = call.read(&*self.agent) {
            if let Some(raw) = &output.task {
                call.task = Some(raw.as_str().into());
            }
            let task = call.task.as_ref();
            let task = task.and_then(|id| self.tasks.iter().find(|known| known.task.id == *id));
            if let (ItemKind::Tool(tool), Some(known)) = (&mut kind, task) {
                tool.task = Some(known.task.id.clone());
                // It ends when what it started ends.
                if state == ItemState::Done && known.task.state == TaskState::Running {
                    state = ItemState::Running;
                }
            }
            let text = output.text.unwrap_or_default();
            let more = text.strip_prefix(call.output.as_str());
            let now = (kind, state);
            match more {
                Some(more) if call.shown.as_ref() == Some(&now) => {
                    if !more.is_empty() {
                        let (id, text) = (id.into(), more.into());
                        self.emit(Event::Append { id, text });
                    }
                }
                _ => {
                    let mut kind = now.0.clone();
                    if let ItemKind::Tool(tool) = &mut kind {
                        // An empty one leaves what was reported.
                        if text != call.output {
                            tool.output = Output::from(text.as_str());
                        }
                    }
                    self.put(id, &call.parent, kind, now.1);
                }
            }
            if !text.is_empty() {
                call.output = text;
            }
            call.shown = Some(now);
        }
        if is_settled {
            self.process.remember();
            self.end_requests(|asked| asked.call.as_deref() == Some(id));
        } else if let Some(place) = self.calls.get_mut(id) {
            *place = Some(call);
        }
    }

    /// Something beyond the protocol.
    fn extra(&mut self, params: &Value, extra: Extra) {
        let Some(parent) = self.parent(string(params, "sessionId")) else {
            return;
        };
        match extra {
            Extra::Unknown(name) => self.unknown(&parent, &name),
            Extra::Started(started) => self.task_started(parent, started),
            Extra::Ended {
                task,
                state,
                output,
                result,
            } => self.task_ended(&task.into(), state, output, result),
            Extra::Resolved(call) => {
                self.end_requests(|asked| asked.call.as_deref() == Some(&call));
            }
            Extra::Servers(about) if parent.is_none() => self.server_changed(about),
            Extra::Notice(kind, text) if parent.is_none() => self.notice(kind, text),
            Extra::TurnEnded {
                turn,
                stopped,
                error,
            } if parent.is_none() => self.turn_ended(turn, stopped, error),
            _ => {}
        }
    }

    /// An answer ended. The one to a message of the user ends with the
    /// response to it instead.
    fn turn_ended(&mut self, turn: String, stopped: bool, error: Option<Text>) {
        let is_new = self.finished.insert(turn);
        let is_live = self.replay.is_none();
        if is_live && (self.own.is_some() || !self.working) {
            return;
        }
        let outcome = match &error {
            Some(_) => Outcome::Failed,
            None if stopped => Outcome::Stopped,
            None => Outcome::Completed,
        };
        if let Some(error) = error {
            self.notice(error_kind(&error), error);
        }
        if is_live {
            self.idle(outcome);
        } else {
            self.finish_text(&None);
            // One that began before the conversation was read again.
            self.working &= !is_new;
        }
    }

    /// The answer to the message of the user ended.
    fn prompt_ended(&mut self, answer: Result<&Value, &Value>) {
        self.own = None;
        let told = match answer {
            Ok(result) => {
                if let Some(turn) = self.agent.turn(result) {
                    self.finished.insert(turn.to_owned());
                }
                match string(result, "stopReason").unwrap_or_default() {
                    "cancelled" => return self.idle(Outcome::Stopped),
                    "refusal" => (NoticeKind::Error, "The model refused to answer.".into()),
                    "max_tokens" => (
                        NoticeKind::Limit,
                        "The answer reached the most tokens that the model writes.".into(),
                    ),
                    "max_turn_requests" => (
                        NoticeKind::Limit,
                        "The answer reached the most requests that the agent makes.".into(),
                    ),
                    _ => return self.idle(Outcome::Completed),
                }
            }
            Err(error) => {
                let text = words(error);
                (error_kind(&text), text)
            }
        };
        let (kind, text) = told;
        self.notice(kind, text.as_str());
        self.idle(Outcome::Failed);
        if answer.is_err_and(|error| code(error) == Some(SIGNED_OUT)) {
            self.fail(ChatError::with_detail(Reason::SignedOut, text));
        }
    }

    fn idle(&mut self, outcome: Outcome) {
        if outcome == Outcome::Completed {
            self.finish_text(&None);
        }
        self.texts.remove(&None);
        self.plans.remove(&None);
        self.end_requests(|asked| asked.task.is_none());
        let mut open: Vec<ItemId> = Vec::new();
        for (id, place) in &mut self.calls {
            if let Some(call) = place.take_if(|call| call.parent.is_none()) {
                let is_question = matches!(call.shown, Some((ItemKind::Question(_), _)));
                open.extend(is_question.then(|| id.as_str().into()));
            }
        }
        for id in open {
            // The user can reply to it no more.
            let state = ItemState::Interrupted;
            self.emit(Event::ItemState { id, state });
        }
        if let Some(id) = self.answer.take() {
            let model = self.settings.current(OptionKind::Model);
            let made = Made {
                model: model.map(|model| self.settings.model_name(model)),
                ..Made::default()
            };
            self.emit(Event::Made { id, made });
        }
        self.working = false;
        self.emit(Event::Activity(Activity::Idle(outcome)));
        self.ask_usage();
    }

    fn tell_options(&mut self) {
        let options = self.settings.list();
        self.emit(Event::Options(options));
        // Each model has its own size.
        self.tell_context();
        self.usage_model_changed();
    }

    fn tell_commands(&mut self) {
        if let Some(commands) = self.commands.take() {
            self.reported_commands = commands.clone();
            self.emit(Event::Commands(commands));
        }
    }
}

/// Subagents and background commands.
impl Session {
    fn task_started(&mut self, parent: Parent, started: Started) {
        let id = TaskId::from(started.id.as_str());
        if self.tasks.iter().any(|known| known.task.id == id) {
            return;
        }
        let call = started
            .call
            .or_else(|| self.delegating(&parent, &started.description));
        let mut task = Task::new(id.clone(), started.kind, started.description);
        task.parent = parent;
        task.name = started.name;
        task.model = started
            .model
            .map(|model| self.settings.model_name(model.as_str()));
        let said = call
            .as_ref()
            .and_then(|call| self.calls.get(call)?.as_ref());
        task.background = task.kind != TaskKind::Subagent
            || said.is_some_and(|call| self.agent.is_background(&call.said));
        task.can_stop = self
            .agent
            .stop_task(&self.id, &task.kind, &started.id)
            .is_some();
        if self.replay.is_none() {
            task.started = Some(SystemTime::now());
        }
        self.tasks.push(Known {
            task: task.clone(),
            session: started.session,
            file: started.file,
            read: 0,
        });
        self.process.remember();
        self.emit(Event::Task(task));
        if let Some(call) = call {
            if let Some(Some(known)) = self.calls.get_mut(&call) {
                known.task = Some(id);
            }
            self.show(&call);
        }
    }

    /// The call that started a subagent, where the agent does not say so.
    fn delegating(&self, parent: &Parent, description: &str) -> Option<String> {
        let delegates = |call: &Call| {
            call.parent == *parent
                && call.task.is_none()
                && matches!(
                    self.agent.role(&call.said),
                    Role::Tool { what: ToolUse::Delegate(what), .. } if what.as_str() == description
                )
        };
        let calls = self.calls.iter();
        calls
            .filter(|(_, call)| call.as_ref().is_some_and(delegates))
            .map(|(id, _)| id.clone())
            .min()
    }

    fn task_ended(
        &mut self,
        id: &TaskId,
        state: TaskState,
        output: Option<String>,
        result: Option<Text>,
    ) {
        let is_live = self.replay.is_none();
        let Some(known) = self.tasks.iter_mut().find(|known| known.task.id == *id) else {
            return;
        };
        known.task.state = state;
        known.task.can_stop = false;
        known.task.result = result;
        known.task.ended = is_live.then(SystemTime::now);
        if let Some(output) = output {
            known.task.output = Output::from(output.as_str());
        }
        let task = known.task.clone();
        self.followed.remove(id);
        let parent = Some(id.clone());
        self.finish_text(&parent);
        self.end_requests(|asked| asked.task == parent);
        for call in self.calls.values_mut() {
            call.take_if(|call| call.parent == parent);
        }
        if let Some(replay) = &mut self.replay {
            replay.close(Some(id), state == TaskState::Done, |_| false);
            for call in replay.finish_calls_of(id, state) {
                replay.date(&call.id, self.moment);
            }
        }
        self.emit(Event::Task(task));
    }

    fn follow(&mut self, task: TaskId, open: bool) {
        self.followed.remove(&task);
        let known = self.tasks.iter().find(|known| known.task.id == task);
        let runs = known
            .is_some_and(|known| known.file.is_some() && known.task.state == TaskState::Running);
        if open && runs {
            self.read_output(&task);
            self.followed.insert(task);
        }
    }

    fn poll(&mut self) {
        for task in self.followed.iter().cloned().collect::<Vec<_>>() {
            self.read_output(&task);
        }
    }

    /// Reports what a background command wrote since the last time.
    fn read_output(&mut self, id: &TaskId) {
        let Some(known) = self.tasks.iter_mut().find(|known| known.task.id == *id) else {
            return;
        };
        let Some(path) = &known.file else { return };
        let read = || -> std::io::Result<Vec<u8>> {
            let mut file = made_platform::open_regular_nonblocking(path)?;
            file.seek(SeekFrom::Start(known.read))?;
            let mut bytes = Vec::new();
            file.take(OUTPUT_PIECE).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let Ok(mut bytes) = read() else { return };
        // A character of which only the beginning is there waits.
        let last = bytes.utf8_chunks().last();
        let cut = last.map_or(0, |last| last.invalid().len());
        if cut < 4 && std::str::from_utf8(&bytes).is_err_and(|e| e.error_len().is_none()) {
            bytes.truncate(bytes.len() - cut);
        }
        if bytes.is_empty() {
            return;
        }
        known.read += bytes.len() as u64;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let (id, text) = (id.clone(), text.into());
        self.emit(Event::TaskOutput { id, text });
    }
}

/// What the agent asks.
impl Session {
    fn request(&mut self, id: &Value, method: &str, params: &Value, message: &Value) {
        if self.replay.is_some() {
            if self.is_known(method, params) {
                self.early.push(message.clone());
            } else {
                // The agent may wait for it before it opens anything.
                self.process.write(&requests::message(id, None));
            }
            return;
        }
        let own = self.agent.request(method, params);
        let asks = self.agent.asks(params).or(string(params, "sessionId"));
        let parent = self.parent(asks).unwrap_or_default();
        let mut call = string(params, "toolCallId").map(str::to_owned);
        let (form, kind) = match (method, own) {
            ("session/request_permission", _) => {
                let asked = params.get("toolCall").unwrap_or(&Value::Null);
                call = string(asked, "toolCallId").map(str::to_owned);
                self.call(&parent, asked);
                let known = call
                    .as_ref()
                    .and_then(|call| self.calls.get(call)?.as_ref());
                let said = known.map_or(asked, |call| &call.said);
                requests::permission(&*self.agent, said, params)
            }
            ("elicitation/create", _) => requests::form(&*self.agent, params),
            (_, Some(own)) => own,
            _ => requests::unknown(method),
        };
        self.wait(id.clone(), parent, call, form, kind);
    }

    /// Whether it is a request that the user can answer.
    fn is_known(&self, method: &str, params: &Value) -> bool {
        matches!(method, "session/request_permission" | "elicitation/create")
            || self.agent.request(method, params).is_some()
    }

    /// Shows a request to the user.
    fn wait(
        &mut self,
        id: Value,
        parent: Parent,
        call: Option<String>,
        form: Form,
        kind: RequestKind,
    ) {
        let request_id = RequestId::from(id.to_string());
        if self.requests.iter().any(|(known, _)| *known == request_id) {
            return;
        }
        let mut call = call.filter(|call| matches!(self.calls.get(call), Some(Some(_))));
        let asked = match &kind {
            RequestKind::Questions(asked) => Some(ItemKind::Question(QuestionRecord {
                questions: asked.questions.clone(),
                ..QuestionRecord::default()
            })),
            RequestKind::Plan(plan) => Some(ItemKind::Plan(Plan {
                text: plan.text.clone(),
                steps: Vec::new(),
            })),
            _ => None,
        };
        if asked.is_some() {
            let name = call.take().unwrap_or_else(|| self.name("asked"));
            let place = self.calls.entry(name.clone()).or_default();
            let known = place.get_or_insert_with(|| {
                let mut made_up = Call::new(parent.clone());
                made_up.made_up = true;
                made_up
            });
            known.asked = asked;
            self.finish_text(&parent);
            self.show(&name);
            call = Some(name);
        }
        let mut request = Request::new(request_id.clone(), kind);
        request.task = parent;
        let shown = call.as_ref().filter(|call| {
            let known = self.calls.get(*call);
            matches!(known, Some(Some(call)) if call.shown.is_some())
        });
        request.item = shown.map(|call| call.as_str().into());
        let asked = Asked::new(id, &request, call, form);
        self.requests.push((request_id, asked));
        self.emit(Event::Request(request));
    }

    fn end_requests(&mut self, ends: impl Fn(&Asked) -> bool) {
        let (ended, waiting) = std::mem::take(&mut self.requests)
            .into_iter()
            .partition(|(_, asked)| ends(asked));
        self.requests = waiting;
        let ended: Vec<(RequestId, Asked)> = ended;
        for (id, _) in ended {
            self.emit(Event::RequestEnded(id));
        }
    }

    fn answered(&mut self, request: RequestId, answer: &Answer) {
        let refuse = |request, reason: Reason| Event::AnswerRefused {
            request,
            error: reason.into(),
        };
        let Some(at) = self.requests.iter().position(|(id, _)| *id == request) else {
            return self.emit(refuse(request, Reason::Withdrawn));
        };
        let Some(response) = self.requests[at].1.respond(answer) else {
            return self.emit(refuse(request, Reason::Refused));
        };
        if !self.process.write(&response) {
            return self.emit(refuse(request, Reason::Ended));
        }
        let (_, asked) = self.requests.remove(at);
        self.emit(Event::RequestEnded(request));
        let effect = asked.effect(answer);
        if let Some(id) = &asked.call {
            self.call_answered(id, effect, answer);
        }
        let is_permission = matches!(asked.kind, RequestKind::Permission(_));
        if is_permission && effect == Some(Effect::RefuseAndStop) {
            self.stop();
        }
    }

    /// Keeps what was answered with the call it was about.
    fn call_answered(&mut self, id: &str, effect: Option<Effect>, answer: &Answer) {
        let Some(Some(call)) = self.calls.get_mut(id) else {
            return;
        };
        call.refused = effect.is_some_and(|effect| effect != Effect::Allow);
        if let Some(ItemKind::Question(record)) = &mut call.asked {
            match answer {
                Answer::Replies(replies) => record.replies.clone_from(replies),
                _ => record.skipped = true,
            }
        }
        if call.made_up {
            call.said = json!({ "status": "completed" });
        }
        if call.asked.is_some() {
            self.show(id);
        }
    }
}

/// What the user does.
impl Session {
    fn action(&mut self, action: Action) {
        match action {
            Action::ListServers => {
                if matches!(self.phase, Phase::Open) {
                    self.servers.ask();
                }
            }
            Action::SwitchServer { server, on } => self.switch_server(server, on),
            // No agent of this protocol has a request for it.
            Action::ReconnectServer(server) => {
                self.emit(refused(server, &Reason::Refused.into()));
            }
            Action::Prompt { id, prompt } => {
                if let Err(error) = self.prompt(id, prompt) {
                    self.emit(Event::PromptRefused { prompt: id, error });
                }
            }
            // No agent of this protocol has a way to a subagent.
            Action::PromptTask { id, .. } => self.emit(Event::PromptRefused {
                prompt: id,
                error: Reason::Refused.into(),
            }),
            Action::Answer { request, answer } => self.answered(request, &answer),
            Action::Stop => self.stop(),
            Action::SetOption { option, value } => self.set_option(option, &value),
            Action::StopTask(id) => {
                let known = self.tasks.iter().find(|known| known.task.id == id);
                let stop = known.and_then(|known| {
                    let kind = &known.task.kind;
                    self.agent.stop_task(&self.id, kind, id.as_str())
                });
                if let Some((method, params)) = stop {
                    self.ask(method, params, Ours::Other);
                }
            }
            // The history always comes whole.
            // All of it is loaded when it opens.
            Action::LookBack => self.emit(Finds::default().event(true)),
            Action::LoadOlder { parent } => self.emit(Event::Older {
                parent,
                items: Vec::new(),
                more: false,
            }),
            Action::Follow { task, open } => self.follow(task, open),
            Action::ListPoints => self.list_points(),
            Action::Preview { point } => self.preview(point),
            Action::TakeBack { point, scope } => self.take_back(point, scope),
            // No agent of this protocol restores.
            Action::Restore => self.emit(Event::Rewound(Rewound::refused(
                Function::Restore,
                Scope::Conversation,
                Reason::Refused.into(),
            ))),
            Action::Branch { .. } => self.branch(),
        }
    }

    /// The agent waits for an answer to each request before it stops.
    fn stop(&mut self) {
        if !self.working {
            return;
        }
        for (_, asked) in &self.requests {
            if asked.task.is_none() {
                self.process.write(&asked.cancelled());
            }
        }
        self.end_requests(|asked| asked.task.is_none());
        self.tell("session/cancel", json!({ "sessionId": self.id }));
    }

    fn prompt(&mut self, id: PromptId, prompt: Prompt) -> Result<(), ChatError> {
        if self.replay.is_some() {
            return Err(Reason::NotStarted.into());
        }
        if self.own.is_some() {
            return Err(Reason::Refused.into());
        }
        let text = prompt.text.as_str();
        let mut blocks = match &prompt.command {
            Some(command) => {
                let line = format!("/{} {text}", command.as_str());
                vec![text_block(line.trim_end())]
            }
            None if text.trim_start().starts_with('/') => self.agent.plain(text),
            None if text.is_empty() => Vec::new(),
            None => vec![text_block(text)],
        };
        for mention in &prompt.mentions {
            blocks.extend(link(mention, text));
        }
        let limits = self.agent.images();
        if prompt.images.len() > limits.per_prompt {
            return Err(Reason::Refused.into());
        }
        for image in &prompt.images {
            blocks.push(encoded(&image.source, &limits)?);
        }
        if blocks.is_empty() {
            return Err(Reason::Refused.into());
        }
        let params = json!({ "sessionId": self.id, "prompt": blocks });
        let sent = self.ask("session/prompt", params, Ours::Prompt);
        self.own = Some(sent.ok_or(Reason::Ended)?);
        self.finish_text(&None);
        self.plans.remove(&None);
        let user = ItemKind::User(UserMessage {
            text: prompt.text,
            command: prompt.command,
            mentions: prompt.mentions,
            images: prompt.images,
        });
        let item = self.name("user");
        self.put(item, &None, user, ItemState::Done);
        self.emit(Event::PromptAccepted(id));
        self.working = true;
        self.emit(Event::Activity(Activity::Working));
        Ok(())
    }

    fn set_option(&mut self, option: OptionKind, value: &ValueId) {
        let value = value.as_str().to_owned();
        let change = match self.replay {
            Some(_) => None,
            None => self.settings.change(&*self.agent, &self.id, option, &value),
        };
        match change {
            Some(Change::Ask(method, params)) => {
                self.ask(method, params, Ours::Set { option, value });
            }
            Some(Change::Tell(method, params)) => {
                self.tell(method, params);
                self.settings.took(option, &value);
                self.tell_options();
            }
            None => {
                let error = Reason::Refused.into();
                self.emit(Event::OptionRefused { option, error });
            }
        }
    }
}

fn code(error: &Value) -> Option<i64> {
    error.get("code")?.as_i64()
}

/// What the agent says about an error.
pub(super) fn words(error: &Value) -> String {
    let message = string(error, "message").unwrap_or_default();
    let data = error.get("data").unwrap_or(&Value::Null);
    let more = data
        .as_str()
        .or_else(|| string(data, "message"))
        .or_else(|| string(data, "details"))
        .filter(|more| *more != message);
    match more {
        Some(more) if message.is_empty() => more.to_owned(),
        Some(more) => format!("{message}: {more}"),
        None => message.to_owned(),
    }
}

fn error_kind(text: &str) -> NoticeKind {
    let text = text.to_lowercase();
    let limits = ["rate limit", "quota", "too many requests"];
    if limits.iter().any(|words| text.contains(words)) {
        NoticeKind::Limit
    } else {
        NoticeKind::Error
    }
}

/// Where `name` ends in `text`, each time it occurs.
fn find<'a>(text: &'a [u8], name: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    text.windows(name.len())
        .enumerate()
        .filter(move |(_, window)| *window == name)
        .map(|(at, _)| at + name.len())
}

/// The value at the beginning of `text`.
fn read(text: &[u8]) -> Option<Value> {
    let mut values = serde_json::Deserializer::from_slice(text).into_iter();
    values.next()?.ok()
}

/// The block that names a file or folder of the message.
fn link(mention: &Mention, text: &str) -> Option<Value> {
    let address = if mention.folder {
        url::Url::from_directory_path(&*mention.path)
    } else {
        url::Url::from_file_path(&*mention.path)
    };
    let named = text.get(mention.at.clone())?;
    let name = named.strip_prefix('@').unwrap_or(named);
    Some(json!({ "type": "resource_link", "uri": address.ok()?.as_str(), "name": name }))
}

/// The other way round, for a message of the history.
fn mention(block: &Value, text: &str) -> Option<Mention> {
    let address = url::Url::parse(string(block, "uri")?).ok()?;
    let path = address.to_file_path().ok()?;
    let named = format!("@{}", string(block, "name")?);
    let at = text.find(&named).map_or(0..0, |at| at..at + named.len());
    Some(Mention {
        path: FilePath::from(path),
        folder: address.path().ends_with('/'),
        at,
    })
}

/// An image for a message.
fn encoded(source: &ImageSource, limits: &ImageLimits) -> Result<Value, ChatError> {
    let refused = || ChatError::from(Reason::Refused);
    let read;
    let (media_type, bytes) = match source {
        ImageSource::Data { media_type, bytes } => (media_type.as_str(), &bytes[..]),
        ImageSource::File(path) => {
            let file = made_platform::open_regular_nonblocking(path).map_err(|_| refused())?;
            let mut bytes = Vec::new();
            file.take(limits.bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| refused())?;
            read = bytes;
            (media_type_of(&read).ok_or_else(refused)?, &read[..])
        }
        ImageSource::Remote(_) | ImageSource::Missing => return Err(refused()),
    };
    if bytes.len() > limits.bytes || !limits.media_types.contains(&media_type) {
        return Err(refused());
    }
    Ok(json!({
        "type": "image",
        "mimeType": media_type,
        "data": BASE64_STANDARD.encode(bytes),
    }))
}

fn media_type_of(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}
