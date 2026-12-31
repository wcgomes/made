//! The engine of one conversation: what the program says becomes events, what
//! the user does becomes messages to it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde_json::{json, Value};

use super::options::{Catalog, Settings, BYPASS};
use super::requests::{self, Asked};
use super::servers;
use super::todos::{is_of_list, Todos};
use super::tools::{announced, asked_effort, called, finish, flag, list, string, Ending};
use super::transcript::{
    first_field, last_field, level, model_of, said, task_state, Files, Page, Pages,
};
use super::usage::Usage;
use super::{is_supported, mode, new_id, option, NEEDED};
use crate::look::Finds;
use crate::process::{Input, Process};
use crate::watch::{refused, Watch};
use crate::wire::Message;
use crate::{
    Action, Activity, AgentOption, Answer, AnswerText, BranchOf, Capabilities, ChatError, Command,
    ContextUse, ConversationId, Event, Function, ImageLimits, ImageSource, Item, ItemId, ItemKind,
    ItemState, Made, Notice, NoticeKind, Open, Opened, OptionKind, Outcome, Outlet, Output,
    PointId, Prompt, PromptId, Reason, Request, RequestId, RequestKind, Rewound, Scope, ServerId,
    Task, TaskId, TaskKind, TaskState, Text, Thinking, ToolUse, Unknown, UserMessage, ValueId,
};
use rewind::{Rewinding, Unproven};

/// Anthropic takes 5 MB of Base64 for one image and 32 MB for one request.
const IMAGES: ImageLimits = ImageLimits {
    bytes: 3_750_000,
    per_prompt: 6,
    media_types: &["image/png", "image/jpeg", "image/gif", "image/webp"],
};

/// Characters of a message that a name is made from.
const NAMED_BY: usize = 2000;
/// How often the output of a background command is asked for while it is open.
const OUTPUT_EVERY: Duration = Duration::from_secs(1);

mod rewind;

pub(super) use rewind::which;

/// What a session begins with.
pub(super) struct Start {
    pub id: String,
    pub resumed: bool,
    /// The original, for a branch that is not there yet.
    pub branch: Option<BranchOf>,
    /// The last entry that counts, when it is not the last one stored.
    pub cut: Option<String>,
    /// Where Claude Code keeps its data.
    pub data: Option<PathBuf>,
    pub open: Open,
}

/// Runs until the program ends or the connection is closed.
pub(super) fn run(start: Start, outlet: Outlet, process: Process, inbox: Receiver<Input>) {
    let mut session = Session {
        settings: Settings {
            chosen: option(&start.open, OptionKind::Model).map(str::to_owned),
            bypass: mode(&start.open) == Some(BYPASS),
            ..Settings::default()
        },
        directory: start.open.folder.clone(),
        branch: start.branch.clone(),
        cut: start.cut.clone(),
        start,
        outlet,
        process,
        inbox,
        reads: true,
        phase: Phase::Opening(Vec::new()),
        files: None,
        pages: None,
        whole: true,
        asked: None,
        made: Made::default(),
        last: None,
        efforts: HashMap::new(),
        subagents: HashMap::new(),
        stored: HashMap::new(),
        sent: 0,
        ours: HashMap::new(),
        catalog: Catalog::default(),
        commands: Vec::new(),
        only_there: Vec::new(),
        requests: HashMap::new(),
        each: false,
        leaves_out: false,
        told_left_out: false,
        message: String::new(),
        texts: Vec::new(),
        calls: HashMap::new(),
        of_list: HashMap::new(),
        todos: HashMap::new(),
        stored_lists: HashMap::new(),
        tasks: HashMap::new(),
        current: HashMap::new(),
        followed: HashSet::new(),
        waiting: HashSet::new(),
        sending: Vec::new(),
        tells_fate: false,
        working: false,
        running: false,
        stopping: false,
        outcome: Outcome::None,
        told: false,
        turn: 0,
        name: Name::None,
        rewinding: None,
        unproven: None,
        context: None,
        provider_usage: Usage::default(),
        servers: Watch::looking(),
    };
    session.greet();
    while !matches!(session.phase, Phase::Over) {
        if session.servers.due() {
            session.ask(json!({ "subtype": "mcp_status" }), Ours::Servers);
        }
        session.look_at_provider_usage();
        let look = session.servers.wait().into_iter();
        let look = look.chain(session.provider_usage.wait()).min();
        let look = look.map(|at| at.saturating_duration_since(Instant::now()));
        let poll = session.polls().then_some(OUTPUT_EVERY);
        let input = match look.into_iter().chain(poll).min() {
            Some(pause) => match session.inbox.recv_timeout(pause) {
                Err(RecvTimeoutError::Timeout) => {
                    session.poll();
                    continue;
                }
                input => input.ok(),
            },
            None => session.inbox.recv().ok(),
        };
        match input {
            Some(Input::Message(message)) => session.message(message),
            Some(Input::Action(action)) => session.action(action),
            Some(Input::Ended) => {
                session.reads = false;
                session.ended();
            }
            Some(Input::Close) | None => session.close(),
        }
    }
    let (inbox, mut reads) = {
        let session = session;
        (session.inbox, session.reads)
    };
    // The program may still write while it ends, and a pipe that nobody reads
    // would disturb it.
    while reads {
        reads = !matches!(inbox.recv(), Ok(Input::Ended) | Err(_));
    }
}

enum Phase {
    /// Before the program's first answer, with the messages that came earlier.
    Opening(Vec<Value>),
    Open,
    /// `Ended` was reported, or nobody listens any more.
    Over,
}

/// What Made asked the program.
enum Ours {
    Initialize,
    /// With the effort that should be in use then.
    Settings(Option<String>),
    Set {
        option: OptionKind,
        value: String,
    },
    Output {
        task: TaskId,
    },
    Preview(PointId),
    /// To put files back, or only to hear whether that can be done.
    Files {
        tries: bool,
    },
    Context,
    Cost,
    ProviderUsage(u64),
    Title,
    Servers,
    /// To turn a server on or off, or to connect it again.
    Server(ServerId),
    /// To stop, and to give up the messages that no answer has begun with.
    Stop,
    /// The effect shows elsewhere.
    Other,
}

/// Whether the conversation has a name.
#[derive(Clone, Copy, PartialEq)]
enum Name {
    None,
    Asked,
    Known,
}

/// A text of the answer that is still arriving.
struct Live {
    index: u64,
    id: ItemId,
    thinking: bool,
    /// Bytes received.
    length: usize,
}

/// A task of this run of the program.
struct Known {
    task: Task,
    /// Claude Code's identifier, which a subagent keeps when it goes on later.
    raw: String,
    /// A command in the foreground is no task of its own.
    shown: bool,
    /// Bytes of its output that were reported.
    output: usize,
}

/// A message that was written, and that the program may still give up.
struct Sent {
    uuid: String,
    prompt: PromptId,
    item: Item,
}

struct Session {
    start: Start,
    outlet: Outlet,
    process: Process,
    inbox: Receiver<Input>,
    /// The process has not closed its output yet.
    reads: bool,
    phase: Phase,
    directory: PathBuf,

    /// See [`Start`].
    branch: Option<BranchOf>,
    cut: Option<String>,
    files: Option<Files>,
    pages: Option<Pages>,
    /// All that is stored of it was read.
    whole: bool,
    /// When the program asked the model for what it writes now.
    asked: Option<Instant>,
    /// What writes it, and the last item of that.
    made: Made,
    last: Option<ItemId>,
    /// The effort that a call asks for the subagent it starts.
    efforts: HashMap<String, String>,
    /// The subagents whose stored conversation was opened.
    subagents: HashMap<TaskId, Pages>,
    /// Tasks of earlier runs.
    stored: HashMap<TaskId, Task>,

    sent: u64,
    ours: HashMap<String, Ours>,
    settings: Settings,
    catalog: Catalog,
    commands: Vec<Command>,
    only_there: Vec<Text>,

    requests: HashMap<String, Asked>,
    /// A question may be left open.
    each: bool,
    /// The program leaves out rules of the project, and that was told.
    leaves_out: bool,
    told_left_out: bool,

    /// The answer whose parts arrive.
    message: String,
    texts: Vec<Live>,
    /// Calls that have not ended.
    calls: HashMap<String, Item>,
    /// Those of the task list, with their name and input.
    of_list: HashMap<String, (String, Value)>,
    /// The task list of each agent.
    todos: HashMap<Option<TaskId>, Todos>,
    /// The list after each call that was stored already when the first one
    /// came: `todos` has what those did.
    stored_lists: HashMap<String, ItemKind>,
    tasks: HashMap<TaskId, Known>,
    /// The task that Claude Code means by an identifier now.
    current: HashMap<String, TaskId>,
    followed: HashSet<TaskId>,

    /// Messages of the user that no finished answer belongs to yet.
    waiting: HashSet<String>,
    /// Those of them that are not in any answer yet, oldest first.
    sending: Vec<Sent>,
    /// The program says what becomes of each message.
    tells_fate: bool,
    working: bool,
    /// Between the beginning of an answer and its result.
    running: bool,
    stopping: bool,
    outcome: Outcome,
    /// The error of this answer has its item.
    told: bool,
    turn: u64,

    name: Name,
    rewinding: Option<Rewinding>,
    unproven: Option<Unproven>,
    context: Option<ContextUse>,
    provider_usage: Usage,
    servers: Watch,
}

impl Session {
    fn emit(&mut self, event: Event) {
        if !matches!(self.phase, Phase::Over) && !self.outlet.send(event) {
            self.close();
        }
    }

    fn put(&mut self, item: Item) {
        self.emit(Event::Item(item));
    }

    fn notice(&mut self, id: impl Into<ItemId>, kind: NoticeKind, text: impl Into<Text>) {
        let text = text.into();
        let notice = ItemKind::Notice(Notice { kind, text });
        self.put(Item::new(id, notice, ItemState::Done));
    }

    fn greet(&mut self) {
        let previous = std::mem::take(&mut self.provider_usage);
        if previous.snapshot().is_some() {
            self.tell_provider_usage();
        }
        // Older versions ignore the field, unlike the argument for the same.
        let hello = json!({ "subtype": "initialize", "hooks": {}, "promptSuggestions": true });
        self.ask(hello, Ours::Initialize);
        self.ask(json!({ "subtype": "get_settings" }), Ours::Settings(None));
    }

    /// Asks the program for something; its answer comes with the identifier.
    fn ask(&mut self, request: Value, what: Ours) {
        self.sent += 1;
        let id = format!("made-{}", self.sent);
        self.process.write(&json!({
            "type": "control_request",
            "request_id": id,
            "request": request,
        }));
        self.ours.insert(id, what);
    }

    /// Lets the program end by itself. An answer in progress would go on after
    /// its input ended, so it is stopped, unless the owner leaves it.
    fn close(&mut self) {
        if matches!(self.phase, Phase::Over) {
            return;
        }
        let opened = matches!(self.phase, Phase::Open);
        self.phase = Phase::Over;
        let goes_on = opened && self.process.let_go();
        if self.working && !goes_on {
            self.ask(
                json!({ "subtype": "interrupt", "cancel_queued": true }),
                Ours::Other,
            );
        }
        self.process.close_input();
    }

    fn fail(&mut self, error: ChatError) {
        if self.turns_back(&error) {
            return;
        }
        self.emit(Event::Activity(Activity::Ended(error)));
        self.phase = Phase::Over;
        self.process.close_input();
        self.process.end();
    }

    /// The program closed its output.
    fn ended(&mut self) {
        let status = self.process.exit(Duration::from_secs(2));
        let mut errors = self.process.errors();
        if errors.is_empty() {
            // It is read beside the messages and may be a little behind.
            std::thread::sleep(Duration::from_millis(50));
            errors = self.process.errors();
        }
        if !self.sending.is_empty() {
            // What it stored it has taken, although it could not say so. The
            // others go back to the user.
            for id in self.stored_prompts(None) {
                self.taken(id.as_str());
            }
        }
        let errors = errors.trim();
        let reason = if matches!(self.phase, Phase::Open) {
            Reason::Ended
        } else {
            not_started(errors)
        };
        let well = status.is_some_and(|status| status.success());
        self.fail(if errors.is_empty() || well {
            reason.into()
        } else {
            ChatError::with_detail(reason, errors)
        });
    }
}

/// Why the program did not start, by its own words.
fn not_started(errors: &str) -> Reason {
    if errors.contains("unknown option") {
        too_old("")
    } else if errors.contains("No conversation found") {
        Reason::NotFound
    } else if errors.contains("/login") || errors.contains("Not logged in") {
        Reason::SignedOut
    } else {
        Reason::NotStarted
    }
}

fn too_old(installed: &str) -> Reason {
    Reason::TooOld {
        needed: NEEDED,
        installed: installed.into(),
    }
}

/// What the program says.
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
        if let Phase::Opening(early) = &mut self.phase {
            let why = string(&message, "startup_failure_reason");
            // One that names no reason is about an earlier entry that the
            // program does not have, among others.
            if why.is_some()
                || string(&message, "type") == Some("result") && flag(&message, "is_error")
            {
                let words: Vec<_> = list(&message, "errors")
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                let words = words.join("\n");
                let reason = match why {
                    Some("resume_target_not_found") => Reason::NotFound,
                    Some("session_held_by_background") => Reason::InUse,
                    Some("cli_version_too_old") => too_old(""),
                    Some("gateway_signin_required") => Reason::SignedOut,
                    Some(_) => Reason::NotStarted,
                    None => not_started(&words),
                };
                return self.fail(if words.is_empty() {
                    reason.into()
                } else {
                    ChatError::with_detail(reason, words)
                });
            }
            if string(&message, "type") != Some("control_response") {
                early.push(message);
                return;
            }
        }
        self.say(message);
    }

    fn say(&mut self, message: Value) {
        match string(&message, "type").unwrap_or_default() {
            "control_response" => self.response(message),
            "control_request" => {
                let id = string(&message, "request_id")
                    .unwrap_or_default()
                    .to_owned();
                let read =
                    requests::read(message.get("request").unwrap_or(&Value::Null), self.each);
                self.request(id, read);
            }
            "control_cancel_request" => {
                if let Some(id) = string(&message, "request_id") {
                    self.request_ended(id);
                }
            }
            "stream_event" => {
                let own = string(&message, "parent_tool_use_id").is_none()
                    && string(&message, "agent_id").is_none();
                if let Some(event) = message.get("event").filter(|_| own) {
                    self.piece(event);
                }
            }
            "assistant" => self.answer(&message),
            "user" => self.results(&message),
            "result" => self.result(&message),
            "system" => self.system(&message),
            "command_lifecycle" => {
                let id = string(&message, "command_uuid").unwrap_or_default();
                self.tells_fate |= self.waiting.contains(id);
                match string(&message, "state").unwrap_or_default() {
                    "started" => self.taken(id),
                    "completed" => {
                        self.taken(id);
                        self.waiting.remove(id);
                        self.settle();
                    }
                    // One that had started ends with its answer.
                    state @ ("cancelled" | "failed" | "discarded" | "refused") => {
                        self.not_taken(id);
                        if self.waiting.remove(id) && self.stopping && state == "cancelled" {
                            self.outcome = Outcome::Stopped;
                        }
                        self.settle();
                    }
                    _ => {}
                }
            }
            "rate_limit_event" => {
                if string(&message, "session_id").is_none_or(|id| id == self.start.id)
                    && self.provider_usage.limit_event(&message["rate_limit_info"])
                {
                    self.tell_provider_usage();
                }
            }
            // Counts and signs of life.
            "tool_progress" | "tool_use_summary" | "keep_alive" | "auth_status" => {}
            "prompt_suggestion" => {
                // One for an answer that others came after is late.
                let text = string(&message, "suggestion").map(str::trim);
                if let Some(text) = text.filter(|text| !text.is_empty() && !self.working) {
                    self.emit(Event::Suggestion(text.into()));
                }
            }
            other => self.unknown(other, &message),
        }
    }

    /// Something new. It is shown when it has anything to say.
    fn unknown(&mut self, name: &str, message: &Value) {
        let says = |key: &str| {
            message.get(key).is_some_and(|content| match content {
                Value::String(text) => !text.is_empty(),
                Value::Array(_) | Value::Object(_) => true,
                _ => false,
            })
        };
        if says("content") || says("message") {
            let id = self.identifier(message);
            let unknown = ItemKind::Unknown(Unknown { name: name.into() });
            self.put(Item::new(id, unknown, ItemState::Done));
        }
    }

    /// The identifier of a message, or a new one.
    fn identifier(&mut self, message: &Value) -> String {
        string(message, "uuid").map_or_else(
            || {
                self.sent += 1;
                format!("made-{}", self.sent)
            },
            str::to_owned,
        )
    }

    /// Of a message over the limit only the ends are known.
    fn too_long(&mut self, start: &[u8], end: &[u8]) {
        let first = |name| first_field(start, name);
        let known = |name| first(name).or_else(|| last_field(end, name));
        if matches!(self.phase, Phase::Opening(_)) {
            return self.fail(Reason::Protocol.into());
        }
        // The message's own type is at the start of all but a result, which
        // may begin with the text of the answer.
        let is_result = last_field(end, "terminal_reason").is_some()
            || last_field(end, "type").as_deref() == Some("result");
        match known("type").as_deref() {
            _ if known("subtype").as_deref() == Some("can_use_tool") => {
                if let Some(id) = known("request_id") {
                    let read =
                        requests::too_large(known("tool_name").as_deref(), known("tool_use_id"));
                    self.request(id, read);
                }
            }
            Some("control_request") => {
                if let Some(id) = known("request_id") {
                    self.request(id, requests::too_large(None, None));
                }
            }
            Some("user") => {
                let call = known("tool_use_id");
                if let Some(mut item) = call.and_then(|call| self.calls.remove(&call)) {
                    let block = json!({ "content": "The result is too large to show." });
                    item.state = finish(
                        &mut item.kind,
                        Ending {
                            block: Some(&block),
                            ..Ending::default()
                        },
                    );
                    self.put(item);
                }
            }
            Some("control_response") => {
                // Without an answer the servers would not be asked for again.
                let asked = known("request_id")
                    .filter(|id| matches!(self.ours.get(id), Some(Ours::Servers)));
                if asked.and_then(|id| self.ours.remove(&id)).is_some() {
                    for event in self.servers.listed(None) {
                        self.emit(event);
                    }
                }
            }
            Some("stream_event" | "system") => {}
            _ if is_result => {
                while let Some(sent) = self.sending.first().filter(|_| !self.tells_fate) {
                    let id = sent.uuid.clone();
                    self.taken(&id);
                }
                // Which of the others it was about cannot be read.
                let sending = &self.sending;
                self.waiting
                    .retain(|id| sending.iter().any(|sent| sent.uuid == *id));
                self.result(&Value::Null);
            }
            _ => self.unknown("Message over 8 MB", &json!({ "content": "cut" })),
        }
    }

    fn response(&mut self, mut message: Value) {
        let mut response = message
            .get_mut("response")
            .map(Value::take)
            .unwrap_or_default();
        let id = string(&response, "request_id").unwrap_or_default();
        let Some(what) = self.ours.remove(id) else {
            return;
        };
        let error = (string(&response, "subtype") != Some("success"))
            .then(|| string(&response, "error").unwrap_or_default().to_owned());
        let body = response
            .get_mut("response")
            .map(Value::take)
            .unwrap_or_default();
        match what {
            Ours::Initialize => {
                if let Some(error) = error {
                    return self.fail(ChatError::with_detail(Reason::Protocol, error));
                }
                self.look_for_left_out();
                self.opened(&body, list(&response, "pending_permission_requests"));
            }
            Ours::Settings(wanted) => {
                if error.is_none() {
                    let applied = body.get("applied").unwrap_or(&Value::Null);
                    let own = |key| string(applied, key).map(str::to_owned);
                    self.settings.model = own("model").or(self.settings.model.take());
                    self.settings.effort = own("effort");
                    let address = self.base_address();
                    if self.provider_usage.address(&body, address.as_deref()) {
                        self.tell_provider_usage();
                    }
                    if let Some(model) = string(applied, "model") {
                        self.provider_usage_model(Some(model));
                    }
                    if self.settings.chosen.is_none() {
                        self.settings.chosen = body
                            .get("effective")
                            .and_then(|effective| string(effective, "model"))
                            .map(str::to_owned)
                            .or_else(|| Some("default".to_owned()));
                    }
                }
                let refused = wanted.is_some() && wanted != self.settings.effort;
                self.tell_options();
                if refused {
                    self.emit(Event::OptionRefused {
                        option: OptionKind::Effort,
                        error: Reason::Refused.into(),
                    });
                }
            }
            Ours::Set { option, value } => self.option_set(option, value, error, &body),
            Ours::Output { task } => self.task_output(&task, &body),
            Ours::Preview(point) => self.previewed(point, error, &body),
            Ours::Files { tries } => self.files_told(tries, error, &body),
            Ours::Context => self.context_told(error, &body),
            Ours::Cost => self.cost_told(&body),
            Ours::ProviderUsage(revision) => {
                self.provider_usage.report(revision, &body);
                self.tell_provider_usage();
            }
            Ours::Title => {
                let title = string(&body, "title").filter(|title| !title.trim().is_empty());
                match title {
                    // The user may have named it meanwhile.
                    Some(title) if self.name != Name::Known => self.named(title.into()),
                    // The message said too little for one: the next may do.
                    None if error.is_none() && self.name == Name::Asked => self.name = Name::None,
                    _ => {}
                }
            }
            Ours::Servers => {
                let list = servers::read(&body).filter(|_| error.is_none());
                for event in self.servers.listed(list) {
                    self.emit(event);
                }
            }
            Ours::Server(server) => {
                let answer = match error {
                    Some(error) => Err(ChatError::with_detail(Reason::Refused, error)),
                    None => Ok(()),
                };
                if let Some(event) = self.servers.changed(server, answer) {
                    self.emit(event);
                }
            }
            Ours::Stop => {
                for id in list(&body, "cancelled").iter().filter_map(Value::as_str) {
                    self.not_taken(id);
                }
                self.settle();
            }
            Ours::Other => {}
        }
    }

    /// The program answered for the first time.
    fn opened(&mut self, body: &Value, pending: &[Value]) {
        let version = string(body, "claude_code_version").unwrap_or_default();
        if !is_supported(version) {
            return self.fail(too_old(version).into());
        }
        // Only where a sign-in comes from is read, never whose it is.
        let account = body.get("account").unwrap_or(&Value::Null);
        if string(account, "tokenSource") == Some("none")
            && string(account, "apiKeySource").is_none_or(|source| source == "none")
            && string(account, "apiProvider").is_none_or(|provider| provider == "firstParty")
        {
            return self.fail(Reason::SignedOut.into());
        }
        let Phase::Opening(early) = std::mem::replace(&mut self.phase, Phase::Open) else {
            return;
        };
        self.process.finishes_alone();
        let is_again = self.rewinding.is_some();
        if is_again {
            self.forget();
        } else {
            self.emit(Event::Opened(Opened {
                conversation: Some(self.start.id.as_str().into()),
                version: Some(version.into()),
                capabilities: Capabilities {
                    images: Some(IMAGES),
                    prompt_during_answer: true,
                    own: rewind::own(),
                },
            }));
        }
        self.provider_usage.account(account);
        if self.provider_usage.snapshot().is_some() {
            self.tell_provider_usage();
        }
        self.settings.set_models(list(body, "models"));
        self.settings.mode = string(body, "current_permission_mode").map(str::to_owned);
        self.settings.bypass |= self.settings.mode.as_deref() == Some(BYPASS);
        self.catalog.set_commands(list(body, "commands"));
        if is_again {
            self.history();
        } else if self.start.resumed {
            self.emit(Event::Activity(Activity::Loading));
            self.history();
        }
        self.emit(Event::Directory(self.directory.clone().into()));
        self.tell_options();
        self.tell_commands();
        for message in early {
            self.say(message);
        }
        for request in pending {
            let mut request = request.clone();
            if request.get("request").is_some() {
                request["type"] = "control_request".into();
                self.say(request);
            }
        }
        if is_again {
            self.started_again();
        } else if !self.working {
            self.emit(Event::Activity(Activity::Idle(Outcome::None)));
        }
        self.ask_context();
        self.ask_cost();
        self.ask_provider_usage();
        self.servers.ask();
    }

    /// The parts of an answer as they are written.
    fn piece(&mut self, event: &Value) {
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
        match string(event, "type").unwrap_or_default() {
            "message_start" => {
                let body = event.get("message").unwrap_or(&Value::Null);
                self.made = Made {
                    model: string(body, "model").map(|model| self.settings.model_name(model)),
                    effort: self.settings.effort_in_use().map(Text::from),
                    written: None,
                };
                self.last = None;
                // What an attempt before it left open does not go on.
                for text in std::mem::take(&mut self.texts) {
                    self.emit(Event::ItemState {
                        id: text.id,
                        state: ItemState::Interrupted,
                    });
                }
                self.message = event
                    .get("message")
                    .and_then(|message| string(message, "id"))
                    .unwrap_or_default()
                    .to_owned();
            }
            "content_block_start" => {
                let block = event.get("content_block").unwrap_or(&Value::Null);
                match string(block, "type").unwrap_or_default() {
                    "tool_use" => {
                        let id = string(block, "id").unwrap_or_default();
                        let name = string(block, "name").unwrap_or_default();
                        let item = Item::new(id, announced(name), ItemState::Running);
                        self.calls.insert(id.to_owned(), item.clone());
                        self.last = Some(item.id.clone());
                        // A task list shows once it can be read.
                        if !is_of_list(name) && name != "TodoWrite" {
                            self.put(item);
                        }
                    }
                    kind @ ("text" | "thinking") => {
                        let text = string(block, kind).unwrap_or_default();
                        let live = Live {
                            index,
                            id: format!("{}:{index}", self.message).into(),
                            thinking: kind == "thinking",
                            length: text.len(),
                        };
                        let text = text.into();
                        let kind = if live.thinking {
                            ItemKind::Thinking(Thinking { text })
                        } else {
                            ItemKind::Answer(AnswerText {
                                text,
                                images: Vec::new(),
                            })
                        };
                        let item = Item::new(live.id.clone(), kind, ItemState::Running);
                        self.last = Some(item.id.clone());
                        self.texts.push(live);
                        self.put(item);
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let delta = event.get("delta").unwrap_or(&Value::Null);
                let text = string(delta, "text").or_else(|| string(delta, "thinking"));
                let live = self.texts.iter_mut().find(|live| live.index == index);
                if let (Some(text), Some(live)) = (text.filter(|text| !text.is_empty()), live) {
                    live.length += text.len();
                    let (id, text) = (live.id.clone(), text.into());
                    self.emit(Event::Append { id, text });
                }
            }
            "content_block_stop" => {
                if let Some(at) = self.texts.iter().position(|live| live.index == index) {
                    let id = self.texts.remove(at).id;
                    let state = ItemState::Done;
                    self.emit(Event::ItemState { id, state });
                }
            }
            "message_delta" => {
                let count = event
                    .get("usage")
                    .and_then(|usage| usage.get("output_tokens"));
                let count = count.and_then(Value::as_u64).filter(|count| *count > 0);
                self.made.written = count
                    .zip(self.asked)
                    .map(|(count, asked)| (count, asked.elapsed()));
            }
            "message_stop" => {
                self.asked = None;
                let made = std::mem::take(&mut self.made);
                if let Some(id) = self.last.take() {
                    self.emit(Event::Made { id, made });
                }
            }
            _ => {}
        }
    }

    /// A part of an answer that is complete, of the main agent or a subagent.
    fn answer(&mut self, message: &Value) {
        let parent = self.subagent_of(message);
        let body = message.get("message").unwrap_or(&Value::Null);
        let is_current = parent.is_none() && string(body, "id") == Some(&self.message);
        let id = self.identifier(message);
        let of = |item: Item| match &parent {
            Some(task) => item.of(task.clone()),
            None => item,
        };
        if parent.is_none() && string(message, "error").is_some() {
            self.told = true;
        }
        if let (Some(task), Some(model)) = (&parent, model_of(message)) {
            let model = Some(self.settings.model_name(model));
            self.task_told(task, |task| task.model = model);
        }
        for (index, block) in list(body, "content").iter().enumerate() {
            if string(block, "type") == Some("tool_use") {
                let call = string(block, "id").unwrap_or_default();
                let name = string(block, "name").unwrap_or_default();
                let input = block.get("input").unwrap_or(&Value::Null);
                if let Some(effort) = asked_effort(input) {
                    self.efforts.insert(call.to_owned(), effort.to_owned());
                }
                let item = of(Item::new(call, called(name, input), ItemState::Running));
                self.calls.insert(call.to_owned(), item.clone());
                if is_of_list(name) {
                    self.know_list(&parent);
                    let what = (name.to_owned(), input.clone());
                    self.of_list.insert(call.to_owned(), what);
                } else {
                    self.put(item);
                }
                continue;
            }
            let kind = said(message, block);
            let thinking = string(block, "type") == Some("thinking");
            let live = (is_current && string(message, "error").is_none())
                .then(|| self.texts.iter().position(|live| live.thinking == thinking))
                .flatten()
                .map(|at| self.texts.remove(at));
            let length = match &kind {
                Some(ItemKind::Answer(answer)) => answer.text.len(),
                Some(ItemKind::Thinking(thinking)) => thinking.text.len(),
                _ => 0,
            };
            match (live, kind) {
                // It was received, or the program keeps back what it thought.
                (Some(live), _) if length == 0 || length == live.length => {
                    let (id, state) = (live.id, ItemState::Done);
                    self.emit(Event::ItemState { id, state });
                }
                (Some(live), Some(kind)) => self.put(Item::new(live.id, kind, ItemState::Done)),
                // Nothing to read, and it is over.
                (None, Some(ItemKind::Thinking(_))) if length == 0 => {}
                (None, Some(kind)) => {
                    let id = format!("{id}:{index}");
                    self.put(of(Item::new(id, kind, ItemState::Done)));
                }
                (_, None) => {}
            }
        }
        if parent.is_none()
            && string(message, "error") == Some("authentication_failed")
            && string(message, "api_error") == Some("no_credential")
        {
            self.emit(Event::Activity(Activity::Idle(Outcome::Failed)));
            self.fail(Reason::SignedOut.into());
        }
    }

    /// The results of calls, which come as messages of the user.
    fn results(&mut self, message: &Value) {
        let parent = self.subagent_of(message);
        let result = message.get("tool_use_result");
        let id = self.identifier(message);
        if parent.is_none() {
            self.asked = Some(Instant::now());
        }
        let body = message.get("message").unwrap_or(&Value::Null);
        for (index, block) in list(body, "content").iter().enumerate() {
            if let Some(call) = string(block, "tool_use_id") {
                if let Some(item) = self.calls.remove(call) {
                    let about = list(message, "tool_result_meta")
                        .iter()
                        .find(|about| string(about, "id") == Some(call))
                        .unwrap_or(&Value::Null);
                    if let Some((name, input)) = self.of_list.remove(call) {
                        if !flag(block, "is_error") {
                            self.list_changed((&name, &input), item, block, result);
                            continue;
                        }
                    }
                    self.call_ended(call, item, block, result, about);
                }
                continue;
            }
            // What a subagent is told while it works. Its first message is
            // the prompt, which its task has. Those of the main agent come
            // from here or from the program.
            let (Some(task), Some(text)) = (&parent, string(block, "text")) else {
                continue;
            };
            let prompt = self
                .tasks
                .get(task)
                .and_then(|known| known.task.prompt.as_ref());
            if prompt.is_none_or(|prompt| prompt.as_str() != text) && !text.starts_with('<') {
                let told = ItemKind::User(UserMessage {
                    text: text.into(),
                    ..UserMessage::default()
                });
                let item = Item::new(format!("{id}:{index}"), told, ItemState::Done);
                self.put(item.of(task.clone()));
            }
        }
    }

    /// Reads the task list that a resumed conversation already has, before
    /// the first change to it.
    fn know_list(&mut self, parent: &Option<TaskId>) {
        if self.todos.contains_key(parent) {
            return;
        }
        let pages = self.pages.as_mut().filter(|_| parent.is_none());
        let mut known = Todos::default();
        if let Some(pages) = pages {
            let stored = pages.todos();
            known = stored.todos.clone();
            self.stored_lists = stored.after.clone();
        }
        known.answer_begins();
        self.todos.insert(parent.clone(), known);
    }

    pub(super) fn forget_lists(&mut self) {
        self.of_list.clear();
        self.todos.clear();
        self.stored_lists.clear();
    }

    /// Shows the task list after a call that changed it, in place of the call.
    fn list_changed(
        &mut self,
        (name, input): (&str, &Value),
        mut item: Item,
        block: &Value,
        result: Option<&Value>,
    ) {
        let todos = self.todos.entry(item.parent.clone()).or_default();
        let result = result.unwrap_or(&Value::Null);
        let stored = self.stored_lists.remove(item.id.as_str());
        if let Some(kind) = stored.or_else(|| todos.ended(name, input, block, result)) {
            item.kind = kind;
            item.state = ItemState::Done;
            self.put(item);
        }
    }

    fn call_ended(
        &mut self,
        call: &str,
        mut item: Item,
        block: &Value,
        result: Option<&Value>,
        about: &Value,
    ) {
        let decision = about.get("permission_decision").unwrap_or(&Value::Null);
        let stopped = string(about, "call_ended").is_some_and(|how| how.starts_with("stopped"));
        let ending = Ending {
            block: Some(block),
            result,
            refused: string(decision, "decision") == Some("reject"),
            stopped,
            output: None,
        };
        let output = ending
            .stored_output()
            .and_then(|path| self.files()?.output(path));
        let task = ending.task().and_then(|raw| self.current.get(raw)).cloned();
        let goes_on = ending.goes_on();
        self.efforts.remove(call);
        if let Some(task) = &task {
            let name = ending.agent().map(Text::from);
            let model = ending.model().map(|model| self.settings.model_name(model));
            self.task_told(task, |task| {
                task.name = task.name.take().or(name);
                task.model = task.model.take().or(model);
                task.background |= goes_on;
            });
        }
        if let (ItemKind::Tool(tool), Some(task)) = (&mut item.kind, &task) {
            tool.task = Some(task.clone());
        }
        item.state = finish(&mut item.kind, Ending { output, ..ending });
        let state = task
            .and_then(|task| self.tasks.get(&task))
            .map(|known| known.task.state);
        if goes_on {
            item.state = match state {
                Some(TaskState::Running) => ItemState::Running,
                Some(TaskState::Failed) => ItemState::Failed,
                Some(TaskState::Stopped) => ItemState::Interrupted,
                _ => ItemState::Done,
            };
            if item.state == ItemState::Running {
                self.calls.insert(call.to_owned(), item.clone());
            }
        }
        self.put(item);
    }

    /// The end of an answer.
    fn result(&mut self, message: &Value) {
        self.running = false;
        self.turn += 1;
        for id in list(message, "user_message_uuids")
            .iter()
            .filter_map(Value::as_str)
            .chain(string(message, "user_message_uuid"))
        {
            self.taken(id);
            self.waiting.remove(id);
        }
        let aborted =
            string(message, "terminal_reason").is_some_and(|why| why.starts_with("aborted"));
        let failed = flag(message, "is_error");
        let injected = message
            .get("origin")
            .and_then(|from| string(from, "kind"))
            .is_some_and(|from| from != "human");
        let empty = message.get("num_turns").and_then(Value::as_u64) == Some(0);
        self.outcome = if aborted || failed && self.stopping {
            Outcome::Stopped
        } else if failed {
            Outcome::Failed
        } else if injected && empty {
            self.outcome
        } else {
            Outcome::Completed
        };
        if self.outcome == Outcome::Failed && !self.told {
            let words: Vec<_> = list(message, "errors")
                .iter()
                .filter_map(Value::as_str)
                .chain(string(message, "result"))
                .filter(|text| !text.is_empty())
                .collect();
            let text = if words.is_empty() {
                "The answer ended with an error.".to_owned()
            } else {
                words.join("\n")
            };
            let id = format!("result-{}", self.turn);
            self.notice(id, NoticeKind::Error, text);
        }
        self.told = false;
        self.set_cost(message["total_cost_usd"].as_f64());
        self.settle();
        self.ask_provider_usage();
    }

    fn ask_provider_usage(&mut self) {
        self.provider_usage.want(Instant::now());
    }

    fn look_at_provider_usage(&mut self) {
        if !self.provider_usage.ask(Instant::now()) {
            return;
        }
        self.ours
            .retain(|_, request| !matches!(request, Ours::ProviderUsage(_)));
        self.ask(
            json!({ "subtype": "get_usage", "skip_behaviors": true }),
            Ours::ProviderUsage(self.provider_usage.revision),
        );
    }

    /// The API address in the environment that the program was started with.
    fn base_address(&self) -> Option<String> {
        const NAME: &str = "ANTHROPIC_BASE_URL";
        let mut given = self.start.open.environment.iter().rev();
        given
            .find(|(name, _)| name == NAME)
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os(NAME))
            .map(|address| address.to_string_lossy().into_owned())
    }

    fn provider_usage_model(&mut self, model: Option<&str>) {
        if self.provider_usage.model(model) {
            self.tell_provider_usage();
            if model.is_some() {
                self.ask_provider_usage();
            }
        }
    }

    fn tell_provider_usage(&mut self) {
        self.emit(Event::ProviderUsage(self.provider_usage.snapshot()));
    }

    /// Reports the end of the work once nothing of it is left.
    fn settle(&mut self) {
        if !self.working || self.running || !self.waiting.is_empty() {
            return;
        }
        self.working = false;
        self.stopping = false;
        self.texts.clear();
        let tasks = &self.tasks;
        self.calls.retain(|_, item| {
            let task = match &item.kind {
                ItemKind::Tool(tool) => tool.task.as_ref().or(item.parent.as_ref()),
                _ => item.parent.as_ref(),
            };
            task.and_then(|task| tasks.get(task))
                .is_some_and(|known| known.task.state == TaskState::Running)
        });
        let ended: Vec<_> = self
            .requests
            .iter()
            .filter(|(_, asked)| asked.agent.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            self.request_ended(&id);
        }
        if !self.has_cut() {
            return;
        }
        self.emit(Event::Activity(Activity::Idle(self.outcome)));
        self.ask_context();
        if self.servers.is_told() {
            // The program does not say when one changed.
            self.servers.ask();
        }
    }

    fn work(&mut self) {
        if !self.working {
            self.working = true;
            self.emit(Event::Activity(Activity::Working));
        }
    }

    fn system(&mut self, message: &Value) {
        let content = string(message, "content").filter(|text| !text.is_empty());
        match string(message, "subtype").unwrap_or_default() {
            "init" => self.turn_begins(message),
            "status" => {
                if let Some(mode) = string(message, "permissionMode") {
                    self.mode_is(mode);
                }
                if message.get("status").is_some() {
                    let compacting = string(message, "status") == Some("compacting");
                    self.emit(Event::Compacting(compacting));
                }
            }
            "session_title_changed" => {
                if let Some(title) = string(message, "title").filter(|title| !title.is_empty()) {
                    self.named(title.into());
                }
            }
            "commands_changed" => {
                self.catalog.set_commands(list(message, "commands"));
                self.tell_commands();
            }
            "conversation_reset" => {
                if let Some(id) = string(message, "new_conversation_id") {
                    self.identity(id);
                    self.branch = None;
                    self.cut = None;
                    self.pages = None;
                    self.forget_lists();
                    self.whole = true;
                    // The name went with the conversation, also one that is on
                    // its way.
                    self.name = Name::None;
                    for ours in self.ours.values_mut() {
                        if matches!(ours, Ours::Title) {
                            *ours = Ours::Other;
                        }
                    }
                    self.emit(Event::Title(Text::default()));
                    self.subagents.clear();
                    self.stored.clear();
                    self.emit(Event::History {
                        parent: None,
                        items: Vec::new(),
                        more: false,
                    });
                    let tasks: Vec<_> = self
                        .tasks
                        .values()
                        .filter(|known| known.shown && known.task.state == TaskState::Running)
                        .map(|known| known.task.clone())
                        .collect();
                    for task in tasks {
                        self.emit(Event::Task(task));
                    }
                    self.ask_cost();
                }
            }
            "compact_boundary" => {
                let id = self.identifier(message);
                let text = content.unwrap_or("Conversation compacted");
                self.notice(id, NoticeKind::Compaction, text);
            }
            "informational" => {
                if let Some(text) = content {
                    let id = self.identifier(message);
                    self.notice(id, level(message), text);
                }
            }
            "api_retry" => {
                let number = |key| message.get(key).and_then(Value::as_u64);
                let text = match (number("attempt"), number("max_retries")) {
                    (Some(attempt), Some(most)) => {
                        format!("The request failed. Trying again ({attempt} of {most}).")
                    }
                    _ => "The request failed. Trying again.".to_owned(),
                };
                // One line per answer, which changes in its place.
                self.notice(format!("retry-{}", self.turn), NoticeKind::Warning, text);
            }
            "task_started" => self.task_started(message),
            "task_updated" => {
                let patch = message.get("patch").unwrap_or(&Value::Null).clone();
                self.task_changed(message, &patch);
            }
            "task_notification" => self.task_changed(message, message),
            "background_tasks_changed" => self.process.remember(),
            // The messages say the same, or it concerns nobody here.
            "task_progress" | "permission_denied" | "local_command" => {}
            other if other.starts_with("hook_") => {}
            other => self.unknown(other, message),
        }
    }

    /// Comes at the beginning of each answer.
    fn turn_begins(&mut self, message: &Value) {
        self.running = true;
        self.asked = Some(Instant::now());
        // One that does not say so begins with the message that came first.
        if let Some(sent) = self.sending.first().filter(|_| !self.tells_fate) {
            let id = sent.uuid.clone();
            self.taken(&id);
        }
        if let Some(id) = string(message, "session_id").filter(|id| *id != self.start.id) {
            self.identity(id);
        }
        if let Some(folder) = string(message, "cwd").map(PathBuf::from) {
            if folder != self.directory && !is_same(&folder, &self.directory) {
                self.directory = folder;
            }
            // Told each time: the session may be there only now.
            self.emit(Event::Directory(self.directory.clone().into()));
        }
        self.each = list(message, "capabilities")
            .iter()
            .any(|name| name == "ask_user_question_unanswered_v1");
        self.catalog.set_kinds(message);
        self.tell_commands();
        if let Some(mode) = string(message, "permissionMode") {
            self.mode_is(mode);
        }
        if let Some(model) = string(message, "model") {
            self.provider_usage_model(Some(model));
        }
        if string(message, "model")
            .is_some_and(|model| Some(model) != self.settings.model.as_deref())
        {
            self.ask(json!({ "subtype": "get_settings" }), Ours::Settings(None));
        }
        self.work();
        self.tell_left_out();
    }

    /// Without its interface the program leaves out the allow rules of a
    /// project that it was not told to trust, and says so only among its
    /// errors, of which only the end is kept.
    fn look_for_left_out(&mut self) {
        self.leaves_out = self.leaves_out
            || self.process.errors().lines().any(|line| {
                line.starts_with("Ignoring ")
                    && line.contains("permissions.allow")
                    && line.contains("not been trusted")
            });
    }

    fn tell_left_out(&mut self) {
        self.look_for_left_out();
        if self.told_left_out || !self.leaves_out {
            return;
        }
        self.told_left_out = true;
        self.notice(
            "claude/left-out-rules",
            NoticeKind::Information,
            "Claude Code does not use the allow rules of this project here, because you have not \
             trusted the folder in its own interface. It asks for approval instead. To use the \
             rules, switch to the terminal once and trust the folder there.",
        );
    }

    fn identity(&mut self, id: &str) {
        self.start.id = id.to_owned();
        self.files = None;
        self.emit(Event::Identity(ConversationId::from(id)));
    }

    fn mode_is(&mut self, mode: &str) {
        if self.settings.mode.as_deref() != Some(mode) {
            self.settings.mode = Some(mode.to_owned());
            self.tell_options();
        }
    }

    fn tell_options(&mut self) {
        if matches!(self.phase, Phase::Open) {
            let options: Vec<AgentOption> = self.settings.options();
            self.emit(Event::Options(options));
        }
    }

    fn tell_commands(&mut self) {
        let commands = self.catalog.commands();
        if commands != self.commands {
            self.commands = commands.clone();
            self.emit(Event::Commands(commands));
        }
        let only_there = self.catalog.only_there();
        if only_there != self.only_there {
            self.only_there = only_there.clone();
            self.emit(Event::OnlyThere(only_there));
        }
    }
}

/// Whether both name the same folder, one perhaps through a link.
fn is_same(one: &std::path::Path, other: &std::path::Path) -> bool {
    matches!((one.canonicalize(), other.canonicalize()), (Ok(one), Ok(other)) if one == other)
}

/// Subagents and background commands.
impl Session {
    /// The subagent that a message belongs to.
    fn subagent_of(&mut self, message: &Value) -> Option<TaskId> {
        let raw = string(message, "agent_id")?;
        if let Some(task) = self.current.get(raw) {
            return Some(task.clone());
        }
        // Its beginning was not reported.
        let about = json!({
            "task_id": raw,
            "tool_use_id": message.get("parent_tool_use_id"),
            "description": message.get("task_description"),
            "subagent_type": message.get("subagent_type"),
            "task_type": "local_agent",
        });
        self.task_started(&about);
        self.current.get(raw).cloned()
    }

    fn task_started(&mut self, message: &Value) {
        let Some(raw) = string(message, "task_id") else {
            return;
        };
        if flag(message, "ambient") {
            return;
        }
        let mut id = TaskId::from(raw);
        let is_over = |task: &Task| task.state != TaskState::Running;
        let before = self.tasks.get(&id).map(|known| &known.task);
        // The effort of a call stays when its subagent goes on.
        let last = self.current.get(raw).and_then(|id| self.tasks.get(id));
        let effort = string(message, "tool_use_id")
            .and_then(|call| self.efforts.remove(call))
            .map(Text::from)
            .or_else(|| last?.task.effort.clone());
        if before.or_else(|| self.stored.get(&id)).is_some_and(is_over) {
            // A subagent that goes on is another task: what ended has ended.
            let run =
                string(message, "run_id").map_or_else(|| self.turn.to_string(), str::to_owned);
            id = format!("{raw}/{run}").into();
        }
        let call = string(message, "tool_use_id").and_then(|call| self.calls.get(call));
        let is_agent = matches!(
            string(message, "task_type"),
            Some("local_agent" | "remote_agent" | "local_workflow")
        );
        let kind = if is_agent {
            TaskKind::Subagent
        } else {
            let command = call.and_then(|item| match &item.kind {
                ItemKind::Tool(tool) => match &tool.what {
                    ToolUse::Command { command, .. } => Some(command.clone()),
                    _ => None,
                },
                _ => None,
            });
            TaskKind::Command(command.unwrap_or_default())
        };
        let description = string(message, "description").unwrap_or_default();
        let mut task = Task::new(id.clone(), kind, description);
        task.parent = call.and_then(|item| item.parent.clone()).or_else(|| {
            let parent = string(message, "parent_task_id")?;
            self.current.get(parent).cloned()
        });
        if is_agent {
            task.name = string(message, "subagent_type").map(Text::from);
            task.effort = effort;
        }
        task.background = flag(message, "is_backgrounded");
        task.prompt = string(message, "prompt").map(Text::from);
        task.started = Some(SystemTime::now());
        task.can_stop = true;
        self.current.insert(raw.to_owned(), id.clone());
        let known = Known {
            task,
            raw: raw.to_owned(),
            shown: is_agent || flag(message, "is_backgrounded"),
            output: 0,
        };
        let shown = known.shown;
        self.tasks.insert(id.clone(), known);
        if shown {
            self.show_task(&id, string(message, "tool_use_id"));
        }
    }

    /// Reports a task, and its call as the one that started it.
    fn show_task(&mut self, id: &TaskId, call: Option<&str>) {
        self.process.remember();
        let Some(known) = self.tasks.get(id) else {
            return;
        };
        self.emit(Event::Task(known.task.clone()));
        if let Some(item) = call.and_then(|call| self.calls.get_mut(call)) {
            if let ItemKind::Tool(tool) = &mut item.kind {
                tool.task = Some(id.clone());
                let item = item.clone();
                self.put(item);
            }
        }
    }

    /// Applies what another message says about a task, and reports it when
    /// that is new.
    fn task_told(&mut self, id: &TaskId, change: impl FnOnce(&mut Task)) {
        let Some(known) = self.tasks.get_mut(id) else {
            return;
        };
        let before = known.task.clone();
        change(&mut known.task);
        if known.shown && known.task != before {
            let task = known.task.clone();
            self.emit(Event::Task(task));
        }
    }

    /// Applies what `change` says about the task of `message`.
    fn task_changed(&mut self, message: &Value, change: &Value) {
        let raw = string(message, "task_id").unwrap_or_default();
        let state = string(change, "status").map(task_state);
        let ended = change
            .get("end_time")
            .and_then(Value::as_u64)
            .map(|time| SystemTime::UNIX_EPOCH + Duration::from_millis(time));
        let over = state.is_some_and(|state| state != TaskState::Running);
        let Some(id) = self.current.get(raw).cloned() else {
            // One of an earlier run, which the program looked after now.
            if let Some(task) = self.stored.get_mut(&TaskId::from(raw)) {
                if let Some(state) = state.filter(|_| over && task.state == TaskState::Lost) {
                    task.state = state;
                    let task = task.clone();
                    self.emit(Event::Task(task));
                }
            }
            return;
        };
        let Some(known) = self.tasks.get_mut(&id) else {
            return;
        };
        let was_shown = known.shown;
        known.shown |= flag(change, "is_backgrounded");
        let task = &mut known.task;
        if let Some(background) = change.get("is_backgrounded").and_then(Value::as_bool) {
            task.background = background;
        }
        if let Some(text) = string(change, "description").filter(|text| !text.is_empty()) {
            task.description = text.into();
        }
        let ends = over && task.state == TaskState::Running;
        if let Some(state) = state {
            task.state = state;
        }
        if over {
            task.ended = task.ended.or(ended).or_else(|| Some(SystemTime::now()));
            task.can_stop = false;
            let report = string(change, "summary").or_else(|| string(change, "error"));
            if task.kind == TaskKind::Subagent {
                task.result = report.map(Text::from).or_else(|| task.result.take());
            }
        }
        let is_command = task.kind != TaskKind::Subagent;
        if !known.shown {
            return;
        }
        let call = string(message, "tool_use_id").filter(|_| !was_shown);
        self.show_task(&id, call);
        if ends && is_command {
            // What it wrote since it was looked at last.
            self.ask_output(&id);
        }
        if over && !is_command {
            let ended: Vec<_> = self
                .requests
                .iter()
                .filter(|(_, asked)| asked.agent.as_deref() == Some(raw))
                .map(|(id, _)| id.clone())
                .collect();
            for id in ended {
                self.request_ended(&id);
            }
        }
    }

    /// Whether the output of a command is being watched.
    fn polls(&self) -> bool {
        self.followed
            .iter()
            .any(|task| self.is_running_command(task))
    }

    fn is_running_command(&self, id: &TaskId) -> bool {
        self.tasks.get(id).is_some_and(|known| {
            known.task.state == TaskState::Running && known.task.kind != TaskKind::Subagent
        })
    }

    fn poll(&mut self) {
        let followed: Vec<_> = self.followed.iter().cloned().collect();
        for task in followed {
            let asked = self
                .ours
                .values()
                .any(|ours| matches!(ours, Ours::Output { task: known } if *known == task));
            if !asked && self.is_running_command(&task) {
                self.ask_output(&task);
            }
        }
    }

    fn ask_output(&mut self, id: &TaskId) {
        if let Some(known) = self.tasks.get(id) {
            let request = json!({ "subtype": "get_task_output", "task_id": known.raw });
            self.ask(request, Ours::Output { task: id.clone() });
        }
    }

    /// The answer has all of the output, or its end when that is long.
    fn task_output(&mut self, id: &TaskId, body: &Value) {
        let Some(output) = string(body, "output") else {
            return;
        };
        let Some(known) = self.tasks.get_mut(id) else {
            return;
        };
        let total = body.get("total_bytes").and_then(Value::as_u64);
        let total = total.map_or(output.len(), |total| total as usize);
        let before = std::mem::replace(&mut known.output, total);
        if total == before {
            return;
        }
        match output.get(before..) {
            Some(more) if !flag(body, "truncated") => {
                let (id, text) = (id.clone(), more.into());
                self.emit(Event::TaskOutput { id, text });
            }
            _ => {
                let mut task = known.task.clone();
                task.output = Output::from(output);
                self.emit(Event::Task(task));
            }
        }
    }
}

/// What the user does.
impl Session {
    fn action(&mut self, action: Action) {
        match action {
            Action::ListServers => {
                // One that starts again is asked when it is open.
                if matches!(self.phase, Phase::Open) {
                    self.servers.ask();
                }
            }
            Action::SwitchServer { server, on } => {
                let request = json!({
                    "subtype": "mcp_toggle", "serverName": server.as_str(), "enabled": on,
                });
                self.change_server(server, request);
            }
            Action::ReconnectServer(server) => {
                let request = json!({
                    "subtype": "mcp_reconnect", "serverName": server.as_str(),
                });
                self.change_server(server, request);
            }
            Action::Prompt { id, prompt } => {
                if let Err(error) = self.prompt(id, prompt) {
                    self.emit(Event::PromptRefused { prompt: id, error });
                }
            }
            // Claude Code has a function for this, and only for its own application.
            Action::PromptTask { id, .. } => self.emit(Event::PromptRefused {
                prompt: id,
                error: Reason::Refused.into(),
            }),
            Action::Answer { request, answer } => self.answered(request, &answer),
            Action::Stop => {
                if self.working {
                    self.stopping = true;
                    let request = json!({ "subtype": "interrupt", "cancel_queued": true });
                    self.ask(request, Ours::Stop);
                }
            }
            Action::SetOption { option, value } => self.set_option(option, &value),
            Action::StopTask(task) => {
                if let Some(known) = self.tasks.get(&task) {
                    let request = json!({ "subtype": "stop_task", "task_id": known.raw });
                    self.ask(request, Ours::Other);
                }
            }
            Action::LookBack => {
                let (cut, outlet) = (self.cut.clone(), self.outlet.clone());
                match self.files() {
                    Some(files) => files.look_back(cut, outlet),
                    None => self.emit(Finds::default().event(false)),
                }
            }
            Action::LoadOlder { parent } => self.older(parent),
            Action::Follow { task, open } => self.follow(task, open),
            Action::ListPoints => self.list_points(),
            Action::Preview { point } => self.preview(point),
            Action::TakeBack { point, scope } => self.take_back(point, scope),
            // The program has no function for it.
            Action::Restore => self.emit(Event::Rewound(Rewound::refused(
                Function::Restore,
                Scope::Both,
                Reason::Refused.into(),
            ))),
            Action::Branch { before, name } => self.branch(before, name),
        }
    }

    fn prompt(&mut self, id: PromptId, prompt: Prompt) -> Result<(), ChatError> {
        if !matches!(self.phase, Phase::Open) {
            return Err(Reason::NotStarted.into());
        }
        if self.rewinding.is_some() {
            return Err(Reason::Refused.into());
        }
        let mut content = Vec::new();
        for image in &prompt.images {
            content.push(encoded(&image.source)?);
        }
        let (text, is_plain) = self.composed(&prompt);
        if !text.is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
        if content.is_empty() {
            return Err(Reason::Refused.into());
        }
        let uuid = new_id()?;
        let mut message = json!({
            "type": "user",
            "uuid": uuid,
            "session_id": self.start.id,
            "parent_tool_use_id": null,
            "origin": { "kind": "human" },
            "message": { "role": "user", "content": content },
        });
        if is_plain {
            // The text reaches the agent as written: `/` begins no command and
            // `@` names no file.
            message["client_composed"] = true.into();
        }
        // Read before the program can store the message.
        self.expect_cut(&uuid);
        if !self.process.write(&message) {
            return Err(Reason::Ended.into());
        }
        let user = ItemKind::User(UserMessage {
            text: prompt.text,
            command: prompt.command,
            mentions: prompt.mentions,
            images: prompt.images,
        });
        self.sending.push(Sent {
            item: Item::new(uuid.as_str(), user, ItemState::Done),
            uuid: uuid.clone(),
            prompt: id,
        });
        self.waiting.insert(uuid);
        self.work();
        Ok(())
    }

    /// The message is in an answer.
    fn taken(&mut self, uuid: &str) {
        if let Some(at) = self.sending.iter().position(|sent| sent.uuid == uuid) {
            let sent = self.sending.remove(at);
            // From here on the stored conversation goes on from there itself.
            self.cut = None;
            self.ask_name(&sent.item);
            self.put(sent.item);
            if let Some(todos) = self.todos.get_mut(&None) {
                todos.answer_begins();
            }
            self.emit(Event::PromptAccepted(sent.prompt));
        }
    }

    fn named(&mut self, title: Text) {
        self.name = Name::Known;
        self.emit(Event::Title(title));
    }

    /// The program names a conversation by itself only in its own interface.
    /// Without one, it is asked to make a name from the message, and keeps it.
    fn ask_name(&mut self, item: &Item) {
        let ItemKind::User(user) = &item.kind else {
            return;
        };
        let text = user.text.trim();
        // What is not read yet may hold the name that the user gave.
        let may_have = self.name != Name::None || !self.whole;
        if may_have || user.command.is_some() || text.is_empty() {
            return;
        }
        self.name = Name::Asked;
        let about: String = text.chars().take(NAMED_BY).collect();
        let request = json!({
            "subtype": "generate_session_title",
            "description": about,
            "persist": true,
        });
        self.ask(request, Ours::Title);
    }

    /// The program gave the message up unless it is in an answer, so the user
    /// gets it back.
    fn not_taken(&mut self, uuid: &str) {
        if let Some(at) = self.sending.iter().position(|sent| sent.uuid == uuid) {
            let sent = self.sending.remove(at);
            self.waiting.remove(uuid);
            if !self.running {
                self.outcome = Outcome::Stopped;
            }
            self.emit(Event::PromptRefused {
                prompt: sent.prompt,
                error: Reason::Refused.into(),
            });
        }
    }

    /// The text for the program, and whether it is to be taken as it is.
    fn composed(&self, prompt: &Prompt) -> (String, bool) {
        let mut text = prompt.text.as_str().to_owned();
        let is_command = prompt.command.is_some();
        let is_plain = !is_command
            && (prompt.mentions.is_empty() || text.trim_start().starts_with(['/', '!']));
        if !is_plain {
            let mut mentions: Vec<_> = prompt.mentions.iter().collect();
            mentions.sort_by_key(|mention| std::cmp::Reverse(mention.at.start));
            for mention in mentions {
                let path = mention.path.to_string_lossy();
                let named = text.get(mention.at.clone());
                let Some(named) = named.and_then(|named| named.strip_prefix('@')) else {
                    continue;
                };
                let reads = |name: &str| {
                    name.chars()
                        .all(|c| c.is_alphanumeric() || "/\\._-+:".contains(c))
                };
                if !reads(named) || self.start.open.folder.join(named) != mention.path.as_path() {
                    text.replace_range(mention.at.clone(), &format!("@\"{path}\""));
                }
            }
        }
        if let Some(command) = &prompt.command {
            text = format!("/{} {text}", command.as_str())
                .trim_end()
                .to_owned();
        }
        (text, is_plain)
    }

    fn request(&mut self, id: String, (mut asked, kind): (Asked, RequestKind)) {
        if id.is_empty() || self.requests.contains_key(&id) {
            return;
        }
        let mut request = Request::new(id.as_str(), kind);
        request.task = asked
            .agent
            .as_ref()
            .and_then(|agent| self.current.get(agent))
            .cloned();
        request.item = asked
            .tool
            .as_ref()
            .filter(|tool| self.calls.contains_key(*tool))
            .map(|tool| tool.as_str().into());
        asked.offer(&request);
        self.requests.insert(id, asked);
        self.emit(Event::Request(request));
    }

    fn request_ended(&mut self, id: &str) {
        if self.requests.remove(id).is_some() {
            self.emit(Event::RequestEnded(id.into()));
        }
    }

    fn answered(&mut self, request: RequestId, answer: &Answer) {
        let refuse = |request, reason: Reason| Event::AnswerRefused {
            request,
            error: reason.into(),
        };
        let Some(asked) = self.requests.get(request.as_str()) else {
            return self.emit(refuse(request, Reason::Withdrawn));
        };
        let Some(response) = asked.respond(answer) else {
            return self.emit(refuse(request, Reason::Refused));
        };
        let id = request.as_str();
        let response = match response {
            Ok(body) => json!({ "subtype": "success", "request_id": id, "response": body }),
            Err(error) => json!({ "subtype": "error", "request_id": id, "error": error }),
        };
        let message = json!({ "type": "control_response", "response": response });
        if !self.process.write(&message) {
            return self.emit(refuse(request, Reason::Ended));
        }
        self.request_ended(request.as_str());
    }

    fn change_server(&mut self, server: ServerId, request: Value) {
        // The program may be about to start again.
        if !matches!(self.phase, Phase::Open) || self.rewinding.is_some() {
            return self.emit(refused(server, &Reason::Refused.into()));
        }
        self.servers.change(server.clone());
        self.ask(request, Ours::Server(server));
    }

    fn set_option(&mut self, option: OptionKind, value: &ValueId) {
        let value = value.as_str();
        if self.rewinding.is_some() {
            // The program may be about to start again.
            let error = Reason::Refused.into();
            return self.emit(Event::OptionRefused { option, error });
        }
        let request = match option {
            OptionKind::Model => json!({ "subtype": "set_model", "model": value }),
            OptionKind::Effort => json!({
                "subtype": "apply_flag_settings",
                "settings": { "effortLevel": value },
            }),
            OptionKind::Permission => json!({ "subtype": "set_permission_mode", "mode": value }),
            OptionKind::Mode => {
                let error = Reason::Refused.into();
                return self.emit(Event::OptionRefused { option, error });
            }
        };
        let value = value.to_owned();
        self.ask(request, Ours::Set { option, value });
    }

    fn option_set(
        &mut self,
        option: OptionKind,
        value: String,
        error: Option<String>,
        body: &Value,
    ) {
        if let Some(error) = error {
            let error = ChatError::with_detail(Reason::Refused, error);
            return self.emit(Event::OptionRefused { option, error });
        }
        self.keep_option(option, &value);
        let mut wanted = None;
        match option {
            OptionKind::Model => {
                self.provider_usage_model(None);
                self.settings.chosen = Some(value);
            }
            OptionKind::Effort => wanted = Some(value),
            OptionKind::Permission | OptionKind::Mode => {
                let mode = string(body, "mode").unwrap_or(&value).to_owned();
                let refused = mode != value;
                self.settings.mode = Some(mode);
                self.tell_options();
                if refused {
                    let error = Reason::Refused.into();
                    self.emit(Event::OptionRefused { option, error });
                }
                return;
            }
        }
        // What is in use now, such as the effort of another model.
        self.ask(json!({ "subtype": "get_settings" }), Ours::Settings(wanted));
    }
}

/// The stored conversation.
impl Session {
    fn files(&mut self) -> Option<&Files> {
        if self.files.is_none() {
            let data = self.start.data.as_deref()?;
            let folder = &self.start.open.folder;
            self.files = Files::find(data, folder, &self.start.id).or_else(|| {
                let original = self.branch.as_ref()?.conversation.as_str();
                Files::find(data, folder, original)
            });
        }
        self.files.as_ref()
    }

    fn history(&mut self) {
        let cut = self.cut.clone();
        self.pages = self
            .files()
            .and_then(|files| files.conversation(cut.as_deref()));
        let mut page = self.page(None);
        let lacks = |pages: &Pages| cut.as_deref().is_some_and(|cut| pages.lacks(cut));
        if self.pages.as_ref().is_some_and(lacks) {
            // What it has goes on after what counts.
            self.pages = None;
            page = self.page(None);
        }
        self.emit(Event::History {
            parent: None,
            items: page.items,
            more: page.more,
        });
        self.stored_tasks(page.tasks);
        self.stored_name();
    }

    fn stored_name(&mut self) {
        let title = self.pages.as_mut().and_then(Pages::title);
        if let Some(title) = title.filter(|_| self.name != Name::Known) {
            self.named(title);
        }
    }

    /// The next older items of a list. Empty only when there are no more.
    fn page(&mut self, parent: Option<&TaskId>) -> Page {
        let mut page = Page {
            items: Vec::new(),
            tasks: Vec::new(),
            prompts: Vec::new(),
            more: false,
        };
        let pages = match parent {
            Some(task) => self.subagents.get_mut(task),
            None => self.pages.as_mut(),
        };
        if let (Some(pages), Some(files)) = (pages, &self.files) {
            page = pages.next(files, parent);
            for made in page.items.iter_mut().filter_map(|item| item.made.as_mut()) {
                let model = made.model.take();
                made.model = model.map(|model| self.settings.model_name(model.as_str()));
            }
        }
        if parent.is_none() {
            self.whole = !page.more;
        }
        page
    }

    fn stored_tasks(&mut self, tasks: Vec<Task>) {
        for mut task in tasks {
            if !self.tasks.contains_key(&task.id) {
                let model = task.model.take();
                task.model = model.map(|model| self.settings.model_name(model.as_str()));
                self.stored.insert(task.id.clone(), task.clone());
                self.emit(Event::Task(task));
            }
        }
    }

    fn older(&mut self, parent: Option<TaskId>) {
        let page = self.page(parent.as_ref());
        self.stored_tasks(page.tasks);
        let is_main = parent.is_none();
        self.emit(Event::Older {
            parent,
            items: page.items,
            more: page.more,
        });
        if is_main {
            self.stored_name();
        }
    }

    fn follow(&mut self, task: TaskId, open: bool) {
        if !open {
            self.followed.remove(&task);
            return;
        }
        if self.is_running_command(&task) {
            self.ask_output(&task);
            self.followed.insert(task);
            return;
        }
        let is_stored = self
            .stored
            .get(&task)
            .is_some_and(|known| known.kind == TaskKind::Subagent);
        if !is_stored || self.subagents.contains_key(&task) {
            return;
        }
        let pages = self.files().and_then(|files| files.subagent(task.as_str()));
        if let Some(pages) = pages {
            self.subagents.insert(task.clone(), pages);
            let page = self.page(Some(&task));
            self.emit(Event::History {
                parent: Some(task),
                items: page.items,
                more: page.more,
            });
            self.stored_tasks(page.tasks);
        }
    }
}

/// An image for a message.
fn encoded(source: &ImageSource) -> Result<Value, ChatError> {
    let refused = || ChatError::from(Reason::Refused);
    let read;
    let (media_type, bytes) = match source {
        ImageSource::Data { media_type, bytes } => (media_type.as_str(), &bytes[..]),
        ImageSource::File(path) => {
            use std::io::Read as _;
            let file = made_platform::open_regular_nonblocking(path).map_err(|_| refused())?;
            let mut bytes = Vec::new();
            file.take(IMAGES.bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| refused())?;
            read = bytes;
            (media_type_of(&read).ok_or_else(refused)?, &read[..])
        }
        ImageSource::Remote(_) | ImageSource::Missing => return Err(refused()),
    };
    if bytes.len() > IMAGES.bytes || !IMAGES.media_types.contains(&media_type) {
        return Err(refused());
    }
    Ok(json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": media_type,
            "data": BASE64_STANDARD.encode(bytes),
        },
    }))
}

fn media_type_of(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}
